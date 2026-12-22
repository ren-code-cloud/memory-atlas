//! Accounts schema and connection acceptance tests (ACC-001 to ACC-004,
//! ACC-009, ACC-010) through the public accounts API.
//!
//! ACC-005 to ACC-008 need raw SQLite access or private migration access and
//! run as unit tests in `src/accounts/tests.rs`.

mod common;

use common::TestRoot;
use ma_accounts::{
    approved_table_names, AccountsError, AccountsStore, ACCOUNTS_APPLICATION_ID,
    ACCOUNTS_DB_FILENAME, ACCOUNTS_SCHEMA_VERSION,
};

#[test]
fn fresh_initialize_creates_the_fourteen_approved_tables() {
    let root = TestRoot::create("tables");
    let store = AccountsStore::initialize(root.path()).expect("initialize accounts store");

    let mut tables = store.table_names().expect("table names");
    tables.sort();
    let mut expected: Vec<String> = approved_table_names()
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    expected.sort();

    assert_eq!(tables.len(), 14, "exactly fourteen application tables");
    assert_eq!(tables, expected);
    assert_eq!(
        store.schema_version().expect("schema version"),
        ACCOUNTS_SCHEMA_VERSION
    );
    assert_eq!(
        store.application_id().expect("application id"),
        ACCOUNTS_APPLICATION_ID
    );

    drop(store);
}

#[test]
fn connection_settings_match_the_approved_configuration() {
    let root = TestRoot::create("settings");
    let store = AccountsStore::initialize(root.path()).expect("initialize accounts store");
    let settings = store.settings().expect("settings");
    println!("sqlite version: {}", store.sqlite_version());
    assert_eq!(settings.journal_mode, "wal");
    assert!(settings.foreign_keys);
    assert_eq!(settings.synchronous, 2, "2 is SQLite FULL");
    assert_eq!(settings.busy_timeout_ms, 5_000);
    assert_eq!(settings.application_id, ACCOUNTS_APPLICATION_ID);
    assert_eq!(settings.schema_version, ACCOUNTS_SCHEMA_VERSION);
    assert!(!store.sqlite_version().is_empty());
    drop(store);
}

#[test]
fn foreign_key_check_passes_after_initialization() {
    let root = TestRoot::create("fk-check");
    let store = AccountsStore::initialize(root.path()).expect("initialize accounts store");
    store.check_integrity().expect("foreign keys are intact");
    drop(store);
}

#[test]
fn reopening_is_idempotent() {
    let root = TestRoot::create("reopen");
    let first = AccountsStore::initialize(root.path()).expect("initialize");
    let tables_before = first.table_names().expect("tables");
    let settings_before = first.settings().expect("settings");
    drop(first);

    let mut second = AccountsStore::open(root.path()).expect("reopen");
    second
        .migrate()
        .expect("migrate on current version is a no-op");
    assert_eq!(second.table_names().expect("tables"), tables_before);
    assert_eq!(second.settings().expect("settings"), settings_before);
    assert_eq!(
        second.schema_version().expect("version"),
        ACCOUNTS_SCHEMA_VERSION
    );
    drop(second);
}

#[test]
fn initialize_refuses_an_existing_accounts_database() {
    let root = TestRoot::create("exists");
    let store = AccountsStore::initialize(root.path()).expect("initialize");
    drop(store);
    let error = AccountsStore::initialize(root.path()).expect_err("second initialize must fail");
    assert!(
        matches!(error, AccountsError::AlreadyExists(_)),
        "got {error:?}"
    );
}

#[test]
fn open_does_not_create_a_missing_store() {
    let root = TestRoot::create("missing");
    let error = AccountsStore::open(root.path()).expect_err("open must not create");
    assert!(matches!(error, AccountsError::NotFound(_)), "got {error:?}");
    assert!(!root.path().join(ACCOUNTS_DB_FILENAME).exists());
}
