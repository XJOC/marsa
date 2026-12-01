#!/usr/bin/env bash
# End to end: Valkey 8.1 as a service of marsad, with a real server (ADR
# 0023). On a GitHub runner.
#
# A new Laravel app runs its cache and queue through the server, once with
# phpredis and once with predis, and its cached value survives a stop and a
# start. Composer comes from `marsa install composer`; Packagist is reached
# on the runner, as this script's downloads are: it is not part of the tests
# that `cargo nextest` runs.
#
# Valkey is not in the signed manifest yet, so the script takes the archive of
# our published release, or the one VALKEY_ARCHIVE names: a local path, or an
# https URL. `{platform}` in it becomes this system's platform (darwin-arm64,
# darwin-x64, linux-x64, linux-arm64). A URL is checked against the
# `sha256sums.txt` beside it, as `cargo xtask manifest build` checks it. The
# archive is unpacked where `marsa install valkey` would put it. Every marsa
# command runs with --data-dir in a new folder; no sudo.
#
# Before it: `cargo build --release -p marsa`.
set -euo pipefail

if [ "${CI:-}" != "true" ]; then
  echo "This script downloads Valkey, PHP, and Composer, and reaches Packagist for a Laravel project." >&2
  echo "It runs only with CI=true (a runner)." >&2
  exit 2
fi

REPO=$(cd "$(dirname "$0")/../.." && pwd)
BIN=$REPO/target/release
VERSION=${VALKEY_VERSION:-8.1.11}
RUNNER_TEMP=${RUNNER_TEMP:?the runner sets RUNNER_TEMP}
DATA=$RUNNER_TEMP/vk-e2e
# The Laravel app of the last section. Set here so the diagnose trap can name
# its log even before the section runs.
APP=$RUNNER_TEMP/laravel-app
# Another port only for a run on a machine whose 6379 is taken.
PORT=${VALKEY_E2E_PORT:-6379}
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) PLATFORM=darwin-arm64 ;;
  Darwin-x86_64) PLATFORM=darwin-x64 ;;
  Linux-x86_64) PLATFORM=linux-x64 ;;
  Linux-aarch64) PLATFORM=linux-arm64 ;;
  *) echo "no Valkey build in this script for $(uname -sm)" >&2; exit 2 ;;
esac
# Not inside `${VALKEY_ARCHIVE:-...}`: the `}` of {platform} would end it.
RELEASE="https://github.com/XJOC/marsa/releases/download/valkey-$VERSION-r1/valkey-$VERSION-{platform}.tar.gz"
ARCHIVE=${VALKEY_ARCHIVE:-$RELEASE}
ARCHIVE=${ARCHIVE//\{platform\}/$PLATFORM}
VK=$DATA/runtimes/valkey/$VERSION

step() { printf '\n\n===== %s =====\n' "$*"; }
fail() {
  echo "FAIL: $*" >&2
  exit 1
}
run() {
  printf '$ %s\n' "$*"
  "$@"
}
marsa() { "$BIN/marsa" --data-dir "$DATA" "$@"; }
cli() { "$VK/bin/valkey-cli" -h 127.0.0.1 -p "$PORT" "$@"; }
# Fails unless `cmd` fails and its output has `text`.
refused() {
  local text=$1
  shift
  local out
  if out=$("$@" 2>&1); then
    fail "accepted, but must be refused: $* -> $out"
  fi
  printf '%s\n' "$out"
  grep -qF -- "$text" <<<"$out" || fail "refused, but without \"$text\": $*"
}
# Fails unless Valkey answers the command with an error that has `text`.
# valkey-cli may exit 0 on an error reply, so its output decides.
denied() {
  local text=$1
  shift
  local out
  out=$(cli "$@" 2>&1 || true)
  printf '%s -> %s\n' "$*" "$out"
  grep -qiF -- "$text" <<<"$out" || fail "not refused with \"$text\": $*"
}
# The pid of our valkey-server, from the PID column of `marsa services`.
valkey_pid() { marsa services | awk '$1 == "valkey" { print $3 }'; }
# Every TCP listener of our valkey-server.
listeners() {
  local pid
  pid=$(valkey_pid)
  if [ "$(uname -s)" = Linux ]; then
    ss -Hltnp | grep -F "pid=$pid," | awk '{print $4}'
  else
    lsof -nP -a -p "$pid" -iTCP -sTCP:LISTEN -Fn | sed -n 's/^n//p'
  fi
}
rss_mb() { echo $(($(ps -o rss= -p "$1") / 1024)); }
mode() { ls -ld "$1" | cut -c1-10; }

# What helps to understand a failure. Never `run/daemon.json`: it has the token.
diagnose() {
  step "diagnosis after a failure"
  set +e
  marsa services
  marsa logs valkey | tail -n 60
  tail -n 60 "$DATA/logs/marsad.log"
  tail -n 60 "$RUNNER_TEMP/tinker.log" 2>/dev/null
  tail -n 60 "$APP/storage/logs/laravel.log" 2>/dev/null
  listeners
}
trap 'code=$?; [ "$code" -eq 0 ] || diagnose; marsa daemon stop >/dev/null 2>&1; exit "$code"' EXIT

step "Valkey $VERSION for $PLATFORM from $ARCHIVE"
rm -rf "$DATA"
mkdir -p "$VK" "$DATA/config"
FILE=$RUNNER_TEMP/$(basename "$ARCHIVE")
case "$ARCHIVE" in
  https://*)
    run curl -fsSL --retry 5 --retry-delay 5 -o "$FILE" "$ARCHIVE"
    run curl -fsSL --retry 5 --retry-delay 5 -o "$RUNNER_TEMP/sha256sums.txt" "$(dirname "$ARCHIVE")/sha256sums.txt"
    want=$(awk -v name="$(basename "$ARCHIVE")" '$2 == name || $2 == "*" name { print $1 }' "$RUNNER_TEMP/sha256sums.txt")
    got=$(shasum -a 256 "$FILE" | awk '{print $1}')
    [ -n "$want" ] || fail "sha256sums.txt does not list $(basename "$ARCHIVE")"
    [ "$want" = "$got" ] || fail "sha256 $got, expected $want"
    ;;
  /*) [ -f "$ARCHIVE" ] || fail "no file at $ARCHIVE"; cp "$ARCHIVE" "$FILE" ;;
  *) fail "VALKEY_ARCHIVE must be an https URL or an absolute path" ;;
esac
# No top folder: bin/, licenses/, and BUILD-INFO.txt at the root.
tar -xzf "$FILE" -C "$VK"
for path in bin/valkey-server bin/valkey-cli BUILD-INFO.txt licenses; do
  [ -e "$VK/$path" ] || fail "the archive has no $path at its root"
done
[ ! -e "$VK/bin/redis-cli" ] || fail "the archive ships redis-cli"
"$VK/bin/valkey-server" --version | tee "$RUNNER_TEMP/version.txt"
grep -q "^Valkey server v=$VERSION " "$RUNNER_TEMP/version.txt" || fail "valkey-server --version"
printf '[valkey]\ndefault = "8.1"\nport = %s\n' "$PORT" >"$DATA/config/global.toml"

step "marsa services start valkey"
begun=$(date +%s)
run marsa services start valkey
echo "the start took $(($(date +%s) - begun)) s"
marsa services | tee "$RUNNER_TEMP/services.txt"
grep -E '^valkey +running' "$RUNNER_TEMP/services.txt" || fail "valkey is not running"
grep -qF "valkey: 127.0.0.1:$PORT, no password" "$RUNNER_TEMP/services.txt" ||
  fail "no connection line"
grep -qx "REDIS_PORT=$PORT" "$RUNNER_TEMP/services.txt" || fail "no REDIS_PORT line"
grep -q 'enabled = true' "$DATA/config/global.toml" || fail "the start did not turn it on"
[ "$(cli ping)" = PONG ] || fail "PING"
[ "$(mode "$DATA/run")" = drwx------ ] || fail "run/ is not 0700"
[ "$(mode "$DATA/run/valkey.conf")" = -rw------- ] || fail "valkey.conf is not 0600"
[ "$(mode "$DATA/databases/valkey")" = drwx------ ] || fail "databases/valkey is not 0700"
[ -s "$DATA/run/valkey.pid" ] || fail "no pid record"

step "it listens on 127.0.0.1:$PORT only"
[ -n "$(listeners)" ] || fail "no listener"
listeners | tee "$RUNNER_TEMP/listeners.txt"
[ "$(cat "$RUNNER_TEMP/listeners.txt")" = "127.0.0.1:$PORT" ] || fail "listeners"

step "memory when idle: under 10 MB"
sleep 5
PID=$(valkey_pid)
echo "valkey-server rss: $(rss_mb "$PID") MB"
[ "$(rss_mb "$PID")" -lt 10 ] || fail "too much memory"

step "access (ADR 0023): no file writes, no DEBUG, no modules over TCP"
# No CONFIG SET at all (an ACL rule): `bind` and `protected-mode` are not
# protected configs, so they would let a local user open the server to the
# network.
denied 'NOPERM' config set dir "$RUNNER_TEMP"
denied 'NOPERM' config set dbfilename pwn.php
denied 'NOPERM' config set bind 0.0.0.0
denied 'NOPERM' config set protected-mode no
denied 'DEBUG command not allowed' debug sleep 0
denied 'MODULE command not allowed' module load "$RUNNER_TEMP/pwn.so"
[ "$(cli config get dir | tail -n 1)" = "$DATA/databases/valkey" ] || fail "dir changed"
[ "$(cli config get save | tail -n 1)" = "" ] || fail "background saves are on"
[ "$(cli config get appendonly | tail -n 1)" = no ] || fail "the AOF is on"
[ "$(cli config get bind | tail -n 1)" = 127.0.0.1 ] || fail "bind"

step "the commands Laravel's cache and queue use"
[ "$(cli set marsa-e2e kept)" = OK ] || fail "SET"
[ "$(cli get marsa-e2e)" = kept ] || fail "GET"
[ "$(cli eval "return redis.call('GET', KEYS[1])" 1 marsa-e2e)" = kept ] || fail "EVAL"
[ "$(cli rpush marsa-e2e-queue job)" = 1 ] || fail "RPUSH"

step "marsa db keys: the browser reads the keys, and only reads them"
[ "$(cli -n 1 set laravel_cache_total 412 ex 600)" = OK ] || fail "SET in database 1"
cli hset marsa-e2e-cart sku 14 qty 2 >/dev/null
cli zadd marsa-e2e-top 12.5 omar >/dev/null
cli sadd marsa-e2e-ids 12 >/dev/null
cli xadd marsa-e2e-log '*' k v >/dev/null
# A string of 200,000 bytes, a list of 900 items, a value that is not text,
# and 3,000 keys for more than one page.
cli eval "redis.call('SET', 'marsa-e2e-long', string.rep('v', 200000)) \
  for i = 1, 900 do redis.call('RPUSH', 'marsa-e2e-jobs', 'job ' .. i) end \
  redis.call('SET', 'marsa-e2e-binary', string.char(255, 0, 254)) \
  for i = 1, 3000 do redis.call('SET', 'page:' .. i, i) end" 0 >/dev/null
KEYS_BEFORE=$(cli dbsize)
# $1: what the output must have; the rest: the arguments of `marsa db`.
shows() {
  local text=$1
  shift
  local out
  out=$(marsa db "$@") || fail "marsa db $* failed: $out"
  grep -qF -- "$text" <<<"$out" || fail "marsa db $*: no \"$text\" in: $(head -c 600 <<<"$out")"
}
shows "valkey/1"
shows "laravel_cache_total" keys valkey/1
shows "1 key in valkey/1." keys valkey/1
shows "string, expires in " key valkey/1 laravel_cache_total
shows "412" key valkey/1 laravel_cache_total
shows "marsa-e2e-cart" keys valkey/0 --match 'marsa-e2e-c*'
shows "marsa-e2e-top" keys --type zset
marsa db keys --type zset | grep -qF marsa-e2e-cart && fail "--type zset listed a hash"
shows "hash, no expiry, 2 fields" key valkey/0 marsa-e2e-cart
shows "sku" key valkey/0 marsa-e2e-cart
shows "zset, no expiry, 1 member" key valkey/0 marsa-e2e-top
shows "12.5" key valkey/0 marsa-e2e-top
shows "set, no expiry, 1 member" key valkey/0 marsa-e2e-ids
shows "Marsa does not show values of this type." key valkey/0 marsa-e2e-log
shows "Marsa shows the first 65.5 KB of 200.0 KB." key valkey/0 marsa-e2e-long
shows "list, no expiry, 900 items" key valkey/0 marsa-e2e-jobs
shows "Marsa shows the first 500 of 900." key valkey/0 marsa-e2e-jobs
shows "job 500" key valkey/0 marsa-e2e-jobs
marsa db key valkey/0 marsa-e2e-jobs | grep -qF "job 501" && fail "more than 500 items"
shows "(binary, 3 B)" key valkey/0 marsa-e2e-binary

# Every one of the 3,000 keys, page by page.
cursor=0
pages=0
: >"$RUNNER_TEMP/pages.txt"
while :; do
  out=$(marsa db keys valkey/0 --match 'page:*' --cursor "$cursor")
  grep '^page:' <<<"$out" >>"$RUNNER_TEMP/pages.txt" || true
  pages=$((pages + 1))
  cursor=$(sed -n 's/^More keys: .* --cursor \([0-9]*\)$/\1/p' <<<"$out")
  [ -n "$cursor" ] || break
  [ "$pages" -lt 100 ] || fail "the pages do not end"
done
found=$(sort -u "$RUNNER_TEMP/pages.txt" | wc -l | tr -d ' ')
echo "$found keys in $pages pages"
[ "$found" = 3000 ] || fail "the pages gave $found of 3000 keys"
[ "$pages" -gt 1 ] || fail "3000 keys came as one page"

# A pattern or a name is one argument: a command written in it is not run.
HOSTILE=$'x \r\n*1\r\n$8\r\nFLUSHALL\r\n'
shows "No keys found." keys valkey/0 --match "$HOSTILE"
refused 'db_key_not_found' marsa db key valkey/0 "$HOSTILE"
refused 'db_source_invalid' marsa db keys valkey/16
[ "$(cli dbsize)" = "$KEYS_BEFORE" ] || fail "the number of keys changed"
refused 'db_key_not_found' marsa db key valkey/0 marsa-e2e-no-such-key
for secret in marsa-e2e-cart laravel_cache_total FLUSHALL; do
  grep -qF "$secret" "$DATA/logs/marsad.log" && fail "marsad's log holds $secret"
done

step "phpredis (the redis extension of our PHP)"
run marsa install php 8.4
PHP=$(ls -d "$DATA"/runtimes/php/8.4.*/bin/php | tail -n 1)
"$PHP" -r '
$r = new Redis();
$r->connect("127.0.0.1", '"$PORT"');
$r->set("marsa-e2e-php", "phpredis");
echo $r->get("marsa-e2e-php"), "\n";
' | grep -qx phpredis || fail "phpredis"

# A real Laravel app, as the one a user links as a site (ADR 0023): its cache
# and queue go through Valkey, once with phpredis and once with predis, and
# its cached value survives a stop and a start. Composer is installed by
# marsa like PHP. The scripts that `composer create-project` runs use the
# PHP that runs composer, so the app is built by Marsa's own PHP too.
step "a Laravel app: cache and queue through Valkey, phpredis then predis"
run marsa install composer
COMPOSER=$(ls "$DATA"/runtimes/composer/*/composer.phar | tail -n 1)
[ -n "$COMPOSER" ] || fail "no composer.phar after marsa install composer"
rm -rf "$APP"
run "$PHP" "$COMPOSER" create-project laravel/laravel "$APP" --no-interaction --prefer-dist
[ -f "$APP/artisan" ] || fail "no artisan after create-project"

ENVF=$APP/.env
# KEY VALUE: set one line of the app's .env, or append it.
envset() {
  if grep -q "^$1=" "$ENVF"; then
    sed -i.bak "s/^$1=.*/$1=$2/" "$ENVF"
    rm -f "$ENVF.bak"
  else
    printf '%s=%s\n' "$1" "$2" >>"$ENVF"
  fi
}
envset CACHE_STORE redis
envset QUEUE_CONNECTION redis
envset REDIS_HOST 127.0.0.1
envset REDIS_PORT "$PORT"

# A queued job that leaves its mark. The folder is not in a fresh app. PSR-4
# finds the class: no dump-autoload.
mkdir -p "$APP/app/Jobs"
cat >"$APP/app/Jobs/MarsaE2eJob.php" <<'EOF'
<?php

namespace App\Jobs;

use Illuminate\Bus\Queueable;
use Illuminate\Contracts\Queue\ShouldQueue;
use Illuminate\Foundation\Bus\Dispatchable;
use Illuminate\Queue\InteractsWithQueue;
use Illuminate\Queue\SerializesModels;

final class MarsaE2eJob implements ShouldQueue
{
    use Dispatchable, InteractsWithQueue, Queueable, SerializesModels;

    public int $tries = 1;

    public function __construct(private readonly string $marker) {}

    public function handle(): void
    {
        file_put_contents($this->marker, 'processed');
    }
}
EOF
# `php artisan` inside the app, with Marsa's PHP.
artisan() { (cd "$APP" && "$PHP" artisan "$@"); }
# tinker runs the code booted: the statements, then the result expression is
# kept in a file, so tinker's own formatting of the last statement is not
# part of the check. What the code prints on the way is kept for the
# diagnosis after a failure.
#   tink STATEMENTS RESULT_EXPRESSION
tink() {
  rm -f "$APP/storage/marsa-e2e.txt"
  (cd "$APP" && "$PHP" artisan tinker --execute="$1; file_put_contents(storage_path('marsa-e2e.txt'), $2);") \
    >>"$RUNNER_TEMP/tinker.log" 2>&1
  cat "$APP/storage/marsa-e2e.txt" 2>/dev/null || true
}

# $1: the redis client; $2: its class. The cache store and the queue, end to
# end.
laravel_pass() {
  local client=$1 class=$2
  step "Laravel with $client"
  envset REDIS_CLIENT "$client"
  # Without this a pass could go through another store or client and still
  # succeed: Laravel's defaults are the database store and phpredis.
  [ "$(tink "" "implode(' ', [config('cache.default'), config('queue.default'), get_class(Illuminate\Support\Facades\Redis::connection()->client())])")" = "redis redis $class" ] ||
    fail "$client: the app does not use Redis through $class"
  [ "$(tink "cache()->put('marsa-e2e', 'kept-$client', 600)" "cache()->get('marsa-e2e') ?? ''")" = "kept-$client" ] ||
    fail "$client: the cache put and get"
  rm -f "$APP/storage/marsa-e2e-job-$client.txt"
  [ "$(tink "dispatch(new App\Jobs\MarsaE2eJob(storage_path('marsa-e2e-job-$client.txt')))" "'dispatched'")" = dispatched ] ||
    fail "$client: the dispatch"
  run artisan queue:work redis --once
  [ "$(cat "$APP/storage/marsa-e2e-job-$client.txt" 2>/dev/null || true)" = processed ] ||
    fail "$client: the worker did not run the job"
  run artisan cache:clear
  # A default, not an empty answer: a tinker that failed answers nothing.
  [ "$(tink "" "cache()->get('marsa-e2e', 'gone')")" = gone ] || fail "$client: cache:clear left the value"
}

laravel_pass phpredis Redis
run "$PHP" "$COMPOSER" require predis/predis --no-interaction --working-dir="$APP"
laravel_pass predis 'Predis\Client'

step "a stop and a start: the value Laravel cached is still there"
[ "$(tink "cache()->put('marsa-e2e-laravel', 'persistent', 600)" "'stored'")" = stored ] ||
  fail "the value did not go into the cache"
run marsa services stop valkey
run marsa services start valkey
[ "$(tink "" "cache()->get('marsa-e2e-laravel') ?? ''")" = persistent ] ||
  fail "the value Laravel cached did not survive the stop and start"

step "the running version cannot be uninstalled"
refused 'in use' marsa uninstall valkey "$VERSION"
[ -d "$VK" ] || fail "the running version was removed"

step "a stop sends SHUTDOWN SAVE: dump.rdb is written, in under 5 s"
begun=$(date +%s)
run marsa services stop valkey
took=$(($(date +%s) - begun))
echo "the stop took $took s"
[ "$took" -lt 5 ] || fail "the stop took $took s"
[ -s "$DATA/databases/valkey/dump.rdb" ] || fail "no dump.rdb"
grep -q 'DB saved on disk' "$DATA/logs/valkey.log" || fail "no 'DB saved on disk' in the log"
grep -q 'still running after SHUTDOWN SAVE' "$DATA/logs/marsad.log" && fail "SHUTDOWN SAVE did not stop it"
grep -q 'enabled = true' "$DATA/config/global.toml" && fail "the stop did not turn it off"
[ -e "$DATA/run/valkey.pid" ] && fail "the pid record stayed"

refused 'db_server_not_running' marsa db keys valkey/0

step "the next start finds the data"
run marsa services start valkey
[ "$(cli get marsa-e2e)" = kept ] || fail "the data did not survive the stop"
run marsa services stop valkey

step "another program holds the port: refused, with its name"
python3 -c "import socket, time; s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind(('127.0.0.1', $PORT)); s.listen(); time.sleep(300)" &
HOLDER=$!
sleep 1
refused 'service_port_busy' marsa services start valkey
kill "$HOLDER"
wait "$HOLDER" || true

step "it starts with marsad when on"
run marsa services start valkey
run marsa daemon stop
run marsa daemon start
started=false
for _ in $(seq 1 30); do
  if marsa services | grep -qE '^valkey +running'; then
    started=true
    break
  fi
  sleep 1
done
[ "$started" = true ] || fail "valkey did not start with marsad"
# No retry: `running` means the server takes commands.
[ "$(cli ping)" = PONG ] || fail "valkey is running and does not answer"
[ "$(cli get marsa-e2e)" = kept ] || fail "the data did not survive"

step "marsad killed: the next start stops our old valkey-server with SIGTERM, which saves"
OLD=$(valkey_pid)
[ "$(cli set marsa-e2e-orphan saved)" = OK ] || fail "SET"
# marsad writes run/valkey.pid a moment after the server answers. A crash in
# that moment leaves a server it cannot tell, so wait for the record, as a
# user who does not kill marsad at the first PONG does.
for _ in $(seq 1 100); do
  [ -s "$DATA/run/valkey.pid" ] && break
  sleep 0.1
done
echo "--- run/ before the kill"
ls -la "$DATA/run"
[ -s "$DATA/run/valkey.pid" ] || {
  tail -n 20 "$DATA/logs/marsad.log"
  fail "marsad wrote no pid record for valkey in 10 s"
}
pkill -9 -f "marsad.*--data-dir $DATA"
sleep 1
kill -0 "$OLD" || fail "valkey-server died with marsad"
run marsa services start valkey
kill -0 "$OLD" 2>/dev/null && fail "the orphan still runs"
marsa logs valkey | grep -F "that an earlier marsad left running; it ended after SIGTERM" ||
  fail "no line about the orphan"
[ "$(cli get marsa-e2e-orphan)" = saved ] || fail "SIGTERM did not save the data"
run marsa services stop valkey

step "PASS"
