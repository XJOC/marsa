use super::*;
use std::fs;

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

#[test]
fn a_stop_may_take_its_waits_and_the_margin_up_to_a_minute() {
    use marsa_core::services::Signal;
    let secs = Duration::from_secs;
    assert_eq!(stop_limit(&StopMethod::term(secs(2))), secs(7));
    // PostgreSQL: SIGINT and SIGQUIT, 10 s each.
    let postgres = StopMethod::signals([(Signal::Int, secs(10)), (Signal::Quit, secs(10))]);
    assert_eq!(stop_limit(&postgres), secs(25));
    // A method that would wait longer is cut at a minute.
    let endless = StopMethod::signals([(Signal::Int, Duration::MAX)]);
    assert_eq!(stop_limit(&endless), STOP_LIMIT_MAX);
    let long = StopMethod::term(secs(90));
    assert_eq!(stop_limit(&long), secs(60));
}

#[test]
fn a_log_file_moves_to_dot_1_past_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("caddy.log");
    let older = dir.path().join("caddy.log.1");
    // Each line is 7 bytes; two fit in 20.
    let mut log = LogFile::open(&path, 20).unwrap();
    for n in 1..=5 {
        log.write_all(format!("line {n}\n").as_bytes()).unwrap();
    }
    // 1 and 2 filled the first file, 3 and 4 the second, 5 the third. The
    // second replaced the first as `.1`.
    assert_eq!(read(&older), "line 3\nline 4\n");
    assert_eq!(read(&path), "line 5\n");
}

#[test]
fn a_log_file_counts_what_it_already_holds() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("marsad.log");
    fs::write(&path, "0123456789abcdef").unwrap();
    let mut log = LogFile::open(&path, 20).unwrap();
    log.write_all(b"new line\n").unwrap();
    assert_eq!(read(&dir.path().join("marsad.log.1")), "0123456789abcdef");
    assert_eq!(read(&path), "new line\n");
}

#[test]
fn a_write_larger_than_the_limit_goes_into_an_empty_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.log");
    let mut log = LogFile::open(&path, 4).unwrap();
    log.write_all(b"longer than four\n").unwrap();
    assert_eq!(read(&path), "longer than four\n");
    assert!(!dir.path().join("big.log.1").exists());
    log.write_all(b"next\n").unwrap();
    assert_eq!(read(&dir.path().join("big.log.1")), "longer than four\n");
    assert_eq!(read(&path), "next\n");
}

#[test]
fn a_failed_move_writes_nothing_and_is_tried_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("svc.log");
    let older = dir.path().join("svc.log.1");
    let mut log = LogFile::open(&path, 10).unwrap();
    log.write_all(b"12345678\n").unwrap();
    // A folder named `svc.log.1` makes the rename fail on every OS.
    fs::create_dir(&older).unwrap();
    fs::write(older.join("keep"), "x").unwrap();
    assert!(log.write_all(b"second\n").is_err());
    assert_eq!(read(&path), "12345678\n");
    fs::remove_dir_all(&older).unwrap();
    log.write_all(b"second\n").unwrap();
    assert_eq!(read(&older), "12345678\n");
    assert_eq!(read(&path), "second\n");
}
