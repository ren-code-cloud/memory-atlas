//! Schema constants and the version 1 accounts DDL.
//!
//! All names in this file are static. Runtime values never reach SQL text.

/// Accounts database file name at the deployment data root (S18-01).
pub const ACCOUNTS_DB_FILENAME: &str = "accounts.sqlite3";
/// Writer lock path relative to the data root.
pub const ACCOUNTS_LOCK_RELATIVE_PATH: &str = ".state/accounts.writer.lock";
/// SQLite application identifier for the accounts database (S18-11).
///
/// The value is `0x4D415331`, the ASCII bytes `MAS1`, as a positive 32-bit
/// integer: 1,296,126,769.
pub const ACCOUNTS_APPLICATION_ID: i32 = 0x4D41_5331;
/// Initial accounts schema version (S18-02).
pub const ACCOUNTS_SCHEMA_VERSION: i64 = 1;

/// The fourteen approved application tables (S18-03).
pub const TABLE_NAMES: [&str; 14] = [
    "users",
    "user_credentials",
    "user_sessions",
    "invites",
    "password_reset_tokens",
    "organizations",
    "organization_memberships",
    "teams",
    "team_memberships",
    "sharing_grants",
    "integrations",
    "repositories",
    "accounts_audit_events",
    "auth_rate_limits",
];

pub(crate) const EXPLICIT_INDEX_NAMES: [&str; 24] = [
    "ux_user_credentials_active_password",
    "ix_user_credentials_user",
    "ix_user_sessions_user_state",
    "ix_user_sessions_expires",
    "ix_user_sessions_idle_expires",
    "ix_invites_email_status",
    "ix_invites_expires",
    "ix_password_reset_user",
    "ix_password_reset_expires",
    "ix_org_memberships_user_status",
    "ix_team_memberships_user_status",
    "ix_sharing_grants_target_status",
    "ix_sharing_grants_source_memory",
    "ix_sharing_grants_source_collection",
    "ix_sharing_grants_expires",
    "ix_integrations_owner",
    "ux_integrations_current_credential",
    "ux_integrations_previous_credential",
    "ix_accounts_audit_occurred",
    "ix_accounts_audit_request",
    "ix_accounts_audit_actor",
    "ix_accounts_audit_target",
    "ix_auth_rate_limits_blocked",
    "ix_auth_rate_limits_updated",
];

pub(crate) const TRIGGER_NAMES: [&str; 2] = [
    "trg_integrations_credential_insert",
    "trg_integrations_credential_update",
];

/// Approved authentication rate-limit buckets.
pub(crate) const RATE_LIMIT_BUCKETS: [&str; 5] = [
    "login_email",
    "login_ip",
    "reset_email",
    "reset_ip",
    "register_ip",
];

/// Column names in declaration order for each application table.
pub(crate) const EXPECTED_COLUMNS: &[(&str, &[&str])] = &[
    (
        "users",
        &[
            "user_id",
            "principal_id",
            "email",
            "full_name",
            "display_name",
            "status",
            "created_at",
            "updated_at",
        ],
    ),
    (
        "user_credentials",
        &[
            "credential_id",
            "user_id",
            "kind",
            "provider",
            "subject",
            "secret_material",
            "created_at",
            "revoked_at",
        ],
    ),
    (
        "user_sessions",
        &[
            "session_id",
            "user_id",
            "token_hash",
            "auth_method",
            "active_org_id",
            "active_team_id",
            "created_at",
            "expires_at",
            "idle_expires_at",
            "last_used_at",
            "revoked_at",
        ],
    ),
    (
        "invites",
        &[
            "invite_id",
            "org_id",
            "email",
            "invited_by_user_id",
            "role_hint",
            "token_hash",
            "status",
            "expires_at",
            "created_at",
            "accepted_at",
            "accepted_user_id",
            "acceptance_attempts",
        ],
    ),
    (
        "password_reset_tokens",
        &[
            "reset_id",
            "user_id",
            "token_hash",
            "expires_at",
            "attempts",
            "created_at",
            "consumed_at",
        ],
    ),
    (
        "organizations",
        &[
            "org_id",
            "name",
            "slug",
            "status",
            "visibility_policy",
            "created_by_user_id",
            "created_at",
            "updated_at",
        ],
    ),
    (
        "organization_memberships",
        &[
            "org_id",
            "user_id",
            "role",
            "status",
            "joined_at",
            "updated_at",
        ],
    ),
    (
        "teams",
        &[
            "team_id",
            "org_id",
            "name",
            "slug",
            "status",
            "created_at",
            "updated_at",
        ],
    ),
    (
        "team_memberships",
        &[
            "team_id",
            "user_id",
            "role",
            "status",
            "joined_at",
            "updated_at",
        ],
    ),
    (
        "sharing_grants",
        &[
            "grant_id",
            "org_id",
            "source_team_id",
            "source_memory_id",
            "source_collection_id",
            "target_team_id",
            "capability",
            "granted_by_user_id",
            "status",
            "created_at",
            "updated_at",
            "expires_at",
            "revoked_at",
            "revoked_by_user_id",
        ],
    ),
    (
        "integrations",
        &[
            "integration_id",
            "owner_user_id",
            "platform",
            "scopes",
            "status",
            "credential_hash",
            "previous_credential_hash",
            "grace_expires_at",
            "created_at",
            "credential_rotated_at",
            "revoked_at",
        ],
    ),
    (
        "repositories",
        &[
            "repository_id",
            "kind",
            "owner_id",
            "root_ref",
            "database_ref",
            "provisioning_state",
            "created_at",
            "activated_at",
        ],
    ),
    (
        "accounts_audit_events",
        &[
            "audit_id",
            "occurred_at",
            "event_type",
            "request_id",
            "actor_user_id",
            "actor_principal_id",
            "org_id",
            "team_id",
            "target_kind",
            "target_id",
            "result",
            "details",
        ],
    ),
    (
        "auth_rate_limits",
        &[
            "bucket",
            "subject_hash",
            "window_started_at",
            "attempt_count",
            "blocked_until",
            "updated_at",
        ],
    ),
];

/// Version 1 DDL. Applied in one transaction with the identity and version.
pub(crate) const SCHEMA_V1: &str = r#"
CREATE TABLE users(
    user_id TEXT PRIMARY KEY NOT NULL CHECK(length(user_id) > 0),
    principal_id TEXT NOT NULL UNIQUE CHECK(length(principal_id) > 0),
    email TEXT NOT NULL UNIQUE CHECK(length(email) > 0 AND instr(email, '@') > 1),
    full_name TEXT NOT NULL CHECK(length(trim(full_name)) > 0),
    display_name TEXT,
    status TEXT NOT NULL CHECK(status IN ('active', 'disabled')),
    created_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', created_at) IS created_at),
    updated_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', updated_at) IS updated_at),
    CHECK(updated_at >= created_at)
) STRICT;

CREATE TABLE organizations(
    org_id TEXT PRIMARY KEY NOT NULL CHECK(length(org_id) > 0),
    name TEXT NOT NULL CHECK(length(trim(name)) > 0),
    slug TEXT NOT NULL UNIQUE CHECK(length(slug) > 0),
    status TEXT NOT NULL CHECK(status IN ('active', 'suspended', 'archived')),
    visibility_policy TEXT NOT NULL DEFAULT 'member_all'
        CHECK(visibility_policy IN ('member_all')),
    created_by_user_id TEXT NOT NULL REFERENCES users(user_id),
    created_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', created_at) IS created_at),
    updated_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', updated_at) IS updated_at),
    CHECK(updated_at >= created_at)
) STRICT;

CREATE TABLE teams(
    team_id TEXT PRIMARY KEY NOT NULL CHECK(length(team_id) > 0),
    org_id TEXT NOT NULL REFERENCES organizations(org_id),
    name TEXT NOT NULL CHECK(length(trim(name)) > 0),
    slug TEXT NOT NULL CHECK(length(slug) > 0),
    status TEXT NOT NULL CHECK(status IN ('active', 'archived')),
    created_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', created_at) IS created_at),
    updated_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', updated_at) IS updated_at),
    UNIQUE(org_id, slug),
    UNIQUE(org_id, team_id),
    CHECK(updated_at >= created_at)
) STRICT;

CREATE TABLE user_credentials(
    credential_id TEXT PRIMARY KEY NOT NULL CHECK(length(credential_id) > 0),
    user_id TEXT NOT NULL REFERENCES users(user_id),
    kind TEXT NOT NULL CHECK(kind IN ('password')),
    provider TEXT,
    subject TEXT,
    secret_material TEXT NOT NULL CHECK(length(secret_material) > 0),
    created_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', created_at) IS created_at),
    revoked_at TEXT CHECK(revoked_at IS NULL OR strftime('%Y-%m-%dT%H:%M:%SZ', revoked_at) IS revoked_at),
    CHECK(kind <> 'password' OR (
        length(secret_material) >= 32
        AND secret_material GLOB '$argon2id$v=19$m=[1-9]*,t=[1-9]*,p=[1-9]*$*$*'
        AND secret_material NOT GLOB '*[^$A-Za-z0-9=,+/]*'
        AND secret_material NOT GLOB '*$'
        AND secret_material NOT GLOB '*$$*'
    )),
    CHECK(kind <> 'password' OR (provider IS NULL AND subject IS NULL)),
    CHECK(revoked_at IS NULL OR revoked_at >= created_at)
) STRICT;
CREATE UNIQUE INDEX ux_user_credentials_active_password
    ON user_credentials(user_id) WHERE kind = 'password' AND revoked_at IS NULL;
CREATE INDEX ix_user_credentials_user ON user_credentials(user_id);

CREATE TABLE user_sessions(
    session_id TEXT PRIMARY KEY NOT NULL CHECK(length(session_id) > 0),
    user_id TEXT NOT NULL REFERENCES users(user_id),
    token_hash TEXT NOT NULL UNIQUE
        CHECK(length(token_hash) = 64 AND token_hash NOT GLOB '*[^0-9a-f]*'),
    auth_method TEXT NOT NULL CHECK(length(auth_method) > 0),
    active_org_id TEXT REFERENCES organizations(org_id),
    active_team_id TEXT,
    created_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', created_at) IS created_at),
    expires_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', expires_at) IS expires_at),
    idle_expires_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', idle_expires_at) IS idle_expires_at),
    last_used_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', last_used_at) IS last_used_at),
    revoked_at TEXT CHECK(revoked_at IS NULL OR strftime('%Y-%m-%dT%H:%M:%SZ', revoked_at) IS revoked_at),
    CHECK(expires_at >= created_at),
    CHECK(idle_expires_at >= created_at AND idle_expires_at <= expires_at),
    CHECK(last_used_at >= created_at AND last_used_at <= idle_expires_at),
    CHECK(revoked_at IS NULL OR revoked_at >= created_at),
    CHECK(active_team_id IS NULL OR active_org_id IS NOT NULL),
    FOREIGN KEY(active_org_id, active_team_id) REFERENCES teams(org_id, team_id)
) STRICT;
CREATE INDEX ix_user_sessions_user_state ON user_sessions(user_id, revoked_at);
CREATE INDEX ix_user_sessions_expires ON user_sessions(expires_at);
CREATE INDEX ix_user_sessions_idle_expires ON user_sessions(idle_expires_at);

CREATE TABLE invites(
    invite_id TEXT PRIMARY KEY NOT NULL CHECK(length(invite_id) > 0),
    org_id TEXT REFERENCES organizations(org_id),
    email TEXT NOT NULL CHECK(length(email) > 0 AND instr(email, '@') > 1),
    invited_by_user_id TEXT NOT NULL REFERENCES users(user_id),
    role_hint TEXT CHECK(role_hint IS NULL OR length(role_hint) > 0),
    token_hash TEXT NOT NULL UNIQUE
        CHECK(length(token_hash) = 64 AND token_hash NOT GLOB '*[^0-9a-f]*'),
    status TEXT NOT NULL CHECK(status IN ('pending', 'accepted', 'expired', 'revoked')),
    expires_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', expires_at) IS expires_at),
    created_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', created_at) IS created_at),
    accepted_at TEXT CHECK(accepted_at IS NULL OR strftime('%Y-%m-%dT%H:%M:%SZ', accepted_at) IS accepted_at),
    accepted_user_id TEXT REFERENCES users(user_id),
    acceptance_attempts INTEGER NOT NULL DEFAULT 0 CHECK(acceptance_attempts >= 0),
    CHECK(expires_at >= created_at),
    CHECK(accepted_at IS NULL OR accepted_at >= created_at),
    CHECK(status <> 'accepted' OR (accepted_at IS NOT NULL AND accepted_user_id IS NOT NULL)),
    CHECK(status = 'accepted' OR (accepted_at IS NULL AND accepted_user_id IS NULL))
) STRICT;
CREATE INDEX ix_invites_email_status ON invites(email, status);
CREATE INDEX ix_invites_expires ON invites(expires_at);

CREATE TABLE password_reset_tokens(
    reset_id TEXT PRIMARY KEY NOT NULL CHECK(length(reset_id) > 0),
    user_id TEXT NOT NULL REFERENCES users(user_id),
    token_hash TEXT NOT NULL UNIQUE
        CHECK(length(token_hash) = 64 AND token_hash NOT GLOB '*[^0-9a-f]*'),
    expires_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', expires_at) IS expires_at),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts >= 0),
    created_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', created_at) IS created_at),
    consumed_at TEXT CHECK(consumed_at IS NULL OR strftime('%Y-%m-%dT%H:%M:%SZ', consumed_at) IS consumed_at),
    CHECK(expires_at >= created_at),
    CHECK(consumed_at IS NULL OR consumed_at >= created_at)
) STRICT;
CREATE INDEX ix_password_reset_user ON password_reset_tokens(user_id);
CREATE INDEX ix_password_reset_expires ON password_reset_tokens(expires_at);

CREATE TABLE organization_memberships(
    org_id TEXT NOT NULL REFERENCES organizations(org_id),
    user_id TEXT NOT NULL REFERENCES users(user_id),
    role TEXT NOT NULL CHECK(role IN ('owner', 'admin', 'member')),
    status TEXT NOT NULL CHECK(status IN ('active', 'suspended', 'removed')),
    joined_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', joined_at) IS joined_at),
    updated_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', updated_at) IS updated_at),
    PRIMARY KEY(org_id, user_id),
    CHECK(updated_at >= joined_at)
) STRICT;
CREATE INDEX ix_org_memberships_user_status ON organization_memberships(user_id, status);

CREATE TABLE team_memberships(
    team_id TEXT NOT NULL REFERENCES teams(team_id),
    user_id TEXT NOT NULL REFERENCES users(user_id),
    role TEXT NOT NULL CHECK(role IN ('admin', 'member')),
    status TEXT NOT NULL CHECK(status IN ('active', 'suspended', 'removed')),
    joined_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', joined_at) IS joined_at),
    updated_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', updated_at) IS updated_at),
    PRIMARY KEY(team_id, user_id),
    CHECK(updated_at >= joined_at)
) STRICT;
CREATE INDEX ix_team_memberships_user_status ON team_memberships(user_id, status);

CREATE TABLE sharing_grants(
    grant_id TEXT PRIMARY KEY NOT NULL CHECK(length(grant_id) > 0),
    org_id TEXT NOT NULL REFERENCES organizations(org_id),
    source_team_id TEXT NOT NULL,
    source_memory_id TEXT,
    source_collection_id TEXT,
    target_team_id TEXT NOT NULL,
    capability TEXT NOT NULL CHECK(capability IN ('read')),
    granted_by_user_id TEXT NOT NULL REFERENCES users(user_id),
    status TEXT NOT NULL CHECK(status IN ('active', 'revoked', 'expired')),
    created_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', created_at) IS created_at),
    updated_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', updated_at) IS updated_at),
    expires_at TEXT CHECK(expires_at IS NULL OR strftime('%Y-%m-%dT%H:%M:%SZ', expires_at) IS expires_at),
    revoked_at TEXT CHECK(revoked_at IS NULL OR strftime('%Y-%m-%dT%H:%M:%SZ', revoked_at) IS revoked_at),
    revoked_by_user_id TEXT REFERENCES users(user_id),
    CHECK(source_team_id <> target_team_id),
    CHECK((source_memory_id IS NULL) + (source_collection_id IS NULL) = 1),
    CHECK(source_memory_id IS NULL OR length(source_memory_id) > 0),
    CHECK(source_collection_id IS NULL OR length(source_collection_id) > 0),
    CHECK(updated_at >= created_at),
    CHECK(expires_at IS NULL OR expires_at >= created_at),
    CHECK(revoked_at IS NULL OR revoked_at >= created_at),
    CHECK(status <> 'revoked' OR (revoked_at IS NOT NULL AND revoked_by_user_id IS NOT NULL)),
    CHECK(status = 'revoked' OR revoked_at IS NULL),
    CHECK(revoked_by_user_id IS NULL OR revoked_at IS NOT NULL),
    FOREIGN KEY(org_id, source_team_id) REFERENCES teams(org_id, team_id),
    FOREIGN KEY(org_id, target_team_id) REFERENCES teams(org_id, team_id)
) STRICT;
CREATE INDEX ix_sharing_grants_target_status ON sharing_grants(target_team_id, status);
CREATE INDEX ix_sharing_grants_source_memory ON sharing_grants(source_memory_id);
CREATE INDEX ix_sharing_grants_source_collection ON sharing_grants(source_collection_id);
CREATE INDEX ix_sharing_grants_expires ON sharing_grants(expires_at);

CREATE TABLE integrations(
    integration_id TEXT PRIMARY KEY NOT NULL CHECK(length(integration_id) > 0),
    owner_user_id TEXT NOT NULL REFERENCES users(user_id),
    platform TEXT NOT NULL CHECK(length(platform) > 0),
    scopes TEXT NOT NULL CHECK(json_valid(scopes) AND json_type(scopes) = 'array'),
    status TEXT NOT NULL CHECK(status IN ('active', 'suspended', 'revoked')),
    credential_hash TEXT CHECK(credential_hash IS NULL OR
        (length(credential_hash) = 64 AND credential_hash NOT GLOB '*[^0-9a-f]*')),
    previous_credential_hash TEXT CHECK(previous_credential_hash IS NULL OR
        (length(previous_credential_hash) = 64 AND previous_credential_hash NOT GLOB '*[^0-9a-f]*')),
    grace_expires_at TEXT CHECK(grace_expires_at IS NULL OR
        strftime('%Y-%m-%dT%H:%M:%SZ', grace_expires_at) IS grace_expires_at),
    created_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', created_at) IS created_at),
    credential_rotated_at TEXT CHECK(credential_rotated_at IS NULL OR
        strftime('%Y-%m-%dT%H:%M:%SZ', credential_rotated_at) IS credential_rotated_at),
    revoked_at TEXT CHECK(revoked_at IS NULL OR strftime('%Y-%m-%dT%H:%M:%SZ', revoked_at) IS revoked_at),
    CHECK(status <> 'active' OR credential_hash IS NOT NULL),
    CHECK(previous_credential_hash IS NULL OR grace_expires_at IS NOT NULL),
    CHECK(grace_expires_at IS NULL OR previous_credential_hash IS NOT NULL),
    CHECK(credential_hash IS NULL OR previous_credential_hash IS NULL OR
        credential_hash <> previous_credential_hash),
    CHECK(revoked_at IS NULL OR revoked_at >= created_at),
    CHECK(grace_expires_at IS NULL OR grace_expires_at >= created_at)
) STRICT;
CREATE INDEX ix_integrations_owner ON integrations(owner_user_id);
CREATE UNIQUE INDEX ux_integrations_current_credential
    ON integrations(credential_hash) WHERE credential_hash IS NOT NULL;
CREATE UNIQUE INDEX ux_integrations_previous_credential
    ON integrations(previous_credential_hash) WHERE previous_credential_hash IS NOT NULL;
CREATE TRIGGER trg_integrations_credential_insert
BEFORE INSERT ON integrations
FOR EACH ROW
WHEN (NEW.credential_hash IS NOT NULL AND EXISTS(
          SELECT 1 FROM integrations WHERE previous_credential_hash = NEW.credential_hash))
  OR (NEW.previous_credential_hash IS NOT NULL AND EXISTS(
          SELECT 1 FROM integrations WHERE credential_hash = NEW.previous_credential_hash))
BEGIN
    SELECT RAISE(ABORT, 'integration credential hash is reused across current and previous columns');
END;
CREATE TRIGGER trg_integrations_credential_update
BEFORE UPDATE OF credential_hash, previous_credential_hash ON integrations
FOR EACH ROW
WHEN (NEW.credential_hash IS NOT NULL AND EXISTS(
          SELECT 1 FROM integrations
          WHERE integration_id <> OLD.integration_id
            AND previous_credential_hash = NEW.credential_hash))
  OR (NEW.previous_credential_hash IS NOT NULL AND EXISTS(
          SELECT 1 FROM integrations
          WHERE integration_id <> OLD.integration_id
            AND credential_hash = NEW.previous_credential_hash))
BEGIN
    SELECT RAISE(ABORT, 'integration credential hash is reused across current and previous columns');
END;

CREATE TABLE repositories(
    repository_id TEXT PRIMARY KEY NOT NULL CHECK(length(repository_id) > 0),
    kind TEXT NOT NULL CHECK(kind IN ('user', 'org')),
    owner_id TEXT NOT NULL CHECK(length(owner_id) > 0),
    root_ref TEXT NOT NULL UNIQUE CHECK(
        length(root_ref) > 0
        AND root_ref NOT LIKE '/%'
        AND root_ref NOT GLOB '[A-Za-z]:*'
        AND instr(root_ref, '\') = 0
        AND root_ref NOT LIKE '%//%'
        AND root_ref NOT LIKE './%'
        AND root_ref NOT LIKE '%/./%'
        AND root_ref <> '.'
        AND root_ref NOT LIKE '%/.'
        AND root_ref <> '..'
        AND root_ref NOT LIKE '../%'
        AND root_ref NOT LIKE '%/../%'
        AND root_ref NOT LIKE '%/..'
        AND root_ref NOT LIKE '%/'
        AND instr(CAST(root_ref AS BLOB), X'00') = 0
        AND root_ref NOT GLOB ('*[' || char(1) || '-' || char(31) || char(127) || ']*')),
    database_ref TEXT NOT NULL UNIQUE CHECK(
        length(database_ref) > 0
        AND database_ref NOT LIKE '/%'
        AND database_ref NOT GLOB '[A-Za-z]:*'
        AND instr(database_ref, '\') = 0
        AND database_ref NOT LIKE '%//%'
        AND database_ref NOT LIKE './%'
        AND database_ref NOT LIKE '%/./%'
        AND database_ref <> '.'
        AND database_ref NOT LIKE '%/.'
        AND database_ref <> '..'
        AND database_ref NOT LIKE '../%'
        AND database_ref NOT LIKE '%/../%'
        AND database_ref NOT LIKE '%/..'
        AND database_ref NOT LIKE '%/'
        AND instr(CAST(database_ref AS BLOB), X'00') = 0
        AND database_ref NOT GLOB ('*[' || char(1) || '-' || char(31) || char(127) || ']*')),
    provisioning_state TEXT NOT NULL CHECK(provisioning_state IN ('provisioning', 'active', 'failed')),
    created_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', created_at) IS created_at),
    activated_at TEXT CHECK(activated_at IS NULL OR strftime('%Y-%m-%dT%H:%M:%SZ', activated_at) IS activated_at),
    UNIQUE(kind, owner_id),
    CHECK(root_ref <> database_ref),
    CHECK((provisioning_state = 'active') = (activated_at IS NOT NULL)),
    CHECK(activated_at IS NULL OR activated_at >= created_at)
) STRICT;

CREATE TABLE accounts_audit_events(
    audit_id TEXT PRIMARY KEY NOT NULL CHECK(length(audit_id) > 0),
    occurred_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', occurred_at) IS occurred_at),
    event_type TEXT NOT NULL CHECK(length(event_type) > 0),
    request_id TEXT NOT NULL CHECK(length(request_id) > 0),
    actor_user_id TEXT,
    actor_principal_id TEXT,
    org_id TEXT,
    team_id TEXT,
    target_kind TEXT NOT NULL CHECK(length(target_kind) > 0),
    target_id TEXT NOT NULL CHECK(length(target_id) > 0),
    result TEXT NOT NULL CHECK(length(result) > 0),
    details TEXT NOT NULL CHECK(json_valid(details) AND json_type(details) = 'object')
) STRICT;
CREATE INDEX ix_accounts_audit_occurred ON accounts_audit_events(occurred_at);
CREATE INDEX ix_accounts_audit_request ON accounts_audit_events(request_id);
CREATE INDEX ix_accounts_audit_actor ON accounts_audit_events(actor_user_id);
CREATE INDEX ix_accounts_audit_target ON accounts_audit_events(target_kind, target_id);

CREATE TABLE auth_rate_limits(
    bucket TEXT NOT NULL CHECK(bucket IN (
        'login_email', 'login_ip', 'reset_email', 'reset_ip', 'register_ip')),
    subject_hash TEXT NOT NULL CHECK(length(subject_hash) = 64 AND subject_hash NOT GLOB '*[^0-9a-f]*'),
    window_started_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', window_started_at) IS window_started_at),
    attempt_count INTEGER NOT NULL DEFAULT 0 CHECK(attempt_count >= 0),
    blocked_until TEXT CHECK(blocked_until IS NULL OR strftime('%Y-%m-%dT%H:%M:%SZ', blocked_until) IS blocked_until),
    updated_at TEXT NOT NULL CHECK(strftime('%Y-%m-%dT%H:%M:%SZ', updated_at) IS updated_at),
    PRIMARY KEY(bucket, subject_hash),
    CHECK(updated_at >= window_started_at),
    CHECK(blocked_until IS NULL OR blocked_until >= window_started_at)
) STRICT;
CREATE INDEX ix_auth_rate_limits_blocked ON auth_rate_limits(blocked_until);
CREATE INDEX ix_auth_rate_limits_updated ON auth_rate_limits(updated_at);
"#;
