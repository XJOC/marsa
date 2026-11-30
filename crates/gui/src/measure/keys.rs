//! `keys=5000`: the Databases screen on a made-up Valkey of that many keys
//! (ADR 0028, "Window, Valkey's keys"). A made-up source answers the
//! window's reads the way the bridge would, at once, so the measurement
//! needs no daemon: the keys of database 0 page by page to the window's
//! limit, then the largest values a key may hold, opened with the value
//! pane and moved between twenty times. The peak resident memory is
//! sampled as the walk goes; at the end the window leaves the screen, and
//! its memory is read again a few seconds later.
//!
//! The walk is driven by the model's own actions, not by input events: a
//! user reaching these keys clicks a name and the pane, and the actions are
//! what those clicks become.

use marsa_core::db_browser::{ELEMENT_BYTES, KEY_ELEMENTS, KEY_PAGE, VALUE_BYTES};
use marsa_core::types::{
    DbCell, DbKeyDetail, DbKeyValue, DbKeys, DbSources, DbValkeyDatabase, DbValkeyInfo,
    ServiceState,
};

use crate::bridge::{Command, DbCommand, DbUpdate};
use crate::model::{Action, KEY_LIST_LIMIT, KeysAction, Model, Route, Update};

/// The largest string: 64 KiB, the most one value may weigh.
pub(super) const STRING: &str = "laravel_database_settings:big";
/// The largest collection: a list of 500 elements of 8 KiB each, of more
/// than it shows.
pub(super) const LIST: &str = "laravel_database_queues:default";
/// How many times the run opens one of the two: the string, the
/// collection, then twenty moves between them.
pub(super) const OPENS: u32 = 22;

/// The screen with a running Valkey and database 0 of `keys` keys.
pub(super) fn fill(model: &mut Model, keys: usize) {
    model.route = Route::Databases;
    model.session.db.sources = Some(DbSources {
        servers: Vec::new(),
        files: Vec::new(),
        valkey: Some(DbValkeyInfo {
            version: "8.1.11".into(),
            state: ServiceState::Running,
            databases: vec![DbValkeyDatabase {
                db: 0,
                keys: keys as u64,
            }],
            problem: None,
        }),
    });
}

/// The pages of names the run reads: the first with the database, the rest
/// with "More keys", until the window's list is full.
pub(super) fn pages(keys: usize) -> u32 {
    u32::try_from(listed(keys).div_ceil(KEY_PAGE)).unwrap_or(u32::MAX)
}

/// The frames of the walk: the database's first page, each "More keys",
/// then the two keys by turns, a pane step after each collection's open
/// (a new key's pane starts closed, and a string's pane is always shown).
pub(super) fn frames(keys: usize) -> u32 {
    pages(keys) + OPENS + OPENS / 2
}

/// The walk's step `at`: the database and its pages, the largest string,
/// then the largest collection and the string by turns, the collection
/// with the pane on its first element.
pub(super) fn action(at: u32, keys: usize) -> Action {
    let pages = pages(keys);
    if at == 0 {
        return Action::Keys(KeysAction::Database(0));
    }
    if at < pages {
        return Action::Keys(KeysAction::More);
    }
    if at == pages {
        return Action::Keys(KeysAction::Open(STRING.to_owned()));
    }
    // The moves after the string: the collection (two steps: its open,
    // then its pane), the string (one: its pane needs no step), and so
    // on, the collection first as the string is open.
    let mut slot = at - pages - 1;
    let mut visit = 0;
    loop {
        visit += 1;
        let collection = visit % 2 == 1;
        let width = if collection { 2 } else { 1 };
        if slot < width {
            let step = if collection && slot == 1 {
                KeysAction::TogglePane
            } else {
                let name = if collection { LIST } else { STRING };
                KeysAction::Open(name.to_owned())
            };
            return Action::Keys(step);
        }
        slot -= width;
    }
}

/// The made-up source's answer to `command`: `None` when it is not one of
/// its own, `Some(None)` when it needs no answer.
pub(super) fn answer(command: &Command, keys: usize) -> Option<Option<Update>> {
    let Command::Db(command) = command else {
        return None;
    };
    Some(match command {
        DbCommand::ReadKeys { id, request } => Some(Update::Db(DbUpdate::Keys {
            id: *id,
            result: Ok(page(request.cursor, keys)),
        })),
        DbCommand::ReadKey { id, request } => Some(Update::Db(DbUpdate::Key {
            id: *id,
            result: Ok(detail(&request.key)),
        })),
        _ => None,
    })
}

/// The names the window lists, however many the database holds: past its
/// limit the user narrows the search.
fn listed(keys: usize) -> usize {
    keys.min(KEY_LIST_LIMIT)
}

/// The page of names from `cursor`: `KEY_PAGE` at most, as the daemon's
/// own scan stops, and the names end when the window's list is full.
fn page(cursor: u64, keys: usize) -> DbKeys {
    let listed = listed(keys) as u64;
    let start = cursor.min(listed);
    let end = (start + KEY_PAGE as u64).min(listed);
    DbKeys {
        keys: (start..end).map(name).collect(),
        cursor: if end < listed { end } else { 0 },
        unshown: 0,
        total: keys as u64,
    }
}

/// The name of key `at`: the two largest are the first two names, so the
/// list holds what the walk opens.
fn name(at: u64) -> String {
    match at {
        0 => STRING.to_owned(),
        1 => LIST.to_owned(),
        at => format!("laravel_database_cache:{at:05}"),
    }
}

/// The key `name`'s value: the largest string and the largest collection,
/// each as big as the daemon sends it (ADR 0028, section 8), and a small
/// string for any other name.
fn detail(name: &str) -> DbKeyDetail {
    let value = if name == STRING {
        DbKeyValue::String {
            value: DbCell::Text(big_string()),
        }
    } else if name == LIST {
        DbKeyValue::List {
            items: (0..KEY_ELEMENTS).map(|_| DbCell::Text(element())).collect(),
            total: 12_408,
        }
    } else {
        DbKeyValue::String {
            value: DbCell::Text("a:1:{s:4:\"lang\";s:2:\"ar\";}".into()),
        }
    };
    DbKeyDetail {
        // A cache key expires; a queue's list does not.
        ttl: (name != LIST).then_some(3_600),
        value,
    }
}

/// The largest string the daemon sends: `VALUE_BYTES` of made-up PHP
/// serialization, laid out whole in the value pane.
fn big_string() -> String {
    let line = "i:1;s:32:\"0123456789abcdef0123456789abcdef\";";
    let mut text = String::with_capacity(VALUE_BYTES);
    text.push_str("a:2:{s:5:\"theme\";s:4:\"dark\";s:8:\"sessions\";a:5000:{");
    while text.len() + line.len() < VALUE_BYTES {
        text.push_str(line);
    }
    text.push_str(&"x".repeat(VALUE_BYTES - text.len()));
    text
}

/// One element of the largest collection: `ELEMENT_BYTES` of made-up JSON,
/// the most the daemon sends of an element it cannot split.
fn element() -> String {
    let head = "{\"uuid\":\"9b1d-4c2a\",\"job\":\"CallQueuedHandler@call\",\"payload\":\"";
    let mut text = String::with_capacity(ELEMENT_BYTES);
    text.push_str(head);
    text.push_str(&"x".repeat(ELEMENT_BYTES - head.len() - 2));
    text.push_str("\"}");
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Effect, KeyShape};

    #[test]
    fn the_pages_cover_the_listed_keys_and_stop_at_the_windows_limit() {
        assert_eq!(pages(5_000), 13);
        assert_eq!(pages(800), 2);
        assert_eq!(pages(399), 1);
        // However many the database holds, the window lists no more.
        assert_eq!(listed(9_000), KEY_LIST_LIMIT);
        assert_eq!(pages(9_000), 13);
        let first = page(0, 5_000);
        assert_eq!(first.keys.len(), KEY_PAGE);
        assert_eq!(first.cursor, KEY_PAGE as u64);
        assert_eq!(first.total, 5_000);
        // The two largest are names of the list.
        assert_eq!(first.keys[0], STRING);
        assert_eq!(first.keys[1], LIST);
        let last = page(4_800, 5_000);
        assert_eq!(last.keys.len(), 200);
        assert_eq!(last.cursor, 0, "the list is full");
        assert_eq!(page(0, 100).cursor, 0);
    }

    #[test]
    fn the_walk_reads_the_database_its_pages_then_moves_between_the_two_keys() {
        let step = |at| action(at, 5_000);
        assert!(matches!(step(0), Action::Keys(KeysAction::Database(0))));
        for at in 1..13 {
            assert!(matches!(step(at), Action::Keys(KeysAction::More)), "{at}");
        }
        assert_eq!(step(13), Action::Keys(KeysAction::Open(STRING.to_owned())));
        // The collection, its pane, the string; the last step is a pane,
        // so the walk ends with the collection's value on the screen.
        let moves: Vec<String> = (14..frames(5_000))
            .filter_map(|at| match step(at) {
                Action::Keys(KeysAction::Open(name)) => Some(name),
                Action::Keys(KeysAction::TogglePane) => {
                    assert_eq!(
                        step(at - 1),
                        Action::Keys(KeysAction::Open(LIST.to_owned())),
                        "a pane follows a collection at {at}"
                    );
                    None
                }
                _ => panic!("a move at {at}"),
            })
            .collect();
        assert_eq!(moves.len(), OPENS as usize - 1);
        assert_eq!(moves.first().map(String::as_str), Some(LIST));
        assert_eq!(moves.last().map(String::as_str), Some(LIST));
        assert_eq!(moves.iter().filter(|name| *name == LIST).count(), 11);
        assert_eq!(moves.iter().filter(|name| *name == STRING).count(), 10);
        assert_eq!(
            step(frames(5_000) - 1),
            Action::Keys(KeysAction::TogglePane)
        );
        assert_eq!(frames(5_000), 46);
    }

    #[test]
    fn the_values_reach_the_limits_the_daemon_sends() {
        let string = detail(STRING);
        let DbKeyValue::String { value } = string.value else {
            panic!("a string");
        };
        let DbCell::Text(text) = value else {
            panic!("text");
        };
        assert_eq!(text.len(), VALUE_BYTES);
        assert_eq!(string.ttl, Some(3_600));
        let list = detail(LIST);
        let DbKeyValue::List { items, total } = list.value else {
            panic!("a list");
        };
        assert_eq!(items.len(), KEY_ELEMENTS);
        assert_eq!(total, 12_408);
        assert_eq!(list.ttl, None);
        let DbCell::Text(item) = &items[0] else {
            panic!("text");
        };
        assert_eq!(item.len(), ELEMENT_BYTES);
        // Any other name: a small string.
        assert!(matches!(
            detail("laravel_database_cache:00002").value,
            DbKeyValue::String { .. }
        ));
    }

    #[test]
    fn the_source_answers_key_reads_and_nothing_else() {
        let read = Command::Db(DbCommand::ReadKeys {
            id: 7,
            request: marsa_core::types::DbKeysRequest::default(),
        });
        let Some(Some(Update::Db(DbUpdate::Keys {
            id: 7,
            result: Ok(page),
        }))) = answer(&read, 5_000)
        else {
            panic!("a page");
        };
        assert_eq!(page.cursor, KEY_PAGE as u64);
        let key = Command::Db(DbCommand::ReadKey {
            id: 8,
            request: marsa_core::types::DbKeyRequest {
                db: 0,
                key: STRING.into(),
            },
        });
        assert!(matches!(
            answer(&key, 5_000),
            Some(Some(Update::Db(DbUpdate::Key { id: 8, .. })))
        ));
        assert!(matches!(
            answer(&Command::Db(DbCommand::Close), 5_000),
            Some(None)
        ));
        assert!(answer(&Command::Park("/code".into()), 5_000).is_none());
    }

    #[test]
    fn the_walk_fills_the_list_and_opens_the_two_keys_through_the_model() {
        use std::time::Duration;

        use super::super::{Plan, Run};

        let keys = 5_000;
        let plan = Plan {
            sites: 0,
            logs: 0,
            dumps: 0,
            idle: Duration::ZERO,
            scroll: 0,
            sql: 0,
            typing: 0,
            table: 0,
            keys,
        };
        let mut model = Model::default();
        super::super::fill(&mut model, plan);
        let mut run = Run::new(plan);
        run.open_keys(&mut model);
        assert_eq!(model.route, Route::Databases);
        // Every step: its action applied, its command answered at once,
        // as the window does in a frame.
        let mut opens = 0;
        for at in 0..frames(keys) {
            let step = action(at, keys);
            if matches!(step, Action::Keys(KeysAction::Open(_))) {
                opens += 1;
            }
            if let Effect::Send(command) = model.apply_action(step)
                && let Some(Some(update)) = run.answer(&command)
            {
                model.update(update);
            }
            // A new key's pane starts closed, and the step after the
            // collection's open puts it on the first element.
            if at == pages(keys) + 1 || at == pages(keys) + 2 {
                let open = model
                    .session
                    .db
                    .keys
                    .as_ref()
                    .and_then(|keys| keys.open.as_ref())
                    .expect("an open key");
                assert_eq!(open.pane, at == pages(keys) + 2, "at {at}");
            }
        }
        assert_eq!(opens, OPENS);
        assert_eq!(run.values_read, OPENS);
        assert_eq!(run.pages_read, pages(keys) as u64);
        let browser = model.session.db.keys.as_ref().expect("the keys view");
        let list = browser.list.as_ref().expect("the list");
        assert_eq!(list.names.len(), KEY_LIST_LIMIT);
        assert!(!list.more(), "the names are all Valkey had to show");
        assert!(list.names.iter().any(|name| name == STRING));
        assert!(list.names.iter().any(|name| name == LIST));
        // The last open is the collection, with the pane on its first item.
        let open = browser.open.as_ref().expect("an open key");
        assert_eq!(open.name, LIST);
        assert!(open.pane);
        let value = open.value.as_ref().expect("a value");
        assert_eq!(value.shape, KeyShape::List);
        assert_eq!(value.rows.len(), KEY_ELEMENTS);
        // Leaving the screen drops what was read and closes the daemon's
        // connections, as the window does.
        let effect = model.apply_action(Action::Navigate(Route::Home));
        assert!(
            matches!(effect, Effect::Send(Command::Db(DbCommand::Close))),
            "the daemon's connections close"
        );
        assert!(matches!(
            run.answer(&Command::Db(DbCommand::Close)),
            Some(None)
        ));
        let browser = model.session.db.keys.as_ref().expect("the keys view");
        assert!(browser.list.is_none());
        assert!(
            browser
                .open
                .as_ref()
                .is_some_and(|open| open.value.is_none())
        );
    }
}
