//! Standalone Memory Atlas runtime.
//!
//! Independent of PostgreSQL and AI services. Subcommands:
//!
//! - `init`: protected local first-account initialization. Refuses a
//!   nonempty deployment root and reads the password from stdin.
//! - `recover`: offline single-user recovery after a verified backup.
//! - `serve`: the standalone HTTP runtime with the authentication surface,
//!   public health/readiness, the personal repository service and graceful
//!   shutdown.
//! - `backup`, `verify-backup`, `restore`: deployment backup tooling
//!   (MA-MVP-D). See `ma_server::backup`.
//! - `integration`: agent token issue/revoke/rotate.
//!
//! The legacy shared `API_TOKEN` is never read.

use std::error::Error;
use std::io::BufRead;
use std::net::{IpAddr, SocketAddr};

use ma_accounts::{AccountsError, AccountsStore, EmailIdentifier};
use ma_identity::{
    DeploymentRoot, PasswordAuthority, DEPLOYMENT_AUDIENCE_ENV, DEPLOYMENT_ROOT_ENV,
};
use ma_server::auth::{
    initialize_local_deployment, AuthConfig, CookieMode, DEFAULT_MAX_BODY_BYTES,
};
use ma_server::standalone::{serve, StandaloneState};
use tokio::net::TcpListener;

struct Arguments {
    command: Command,
}

enum Command {
    Recover {
        data_root: String,
        email: String,
        out: String,
    },
    Init {
        data_root: String,
        full_name: String,
        email: String,
        display_name: Option<String>,
    },
    Serve {
        data_root: String,
        bind: SocketAddr,
        origins: Vec<String>,
        trusted_proxies: Vec<IpAddr>,
        cookie_mode: CookieMode,
        audience: String,
    },
    IntegrationIssue {
        data_root: String,
        email: String,
        platform: String,
        scopes: Vec<String>,
    },
    IntegrationRevoke {
        data_root: String,
        integration_id: String,
    },
    IntegrationRotate {
        data_root: String,
        integration_id: String,
    },
    Backup {
        data_root: String,
        out: String,
        label: Option<String>,
    },
    VerifyBackup {
        backup: String,
    },
    Restore {
        backup: String,
        data_root: String,
    },
}

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        // Display, not Debug: sanitized category text without internals.
        eprintln!("ma-auth: {error}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn Error>> {
    let arguments = parse_arguments(std::env::args().skip(1))?;
    match arguments.command {
        Command::Recover {
            data_root,
            email,
            out,
        } => {
            let email = EmailIdentifier::parse(&email)?;
            let password = read_password()?;
            let root = std::path::Path::new(&data_root);
            let backup = std::path::Path::new(&out);
            // Hold the accounts writer lock across both the snapshot and change.
            let store = AccountsStore::open(root)?;
            let receipt = ma_server::backup::create_backup(root, backup, None)?;
            let verified = ma_server::backup::verify_backup(backup)?;
            if !verified.passed || verified.manifest_sha256 != receipt.manifest_sha256 {
                return Err("backup verification failed".into());
            }
            println!("Verified backup: {out}");
            store.recover_personal_account(&email, &password)?;
            println!("Account recovered. Sign in again.");
        }
        Command::Init {
            data_root,
            full_name,
            email,
            display_name,
        } => {
            // The composition root owns the environment for this process.
            std::env::set_var(DEPLOYMENT_ROOT_ENV, &data_root);
            let deployment = DeploymentRoot::from_environment()?;
            let password = read_password()?;
            let user_id = initialize_local_deployment(
                &deployment,
                &full_name,
                &email,
                &password,
                display_name,
            )?;
            println!("initialized user {user_id}");
        }
        Command::Serve {
            data_root,
            bind,
            origins,
            trusted_proxies,
            cookie_mode,
            audience,
        } => {
            std::env::set_var(DEPLOYMENT_ROOT_ENV, &data_root);
            std::env::set_var(DEPLOYMENT_AUDIENCE_ENV, &audience);
            let deployment = DeploymentRoot::from_environment()?;
            // Opens the existing accounts store only. Never creates one.
            let authority = std::sync::Arc::new(PasswordAuthority::open(&deployment)?);
            let config = AuthConfig::new(
                cookie_mode,
                origins,
                trusted_proxies,
                DEFAULT_MAX_BODY_BYTES,
                audience,
            )?;
            let state = std::sync::Arc::new(StandaloneState::new(deployment, authority, config)?);
            let listener = TcpListener::bind(bind).await.map_err(|error| {
                std::io::Error::new(error.kind(), format!("cannot bind {bind}: {error}"))
            })?;
            println!("standalone runtime listening on {bind}");
            serve(state, listener, shutdown_signal()).await?;
            println!("standalone runtime stopped");
        }
        Command::IntegrationIssue {
            data_root,
            email,
            platform,
            scopes,
        } => {
            std::env::set_var(DEPLOYMENT_ROOT_ENV, &data_root);
            let deployment = DeploymentRoot::from_environment()?;
            let mut store = AccountsStore::open(deployment.path())?;
            let identifier = EmailIdentifier::parse(&email).map_err(|_| "invalid owner email")?;
            let owner = store
                .find_user_by_normalized_email(&identifier)?
                .ok_or("owner account not found")?;
            // Sanitized surface: controlled invalid-input categories are
            // shown as-is; every other store error collapses to one
            // generic message (no SQL or account internals leak).
            let (integration_id, token) = store
                .issue_integration(&owner.user_id, &platform, &scopes)
                .map_err(|error| match error {
                    AccountsError::InvalidInput(message) => message,
                    _ => "integration issue failed".to_owned(),
                })?;
            eprintln!("warning: integration {integration_id} issued; store this token now, it will not be shown again");
            println!("{token}");
        }
        Command::IntegrationRevoke {
            data_root,
            integration_id,
        } => {
            std::env::set_var(DEPLOYMENT_ROOT_ENV, &data_root);
            let deployment = DeploymentRoot::from_environment()?;
            let mut store = AccountsStore::open(deployment.path())?;
            store.revoke_integration(&integration_id)?;
            println!("revoked {integration_id}");
        }
        Command::IntegrationRotate {
            data_root,
            integration_id,
        } => {
            std::env::set_var(DEPLOYMENT_ROOT_ENV, &data_root);
            let deployment = DeploymentRoot::from_environment()?;
            let mut store = AccountsStore::open(deployment.path())?;
            let token = store.rotate_integration(&integration_id)?;
            eprintln!("warning: integration {integration_id} rotated; store this token now, it will not be shown again");
            println!("{token}");
        }
        Command::Backup {
            data_root,
            out,
            label,
        } => {
            let receipt = ma_server::backup::create_backup(
                std::path::Path::new(&data_root),
                std::path::Path::new(&out),
                label.as_deref(),
            )?;
            println!("backup complete: {out}");
            println!("label: {}", label.as_deref().unwrap_or("-"));
            println!(
                "files: {} bytes: {} manifest_sha256: {}",
                receipt.file_count, receipt.total_bytes, receipt.manifest_sha256
            );
            println!("excluded: {}", receipt.excluded.join(","));
        }
        Command::VerifyBackup { backup } => {
            let report = ma_server::backup::verify_backup(std::path::Path::new(&backup))?;
            if report.passed {
                println!(
                    "PASS files={} bytes={} manifest_sha256={}",
                    report.file_count, report.total_bytes, report.manifest_sha256
                );
            } else {
                println!(
                    "FAIL files={} bytes={} mismatches={}",
                    report.file_count,
                    report.total_bytes,
                    report.mismatches.len()
                );
                for mismatch in &report.mismatches {
                    println!("mismatch: {mismatch}");
                }
                return Err("backup verification failed".into());
            }
        }
        Command::Restore { backup, data_root } => {
            let report = ma_server::backup::restore_backup(
                std::path::Path::new(&backup),
                std::path::Path::new(&data_root),
            )?;
            println!(
                "restored files={} bytes={} from {backup}",
                report.file_count, report.total_bytes
            );
            println!("label: {}", report.label.as_deref().unwrap_or("-"));
            println!("created_at: {}", report.created_at);
            println!("to: {data_root}");
        }
    }
    Ok(())
}

fn parse_arguments(mut arguments: impl Iterator<Item = String>) -> Result<Arguments, String> {
    let subcommand = arguments.next().ok_or(
        "missing subcommand: init, recover, serve, backup, verify-backup, restore or integration",
    )?;
    let mut values: Vec<String> = arguments.collect();
    let secure_occurrences = values.iter().filter(|value| *value == "--secure").count();
    if secure_occurrences > 1 {
        return Err("duplicate --secure option".to_owned());
    }
    let secure_flag = secure_occurrences == 1;
    values.retain(|value| value != "--secure");
    let integration_action = if subcommand == "integration" {
        if values.is_empty() {
            return Err("missing integration subcommand: issue, revoke or rotate".to_owned());
        }
        Some(values.remove(0))
    } else {
        None
    };
    let mut take = |flag: &str| -> Option<String> {
        let index = values.iter().position(|value| value == flag)?;
        if index + 1 >= values.len() {
            return None;
        }
        if values[index + 1].starts_with("--") {
            return None;
        }
        let value = values.remove(index + 1);
        values.remove(index);
        Some(value)
    };

    let command = match subcommand.as_str() {
        "recover" => {
            if secure_flag {
                return Err("--secure is only valid for serve".to_owned());
            }
            Command::Recover {
                data_root: take("--data-root").ok_or("--data-root is required")?,
                email: take("--email").ok_or("--email is required")?,
                out: take("--out").ok_or("--out is required for the backup")?,
            }
        }
        "init" => {
            if secure_flag {
                return Err("--secure is only valid for serve".to_owned());
            }
            let data_root = take("--data-root").ok_or("--data-root is required")?;
            let full_name = take("--full-name").ok_or("--full-name is required")?;
            let email = take("--email").ok_or("--email is required")?;
            let display_name = take("--display-name");
            Command::Init {
                data_root,
                full_name,
                email,
                display_name,
            }
        }
        "serve" => {
            let data_root = take("--data-root").ok_or("--data-root is required")?;
            let bind: SocketAddr = take("--bind")
                .unwrap_or_else(|| "127.0.0.1:9013".to_owned())
                .parse()
                .map_err(|_| "--bind must be host:port")?;
            let mut origins = Vec::new();
            while let Some(origin) = take("--origin") {
                origins.push(origin);
            }
            if origins.is_empty() {
                return Err("--origin is required".to_owned());
            }
            let mut trusted_proxies = Vec::new();
            while let Some(proxy) = take("--trusted-proxy") {
                trusted_proxies.push(
                    proxy
                        .parse::<IpAddr>()
                        .map_err(|_| "--trusted-proxy must be an IP")?,
                );
            }
            let cookie_mode = if secure_flag {
                CookieMode::Secure
            } else {
                CookieMode::LoopbackHttp
            };
            if cookie_mode == CookieMode::LoopbackHttp && !bind.ip().is_loopback() {
                return Err("loopback HTTP cookie mode requires a loopback bind address".to_owned());
            }
            let audience = take("--audience").unwrap_or_else(|| "memory-atlas".to_owned());
            Command::Serve {
                data_root,
                bind,
                origins,
                trusted_proxies,
                cookie_mode,
                audience,
            }
        }
        "backup" => {
            if secure_flag {
                return Err("--secure is only valid for serve".to_owned());
            }
            let data_root = take("--data-root").ok_or("--data-root is required")?;
            let out = take("--out").ok_or("--out is required")?;
            let label = take("--label");
            Command::Backup {
                data_root,
                out,
                label,
            }
        }
        "verify-backup" => {
            if secure_flag {
                return Err("--secure is only valid for serve".to_owned());
            }
            let backup = take("--backup").ok_or("--backup is required")?;
            Command::VerifyBackup { backup }
        }
        "restore" => {
            if secure_flag {
                return Err("--secure is only valid for serve".to_owned());
            }
            let backup = take("--backup").ok_or("--backup is required")?;
            let data_root = take("--data-root").ok_or("--data-root is required")?;
            Command::Restore { backup, data_root }
        }
        "integration" => {
            if secure_flag {
                return Err("--secure is only valid for serve".to_owned());
            }
            let data_root = take("--data-root")
                .or_else(|| std::env::var(DEPLOYMENT_ROOT_ENV).ok())
                .filter(|value| !value.is_empty())
                .ok_or("--data-root is required")?;
            match integration_action.as_deref() {
                Some("issue") => {
                    let email = take("--email").ok_or("--email is required")?;
                    let platform = take("--platform").ok_or("--platform is required")?;
                    let scopes_raw = take("--scopes").unwrap_or_else(|| "read".to_owned());
                    let scopes: Vec<String> = scopes_raw
                        .split(',')
                        .map(|scope| scope.trim().to_owned())
                        .filter(|scope| !scope.is_empty())
                        .collect();
                    if scopes.is_empty() {
                        return Err("--scopes must name at least one scope".to_owned());
                    }
                    Command::IntegrationIssue {
                        data_root,
                        email,
                        platform,
                        scopes,
                    }
                }
                Some("revoke") => {
                    let integration_id =
                        take("--integration-id").ok_or("--integration-id is required")?;
                    Command::IntegrationRevoke {
                        data_root,
                        integration_id,
                    }
                }
                Some("rotate") => {
                    let integration_id =
                        take("--integration-id").ok_or("--integration-id is required")?;
                    Command::IntegrationRotate {
                        data_root,
                        integration_id,
                    }
                }
                Some(other) => return Err(format!("unknown integration subcommand {other}")),
                None => return Err("missing integration subcommand".to_owned()),
            }
        }
        other => return Err(format!("unknown subcommand {other}")),
    };
    drop(take);
    if let Some(remaining) = values.first() {
        return Err(format!("unknown or duplicate option {remaining}"));
    }
    Ok(Arguments { command })
}

fn read_password() -> Result<String, String> {
    let stdin = std::io::stdin();
    let mut line = String::new();
    stdin
        .lock()
        .read_line(&mut line)
        .map_err(|_| "could not read password from stdin")?;
    let password = line.trim_end_matches(['\r', '\n']).to_owned();
    if password.is_empty() {
        return Err("password must not be empty".to_owned());
    }
    Ok(password)
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Result<Arguments, String> {
        parse_arguments(values.iter().map(|value| (*value).to_owned()))
    }

    const SERVE: &[&str] = &[
        "serve",
        "--data-root",
        "/tmp/root",
        "--origin",
        "http://127.0.0.1:9013",
    ];

    #[test]
    fn accepts_repeatable_allowlists() {
        let mut values = SERVE.to_vec();
        values.extend([
            "--origin",
            "http://localhost:9013",
            "--trusted-proxy",
            "10.0.0.1",
            "--trusted-proxy",
            "10.0.0.2",
        ]);
        match args(&values).expect("valid arguments").command {
            Command::Serve {
                origins,
                trusted_proxies,
                ..
            } => {
                assert_eq!(origins.len(), 2);
                assert_eq!(trusted_proxies.len(), 2);
            }
            _ => panic!("expected serve"),
        }
    }

    #[test]
    fn rejects_unknown_duplicate_and_missing_options() {
        let mut values = SERVE.to_vec();
        values.push("--unknown");
        assert!(args(&values).is_err(), "unknown option");

        assert!(
            args(&[
                "serve",
                "--data-root",
                "/a",
                "--data-root",
                "/b",
                "--origin",
                "http://127.0.0.1:9013",
            ])
            .is_err(),
            "duplicate singleton"
        );
        assert!(
            args(&["serve", "--data-root", "/tmp/root"]).is_err(),
            "missing origin"
        );
        assert!(
            args(&[
                "serve",
                "--data-root",
                "/tmp/root",
                "--origin",
                "http://127.0.0.1:9013",
                "--secure",
                "--secure",
            ])
            .is_err(),
            "duplicate flag"
        );
        assert!(args(&["init"]).is_err(), "missing required init options");
        assert!(args(&["unknown-command"]).is_err(), "unknown subcommand");
    }

    #[test]
    fn rejects_malformed_values() {
        assert!(args(&[
            "serve",
            "--data-root",
            "/tmp/root",
            "--origin",
            "http://127.0.0.1:9013",
            "--bind",
            "not-an-address",
        ])
        .is_err());
        assert!(args(&[
            "serve",
            "--data-root",
            "/tmp/root",
            "--origin",
            "http://127.0.0.1:9013",
            "--trusted-proxy",
            "not-an-ip",
        ])
        .is_err());
    }

    #[test]
    fn init_rejects_serve_only_options() {
        assert!(args(&[
            "init",
            "--data-root",
            "/tmp/root",
            "--full-name",
            "Ada",
            "--email",
            "ada@example.test",
            "--secure",
        ])
        .is_err());
    }

    #[test]
    fn integration_subcommands_parse() {
        match args(&[
            "integration",
            "issue",
            "--data-root",
            "/tmp/root",
            "--email",
            "ada@example.test",
            "--platform",
            "opencode",
            "--scopes",
            "read,propose",
        ])
        .expect("issue args")
        .command
        {
            Command::IntegrationIssue {
                email,
                platform,
                scopes,
                ..
            } => {
                assert_eq!(email, "ada@example.test");
                assert_eq!(platform, "opencode");
                assert_eq!(scopes, vec!["read".to_owned(), "propose".to_owned()]);
            }
            _ => panic!("expected integration issue"),
        }
        assert!(args(&["integration", "issue", "--data-root", "/tmp/root"]).is_err());
        assert!(args(&["integration", "revoke", "--data-root", "/tmp/root"]).is_err());
        assert!(args(&["integration", "bogus", "--data-root", "/tmp/root"]).is_err());
        assert!(args(&["integration"]).is_err());
        match args(&[
            "integration",
            "rotate",
            "--data-root",
            "/tmp/root",
            "--integration-id",
            "int-1",
        ])
        .expect("rotate args")
        .command
        {
            Command::IntegrationRotate { integration_id, .. } => {
                assert_eq!(integration_id, "int-1");
            }
            _ => panic!("expected integration rotate"),
        }
    }

    #[test]
    fn backup_subcommands_parse() {
        match args(&[
            "backup",
            "--data-root",
            "/tmp/root",
            "--out",
            "/tmp/backup",
            "--label",
            "MA-MVP-D",
        ])
        .expect("backup args")
        .command
        {
            Command::Backup {
                data_root,
                out,
                label,
            } => {
                assert_eq!(data_root, "/tmp/root");
                assert_eq!(out, "/tmp/backup");
                assert_eq!(label.as_deref(), Some("MA-MVP-D"));
            }
            _ => panic!("expected backup"),
        }
        match args(&["backup", "--data-root", "/tmp/root", "--out", "/tmp/backup"])
            .expect("backup without label")
            .command
        {
            Command::Backup { label, .. } => assert_eq!(label, None),
            _ => panic!("expected backup"),
        }
        assert!(
            args(&["backup", "--data-root", "/tmp/root"]).is_err(),
            "backup needs --out"
        );
        assert!(
            args(&["backup", "--out", "/tmp/backup"]).is_err(),
            "backup needs --data-root"
        );
        assert!(
            args(&["verify-backup"]).is_err(),
            "verify-backup needs --backup"
        );
        match args(&["verify-backup", "--backup", "/tmp/backup"])
            .expect("verify args")
            .command
        {
            Command::VerifyBackup { backup } => assert_eq!(backup, "/tmp/backup"),
            _ => panic!("expected verify-backup"),
        }
        assert!(
            args(&["restore", "--backup", "/tmp/backup"]).is_err(),
            "restore needs --data-root"
        );
        match args(&[
            "restore",
            "--backup",
            "/tmp/backup",
            "--data-root",
            "/tmp/restored",
        ])
        .expect("restore args")
        .command
        {
            Command::Restore { backup, data_root } => {
                assert_eq!(backup, "/tmp/backup");
                assert_eq!(data_root, "/tmp/restored");
            }
            _ => panic!("expected restore"),
        }
        assert!(args(&[
            "backup",
            "--data-root",
            "/tmp/root",
            "--out",
            "/tmp/backup",
            "--secure",
        ])
        .is_err());
    }

    #[test]
    fn option_like_value_is_treated_as_missing() {
        assert!(args(&[
            "init",
            "--data-root",
            "/tmp/root",
            "--full-name",
            "Ada",
            "--email",
            "ada@example.test",
            "--display-name",
            "--invalid",
        ])
        .is_err());
    }

    #[test]
    fn rejects_non_loopback_bind_in_loopback_cookie_mode() {
        assert!(
            args(&[
                "serve",
                "--data-root",
                "/tmp/root",
                "--origin",
                "http://127.0.0.1:9013",
                "--bind",
                "0.0.0.0:9013",
            ])
            .is_err(),
            "loopback HTTP mode must reject a non-loopback bind"
        );
        assert!(args(&[
            "serve",
            "--data-root",
            "/tmp/root",
            "--origin",
            "http://127.0.0.1:9013",
            "--bind",
            "127.0.0.1:9013",
        ])
        .is_ok());
        assert!(
            args(&[
                "serve",
                "--data-root",
                "/tmp/root",
                "--origin",
                "https://memory-atlas.example",
                "--bind",
                "0.0.0.0:9013",
                "--secure",
            ])
            .is_ok(),
            "secure mode may bind a public address"
        );
    }
}
