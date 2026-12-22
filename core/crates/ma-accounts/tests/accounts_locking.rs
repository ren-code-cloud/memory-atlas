//! Accounts writer-lock acceptance tests (ACC-039, ACC-040, ACC-041).
//!
//! The interruption test spawns this same test binary as a dedicated child,
//! waits until the child holds the accounts writer lock, kills only that
//! child, and verifies the operating system released the lock.

mod common;

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::TestRoot;
use ma_accounts::{AccountsError, AccountsStore};

const CHILD_FLAG: &str = "MA_IMP_01_LOCK_CHILD";
const CHILD_ROOT: &str = "MA_IMP_01_LOCK_ROOT";
const CHILD_READY: &str = "MA_IMP_01_LOCK_READY";

fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if predicate() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    predicate()
}

#[test]
fn second_writer_is_rejected() {
    let root = TestRoot::create("contention");
    let store = AccountsStore::initialize(root.path()).expect("initialize");
    let error = AccountsStore::open(root.path()).expect_err("second writer must fail");
    assert!(
        matches!(error, AccountsError::LockContention),
        "got {error:?}"
    );
    drop(store);
}

#[test]
fn writer_lock_is_released_after_shutdown() {
    let root = TestRoot::create("release");
    let store = AccountsStore::initialize(root.path()).expect("initialize");
    drop(store);
    let reopened = AccountsStore::open(root.path()).expect("lock released on drop");
    drop(reopened);
}

#[test]
fn writer_lock_recovers_after_child_process_interruption() {
    let root = TestRoot::create("child");
    let store = AccountsStore::initialize(root.path()).expect("initialize");
    drop(store);

    let ready = root.path().join("child-ready");
    let executable = std::env::current_exe().expect("current test executable");
    let mut child = Command::new(executable)
        .args(["--exact", "writer_lock_child", "--nocapture"])
        .env(CHILD_FLAG, "1")
        .env(CHILD_ROOT, root.path())
        .env(CHILD_READY, &ready)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn lock child");

    let became_ready = wait_until(Duration::from_secs(20), || ready.exists());
    assert!(
        became_ready,
        "child did not acquire the writer lock in time"
    );

    let contended = AccountsStore::open(root.path()).expect_err("child holds the lock");
    assert!(
        matches!(contended, AccountsError::LockContention),
        "got {contended:?}"
    );

    child.kill().expect("kill only the dedicated child");
    let _ = child.wait();

    let mut recovered = None;
    let mut last_error = None;
    let got_lock = wait_until(Duration::from_secs(20), || {
        match AccountsStore::open(root.path()) {
            Ok(store) => {
                recovered = Some(store);
                true
            }
            Err(error) => {
                last_error = Some(error);
                false
            }
        }
    });
    assert!(
        got_lock,
        "writer lock was not recovered after child death: {last_error:?}"
    );
    drop(recovered);
}

/// Helper executed only in the dedicated child process.
#[test]
fn writer_lock_child() {
    if std::env::var(CHILD_FLAG).as_deref() != Ok("1") {
        return;
    }
    let root = std::env::var(CHILD_ROOT).expect("child root");
    let ready = std::env::var(CHILD_READY).expect("child ready path");
    let store = AccountsStore::open(&root).expect("child opens the store");
    std::fs::write(&ready, b"ready").expect("signal readiness");
    std::thread::sleep(Duration::from_secs(60));
    drop(store);
}
