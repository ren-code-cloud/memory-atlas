//! Representative query-plan evidence for the accounts foundation.
//!
//! Builds a deterministic synthetic fixture and records `EXPLAIN QUERY PLAN`
//! output for twelve representative query shapes. Assertions check that a
//! high-selectivity lookup does not fully scan its target table and, where the
//! schema defines an explicit index for the access path, that the index is
//! used. Exact optimizer wording is printed as evidence, not asserted.
//!
//! This is plan evidence at small scale. It does not claim million-memory
//! scalability; that belongs to MA-SCALE-01.

use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};

use super::store::AccountsStore;
use super::test_support::TestRoot;

const T1: &str = "2026-01-01T00:00:00Z";
const T2: &str = "2026-02-01T00:00:00Z";
const T3: &str = "2026-03-01T00:00:00Z";
const T4: &str = "2026-06-01T00:00:00Z";

const USERS: usize = 1_000;
const ORGANIZATIONS: usize = 20;
const TEAMS_PER_ORGANIZATION: usize = 5;
const SESSIONS_PER_USER: usize = 2;
const INTEGRATIONS: usize = 200;
const SHARING_GRANTS: usize = 400;
const REPOSITORIES: usize = 100;
const AUDIT_EVENTS: usize = 2_000;
const RATE_LIMITS: usize = 500;
const ORG_MEMBERSHIPS_PER_USER: usize = 2;
const TEAM_MEMBERSHIPS_PER_USER: usize = 3;

fn hash(seed: &str) -> String {
    let digest = Sha256::digest(seed.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn user_id(index: usize) -> String {
    format!("user-{index:04}")
}

fn org_id(index: usize) -> String {
    format!("org-{index:02}")
}

fn team_id(index: usize) -> String {
    format!("team-{index:04}")
}

struct FixtureCounts {
    users: i64,
    organizations: i64,
    teams: i64,
    organization_memberships: i64,
    team_memberships: i64,
    user_sessions: i64,
    integrations: i64,
    sharing_grants: i64,
    repositories: i64,
    accounts_audit_events: i64,
    auth_rate_limits: i64,
}

fn seed_fixture(connection: &Connection) {
    for index in 0..USERS {
        let id = user_id(index);
        connection
            .execute(
                "INSERT INTO users(user_id, principal_id, email, full_name, status, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, 'active', ?5, ?5)",
                params![id, format!("human:{id}"), format!("{id}@example.test"), format!("User {index}"), T1],
            )
            .expect("insert user");
    }

    for index in 0..ORGANIZATIONS {
        let id = org_id(index);
        connection
            .execute(
                "INSERT INTO organizations(org_id, name, slug, status, visibility_policy, created_by_user_id, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, 'active', 'member_all', ?4, ?5, ?5)",
                params![id, format!("Organization {index}"), format!("org-{index:02}"), user_id(index), T1],
            )
            .expect("insert organization");
    }

    let teams = ORGANIZATIONS * TEAMS_PER_ORGANIZATION;
    for index in 0..teams {
        connection
            .execute(
                "INSERT INTO teams(team_id, org_id, name, slug, status, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, 'active', ?5, ?5)",
                params![
                    team_id(index),
                    org_id(index / TEAMS_PER_ORGANIZATION),
                    format!("Team {index}"),
                    format!("team-{}", index % TEAMS_PER_ORGANIZATION),
                    T1
                ],
            )
            .expect("insert team");
    }

    for index in 0..USERS {
        for offset in 0..ORG_MEMBERSHIPS_PER_USER {
            connection
                .execute(
                    "INSERT INTO organization_memberships(org_id, user_id, role, status, joined_at, updated_at) \
                     VALUES (?1, ?2, 'member', 'active', ?3, ?3)",
                    params![
                        org_id((index + offset) % ORGANIZATIONS),
                        user_id(index),
                        T1
                    ],
                )
                .expect("insert organization membership");
        }
        for offset in 0..TEAM_MEMBERSHIPS_PER_USER {
            connection
                .execute(
                    "INSERT INTO team_memberships(team_id, user_id, role, status, joined_at, updated_at) \
                     VALUES (?1, ?2, 'member', 'active', ?3, ?3)",
                    params![
                        team_id((index + offset) % teams),
                        user_id(index),
                        T1
                    ],
                )
                .expect("insert team membership");
        }
        for session in 0..SESSIONS_PER_USER {
            let number = index * SESSIONS_PER_USER + session;
            let revoked = if number.is_multiple_of(2) {
                None
            } else {
                Some(T2)
            };
            connection
                .execute(
                    "INSERT INTO user_sessions(session_id, user_id, token_hash, auth_method, created_at, expires_at, idle_expires_at, last_used_at, revoked_at) \
                     VALUES (?1, ?2, ?3, 'password', ?4, ?5, ?6, ?4, ?7)",
                    params![
                        format!("session-{number:05}"),
                        user_id(index),
                        hash(&format!("session-{number}")),
                        T1,
                        T4,
                        T3,
                        revoked
                    ],
                )
                .expect("insert session");
        }
    }

    for index in 0..INTEGRATIONS {
        let previous = if index % 2 == 0 {
            Some(hash(&format!("integration-previous-{index}")))
        } else {
            None
        };
        connection
            .execute(
                "INSERT INTO integrations(integration_id, owner_user_id, platform, scopes, status, credential_hash, previous_credential_hash, grace_expires_at, created_at) \
                 VALUES (?1, ?2, 'opencode', '[]', 'active', ?3, ?4, ?5, ?6)",
                params![
                    format!("integration-{index:04}"),
                    user_id(index % USERS),
                    hash(&format!("integration-current-{index}")),
                    previous,
                    previous.as_ref().map(|_| T3),
                    T1
                ],
            )
            .expect("insert integration");
    }

    for index in 0..SHARING_GRANTS {
        let org = index % ORGANIZATIONS;
        let source = org * TEAMS_PER_ORGANIZATION + (index % TEAMS_PER_ORGANIZATION);
        let target = org * TEAMS_PER_ORGANIZATION + ((index + 1) % TEAMS_PER_ORGANIZATION);
        let revoked = index % 2 == 1;
        let (memory, collection) = if index % 2 == 0 {
            (Some(format!("memory-{index:04}")), None)
        } else {
            (None, Some(format!("collection-{index:04}")))
        };
        connection
            .execute(
                "INSERT INTO sharing_grants(grant_id, org_id, source_team_id, source_memory_id, source_collection_id, target_team_id, capability, granted_by_user_id, status, created_at, updated_at, revoked_at, revoked_by_user_id) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'read', ?7, ?8, ?9, ?9, ?10, ?11)",
                params![
                    format!("grant-{index:04}"),
                    org_id(org),
                    team_id(source),
                    memory,
                    collection,
                    team_id(target),
                    user_id(index % USERS),
                    if revoked { "revoked" } else { "active" },
                    T1,
                    if revoked { Some(T2) } else { None },
                    if revoked { Some(user_id(index % USERS)) } else { None }
                ],
            )
            .expect("insert sharing grant");
    }

    for index in 0..REPOSITORIES {
        let (kind, owner) = if index < ORGANIZATIONS {
            ("org", org_id(index))
        } else {
            ("user", user_id(index - ORGANIZATIONS))
        };
        let root = format!("owners/{owner}/repository-{index:03}");
        let database = format!("{root}/.state/operational.sqlite3");
        connection
            .execute(
                "INSERT INTO repositories(repository_id, kind, owner_id, root_ref, database_ref, provisioning_state, created_at, activated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, 'provisioning', ?6, NULL)",
                params![
                    format!("repository-{index:04}"),
                    kind,
                    owner,
                    root,
                    database,
                    T1
                ],
            )
            .expect("insert repository");
    }

    for index in 0..AUDIT_EVENTS {
        connection
            .execute(
                "INSERT INTO accounts_audit_events(audit_id, occurred_at, event_type, request_id, actor_user_id, target_kind, target_id, result, details) \
                 VALUES (?1, ?2, 'user.created', ?3, ?4, 'user', ?5, 'success', '{}')",
                params![
                    format!("audit-{index:05}"),
                    T1,
                    format!("request-{:04}", index % 500),
                    user_id(index % USERS),
                    user_id(index % USERS)
                ],
            )
            .expect("insert audit event");
    }

    let buckets = [
        "login_email",
        "login_ip",
        "reset_email",
        "reset_ip",
        "register_ip",
    ];
    for index in 0..RATE_LIMITS {
        connection
            .execute(
                "INSERT INTO auth_rate_limits(bucket, subject_hash, window_started_at, attempt_count, blocked_until, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?3)",
                params![
                    buckets[index % buckets.len()],
                    hash(&format!("rate-subject-{index}")),
                    T1,
                    (index % 7) as i64,
                    if index % 10 == 0 { Some(T2) } else { None }
                ],
            )
            .expect("insert rate limit");
    }
}

fn count(connection: &Connection, table: &str) -> i64 {
    connection
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .expect("count fixture rows")
}

fn measure_counts(connection: &Connection) -> FixtureCounts {
    FixtureCounts {
        users: count(connection, "users"),
        organizations: count(connection, "organizations"),
        teams: count(connection, "teams"),
        organization_memberships: count(connection, "organization_memberships"),
        team_memberships: count(connection, "team_memberships"),
        user_sessions: count(connection, "user_sessions"),
        integrations: count(connection, "integrations"),
        sharing_grants: count(connection, "sharing_grants"),
        repositories: count(connection, "repositories"),
        accounts_audit_events: count(connection, "accounts_audit_events"),
        auth_rate_limits: count(connection, "auth_rate_limits"),
    }
}

fn explain(connection: &Connection, sql: &str) -> Vec<String> {
    let mut statement = connection
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .unwrap_or_else(|error| panic!("prepare plan for {sql}: {error}"));
    let rows = statement
        .query_map([], |row| row.get::<_, String>(3))
        .unwrap_or_else(|error| panic!("run plan for {sql}: {error}"));
    rows.map(|row| row.expect("plan row")).collect()
}

struct PlanCase {
    id: &'static str,
    purpose: &'static str,
    sql: String,
    forbidden_full_scans: Vec<&'static str>,
    expected_index: Option<&'static str>,
}

#[test]
fn representative_query_plans_use_indexes() {
    let root = TestRoot::create("query-plans");
    let store = AccountsStore::initialize(root.path()).expect("initialize accounts store");
    let connection = store.connection_for_test();
    let transaction = connection
        .unchecked_transaction()
        .expect("begin fixture transaction");
    seed_fixture(&transaction);
    transaction.commit().expect("commit fixture");

    let counts = measure_counts(connection);
    println!("sqlite version: {}", rusqlite::version());
    println!("fixture users: {}", counts.users);
    println!("fixture organizations: {}", counts.organizations);
    println!("fixture teams: {}", counts.teams);
    println!(
        "fixture organization_memberships: {}",
        counts.organization_memberships
    );
    println!("fixture team_memberships: {}", counts.team_memberships);
    println!("fixture user_sessions: {}", counts.user_sessions);
    println!("fixture integrations: {}", counts.integrations);
    println!("fixture sharing_grants: {}", counts.sharing_grants);
    println!("fixture repositories: {}", counts.repositories);
    println!(
        "fixture accounts_audit_events: {}",
        counts.accounts_audit_events
    );
    println!("fixture auth_rate_limits: {}", counts.auth_rate_limits);
    assert_eq!(counts.users, USERS as i64);
    assert_eq!(counts.organizations, ORGANIZATIONS as i64);
    assert_eq!(
        counts.teams,
        (ORGANIZATIONS * TEAMS_PER_ORGANIZATION) as i64
    );
    assert_eq!(
        counts.organization_memberships,
        (USERS * ORG_MEMBERSHIPS_PER_USER) as i64
    );
    assert_eq!(
        counts.team_memberships,
        (USERS * TEAM_MEMBERSHIPS_PER_USER) as i64
    );
    assert_eq!(counts.user_sessions, (USERS * SESSIONS_PER_USER) as i64);
    assert_eq!(counts.integrations, INTEGRATIONS as i64);
    assert_eq!(counts.sharing_grants, SHARING_GRANTS as i64);
    assert_eq!(counts.repositories, REPOSITORIES as i64);
    assert_eq!(counts.accounts_audit_events, AUDIT_EVENTS as i64);
    assert_eq!(counts.auth_rate_limits, RATE_LIMITS as i64);

    let session_token = hash("session-500");
    let current_credential = hash("integration-current-100");
    let previous_credential = hash("integration-previous-100");
    let cases = vec![
        PlanCase {
            id: "PLAN-R1-01",
            purpose: "user lookup by normalized email",
            sql: "SELECT user_id FROM users WHERE email = 'user-0500@example.test'".to_owned(),
            forbidden_full_scans: vec!["users"],
            expected_index: None,
        },
        PlanCase {
            id: "PLAN-R1-02",
            purpose: "user session lookup by token hash",
            sql: format!(
                "SELECT user_id FROM user_sessions WHERE token_hash = '{session_token}'"
            ),
            forbidden_full_scans: vec!["user_sessions"],
            expected_index: None,
        },
        PlanCase {
            id: "PLAN-R1-03",
            purpose: "user session lookup by user and revocation state",
            sql: "SELECT session_id FROM user_sessions WHERE user_id = 'user-0500' AND revoked_at IS NULL"
                .to_owned(),
            forbidden_full_scans: vec!["user_sessions"],
            expected_index: Some("ix_user_sessions_user_state"),
        },
        PlanCase {
            id: "PLAN-R1-04",
            purpose: "active organization membership lookup",
            sql: "SELECT role FROM organization_memberships WHERE user_id = 'user-0500' AND status = 'active'"
                .to_owned(),
            forbidden_full_scans: vec!["organization_memberships"],
            expected_index: Some("ix_org_memberships_user_status"),
        },
        PlanCase {
            id: "PLAN-R1-05",
            purpose: "active team membership lookup",
            sql: "SELECT role FROM team_memberships WHERE user_id = 'user-0500' AND status = 'active'"
                .to_owned(),
            forbidden_full_scans: vec!["team_memberships"],
            expected_index: Some("ix_team_memberships_user_status"),
        },
        PlanCase {
            id: "PLAN-R1-06",
            purpose: "integration lookup by current credential hash",
            sql: format!(
                "SELECT integration_id FROM integrations WHERE credential_hash = '{current_credential}'"
            ),
            forbidden_full_scans: vec!["integrations"],
            expected_index: Some("ux_integrations_current_credential"),
        },
        PlanCase {
            id: "PLAN-R1-07",
            purpose: "integration lookup by previous credential hash",
            sql: format!(
                "SELECT integration_id FROM integrations WHERE previous_credential_hash = '{previous_credential}'"
            ),
            forbidden_full_scans: vec!["integrations"],
            expected_index: Some("ux_integrations_previous_credential"),
        },
        PlanCase {
            id: "PLAN-R1-08",
            purpose: "active sharing grants for a target team",
            sql: "SELECT grant_id FROM sharing_grants WHERE target_team_id = 'team-0001' AND status = 'active'"
                .to_owned(),
            forbidden_full_scans: vec!["sharing_grants"],
            expected_index: Some("ix_sharing_grants_target_status"),
        },
        PlanCase {
            id: "PLAN-R1-09",
            purpose: "repository lookup by owner kind and id",
            sql: "SELECT repository_id FROM repositories WHERE kind = 'user' AND owner_id = 'user-0000'"
                .to_owned(),
            forbidden_full_scans: vec!["repositories"],
            expected_index: None,
        },
        PlanCase {
            id: "PLAN-R1-10",
            purpose: "audit event lookup by request id",
            sql: "SELECT audit_id FROM accounts_audit_events WHERE request_id = 'request-0100'"
                .to_owned(),
            forbidden_full_scans: vec!["accounts_audit_events"],
            expected_index: Some("ix_accounts_audit_request"),
        },
        PlanCase {
            id: "PLAN-R1-11",
            purpose: "expired session cleanup",
            sql: format!("SELECT session_id FROM user_sessions WHERE expires_at < '{T2}'"),
            forbidden_full_scans: vec!["user_sessions"],
            expected_index: Some("ix_user_sessions_expires"),
        },
        PlanCase {
            id: "PLAN-R1-12",
            purpose: "authentication rate-limit bucket lookup",
            sql: format!(
                "SELECT attempt_count FROM auth_rate_limits WHERE bucket = 'login_email' AND subject_hash = '{}'",
                hash("rate-subject-0")
            ),
            forbidden_full_scans: vec!["auth_rate_limits"],
            expected_index: None,
        },
    ];

    let mut failures = Vec::new();
    for case in &cases {
        let plan = explain(connection, &case.sql);
        println!("{} purpose={}", case.id, case.purpose);
        println!("{} sql={}", case.id, case.sql);
        for detail in &plan {
            println!("{} plan={detail}", case.id);
        }
        for table in &case.forbidden_full_scans {
            let scan_prefix = format!("SCAN {table}");
            if plan.iter().any(|detail| detail.starts_with(&scan_prefix)) {
                failures.push(format!("{} fully scans {table}", case.id));
            }
        }
        if let Some(index) = case.expected_index {
            if !plan.iter().any(|detail| detail.contains(index)) {
                failures.push(format!("{} does not use {index}", case.id));
            }
        }
        if !plan
            .iter()
            .any(|detail| detail.contains("USING INDEX") || detail.contains("USING COVERING INDEX"))
        {
            failures.push(format!("{} uses no index", case.id));
        }
    }
    assert!(failures.is_empty(), "plan evidence failures: {failures:?}");
}
