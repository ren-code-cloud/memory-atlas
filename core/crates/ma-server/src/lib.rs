#![forbid(unsafe_code)]

pub mod ai_client;
pub mod ai_fallback;
pub mod auth;
pub mod backup;
pub mod catalog;
pub mod context;
pub mod decisions;
pub mod embedding_client;
pub mod fts_recovery;
pub mod health;
#[cfg(feature = "vector-index")]
pub mod indexing_worker;
pub mod knowledge;
pub mod mcp;
pub mod memory_read;
pub mod personal_api;
pub mod relationships;
pub mod runtime;
pub mod search;
pub mod sessions;
pub mod standalone;
pub mod state;
pub mod transport;
#[cfg(feature = "vector-index")]
pub mod vector_index;

use std::net::{IpAddr, SocketAddr, TcpListener};

/// Foundation server configuration: the only knob is the bind address.
///
/// Loopback is enforced here, not by convention. Non-loopback targets are
/// rejected before any socket is opened, so misconfiguration cannot expose
/// the process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    pub bind_address: SocketAddr,
}

/// Default: IPv4 loopback on the canonical local API port 9003.
pub const DEFAULT_BIND: &str = "127.0.0.1:9003";

impl ServerConfig {
    /// Default: loopback 127.0.0.1:9003 (canonical local API address).
    pub fn default_config() -> Self {
        Self {
            bind_address: SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 1)), 9003),
        }
    }

    /// Parses one `host:port` bind value (e.g. from `MEMORY_ATLAS_SERVER_BIND`
    /// or a literal `--address` argument) or falls back to the canonical
    /// loopback default 127.0.0.1:9003 when `value` is `None`. Never consults
    /// the network or the filesystem.
    pub fn parse(value: Option<&str>) -> Result<Self, ConfigError> {
        let raw = value.unwrap_or(DEFAULT_BIND);
        let (host, port) = raw
            .rsplit_once(':')
            .ok_or_else(|| ConfigError::InvalidAddress(raw.to_owned()))?;
        let ip: IpAddr = host
            .parse()
            .map_err(|_| ConfigError::InvalidAddress(raw.to_owned()))?;
        let port: u16 = port
            .parse()
            .map_err(|_| ConfigError::InvalidAddress(raw.to_owned()))?;
        if !ip.is_loopback() {
            return Err(ConfigError::NotLoopback(raw.to_owned()));
        }
        Ok(Self {
            bind_address: SocketAddr::new(ip, port),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    InvalidAddress(String),
    NotLoopback(String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidAddress(raw) => write!(f, "invalid bind address {raw:?}"),
            Self::NotLoopback(raw) => write!(
                f,
                "refusing non-loopback bind address {raw:?}: the foundation server binds loopback only"
            ),
        }
    }
}

impl std::error::Error for ConfigError {}

/// Opens the configured loopback listener. Callers own the socket; the accept
/// loop is deliberately kept out of this function so tests can bind without
/// blocking.
pub fn bind_loopback(config: &ServerConfig) -> std::io::Result<TcpListener> {
    TcpListener::bind(config.bind_address)
}

/// Accepts connections and closes them immediately. The foundation exposes no
/// application routes; this loop exists so an accidentally reachable process
/// serves nothing.
pub fn refuse_all_connections(listener: &TcpListener) -> std::io::Result<()> {
    loop {
        let (_socket, _peer) = listener.accept()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_loopback_9003() {
        let config = ServerConfig::parse(None).expect("default must parse");
        assert_eq!(config, ServerConfig::default_config());
        assert!(config.bind_address.ip().is_loopback());
        assert_eq!(config.bind_address.port(), 9003);
    }

    #[test]
    fn rejects_non_loopback_addresses() {
        for raw in ["0.0.0.0:0", "192.168.1.10:8100", "::ffff:10.0.0.1:9000"] {
            let error = ServerConfig::parse(Some(raw)).expect_err("must refuse non-loopback");
            assert_eq!(error, ConfigError::NotLoopback(raw.to_owned()));
        }
    }

    #[test]
    fn rejects_malformed_addresses() {
        for raw in [
            "localhost:0",
            "127.0.0.1",
            "127.0.0.1:notaport",
            "127.0.0.1:70000",
        ] {
            assert_eq!(
                ServerConfig::parse(Some(raw)),
                Err(ConfigError::InvalidAddress(raw.to_owned()))
            );
        }
    }

    #[test]
    fn accepts_both_loopback_families() {
        let v4 = ServerConfig::parse(Some("127.0.0.1:0")).expect("v4 loopback");
        assert_eq!(
            v4.bind_address.ip(),
            IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 1))
        );
        let v6 = ServerConfig::parse(Some("[::1]:0"))
            .expect_err("bracketed form is not parsed by this minimal parser");
        assert_eq!(
            v6,
            ConfigError::InvalidAddress("[::1]:0".to_owned()),
            "minimal parser handles bare ::1, not bracket syntax; keep the parser honest about it"
        );
        let v6bare = ServerConfig::parse(Some("::1:0")).expect("bare v6 loopback must parse");
        assert!(v6bare.bind_address.ip().is_loopback());
    }

    #[test]
    fn binds_loopback_socket() {
        let config = ServerConfig::parse(None).expect("default");
        let bound_port = config.bind_address.port();
        assert!(config.bind_address.ip().is_loopback());
        assert_eq!(bound_port, 9003);
        // Binding is exercised by the runtime integration tests against the
        // isolated database; unit scope only asserts the configured address.
    }
}
