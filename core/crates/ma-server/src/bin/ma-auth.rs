//! Standalone Memory Atlas authentication runtime.
//!
//! Independent of PostgreSQL and AI services. Two subcommands:
//!
//! - `init`: protected local first-account initialization. Refuses a
//!   nonempty deployment root and reads the password from stdin.
//! - `serve`: HTTP authentication surface with graceful shutdown.
//!
//! The legacy shared `API_TOKEN` is never read.

use std::error::Error;
use std::io::BufRead;
use std::net::{IpAddr, SocketAddr};

use ma_identity::{
    DeploymentRoot, PasswordAuthority, DEPLOYMENT_AUDIENCE_ENV, DEPLOYMENT_ROOT_ENV,
};
use ma_server::auth::{
    initialize_local_deployment, router, AuthConfig, AuthState, CookieMode, DEFAULT_MAX_BODY_BYTES,
};
use tokio::net::TcpListener;

struct Arguments {
    command: Command,
}

enum Command {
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
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let arguments = parse_arguments(std::env::args().skip(1))?;
    match arguments.command {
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
            let authority = std::sync::Arc::new(PasswordAuthority::open(&deployment)?);
            let config = AuthConfig::new(
                cookie_mode,
                origins,
                trusted_proxies,
                DEFAULT_MAX_BODY_BYTES,
                audience,
            )?;
            let app = router(AuthState::new(authority, config));
            let listener = TcpListener::bind(bind).await?;
            println!("authentication runtime listening on {bind}");
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(shutdown_signal())
            .await?;
            println!("authentication runtime stopped");
        }
    }
    Ok(())
}

fn parse_arguments(mut arguments: impl Iterator<Item = String>) -> Result<Arguments, String> {
    let subcommand = arguments
        .next()
        .ok_or("missing subcommand: init or serve")?;
    let mut values: Vec<String> = arguments.collect();
    let secure_occurrences = values.iter().filter(|value| *value == "--secure").count();
    if secure_occurrences > 1 {
        return Err("duplicate --secure option".to_owned());
    }
    let secure_flag = secure_occurrences == 1;
    values.retain(|value| value != "--secure");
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
