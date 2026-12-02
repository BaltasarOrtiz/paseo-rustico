//! Local daemon endpoint discovery and URL validation (zero TLS).

use paseo_proto::{DEFAULT_LISTEN, WS_PATH};
use paseo_store::{DaemonConfig, PaseoHome, PidRecord};

/// Where the resolved daemon endpoint came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointSource {
    /// Explicit CLI flag (`--daemon`).
    Explicit,
    /// `PASEO_DAEMON_URL` environment variable.
    EnvUrl,
    /// Live `<PASEO_HOME>/paseo.pid` record.
    PidRecord,
    /// `PASEO_LISTEN` environment variable.
    EnvListen,
    /// `<PASEO_HOME>/config.json` `listen` setting.
    ConfigFile,
    /// Fallback `ws://127.0.0.1:6767/ws`.
    Default,
}

/// A validated local daemon WebSocket endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonEndpoint {
    /// Normalized `ws://<host:port>/ws` URL.
    pub ws_url: String,
    /// Optional daemon password (trimmed; empty becomes `None`).
    pub password: Option<String>,
    /// Which source supplied the endpoint.
    pub source: EndpointSource,
}

/// Injectable inputs for deterministic endpoint discovery.
#[derive(Debug, Clone, Default)]
pub struct EndpointConfig {
    /// Explicit `--daemon` override.
    pub explicit_url: Option<String>,
    /// `PASEO_DAEMON_URL` value.
    pub env_url: Option<String>,
    /// `PASEO_LISTEN` value.
    pub env_listen: Option<String>,
    /// `PASEO_PASSWORD` value.
    pub env_password: Option<String>,
    /// Paseo state directory (`PASEO_HOME` or `~/.paseo`).
    pub home: Option<PaseoHome>,
}

impl EndpointConfig {
    /// Builds an [`EndpointConfig`] from the current process environment and an optional explicit
    /// `--daemon` URL.
    pub fn from_env(explicit_url: Option<String>) -> Self {
        Self {
            explicit_url,
            env_url: std::env::var("PASEO_DAEMON_URL").ok(),
            env_listen: std::env::var("PASEO_LISTEN").ok(),
            env_password: std::env::var("PASEO_PASSWORD").ok(),
            home: PaseoHome::resolve().ok(),
        }
    }
}

/// Failures while resolving or validating a local daemon endpoint.
#[derive(Debug, thiserror::Error)]
pub enum DiscoveryError {
    /// Secure/TLS schemes (`wss://`, `https://`) are explicitly disallowed by policy.
    #[error("TLS endpoints are not supported ({url}); use a local ws:// endpoint")]
    TlsNotSupported {
        /// The rejected URL.
        url: String,
    },
    /// The URL is malformed or uses an unsupported scheme/path.
    #[error("invalid daemon endpoint URL ({url}): {reason}")]
    InvalidUrl {
        /// The rejected URL.
        url: String,
        /// Why validation failed.
        reason: String,
    },
    /// Reading `<PASEO_HOME>/paseo.pid` failed.
    #[error("failed to read daemon pid record: {0}")]
    Pid(#[from] paseo_store::pid::PidError),
    /// Reading `<PASEO_HOME>/config.json` failed.
    #[error("failed to load daemon config: {0}")]
    Config(#[from] paseo_store::ConfigError),
}

/// Validates and normalizes a raw endpoint string into `ws://<host:port>/ws`.
pub fn normalize_ws_url(raw: &str) -> Result<String, DiscoveryError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(invalid(raw, "endpoint URL is empty"));
    }

    if let Some((scheme, rest)) = trimmed.split_once("://") {
        let lower = scheme.to_ascii_lowercase();
        if matches!(lower.as_str(), "wss" | "https") {
            return Err(DiscoveryError::TlsNotSupported {
                url: trimmed.to_string(),
            });
        }
        if lower != "ws" {
            return Err(invalid(
                trimmed,
                &format!("unsupported scheme `{scheme}://`; only ws:// is supported"),
            ));
        }

        let (authority, path) = match rest.split_once('/') {
            Some((authority, tail)) => (authority, format!("/{tail}")),
            None => (rest, String::new()),
        };
        validate_authority(trimmed, authority, false)?;
        if path.is_empty() || path == "/" || path == WS_PATH {
            return Ok(format!("ws://{authority}{WS_PATH}"));
        }
        return Err(invalid(
            trimmed,
            &format!("unsupported WebSocket path `{path}`; expected `{WS_PATH}`"),
        ));
    }

    if trimmed.starts_with("\\\\.\\") {
        return Err(invalid(
            trimmed,
            "named pipe listen targets are not supported",
        ));
    }
    validate_authority(trimmed, trimmed, true)?;
    Ok(format!("ws://{trimmed}{WS_PATH}"))
}

/// Resolves the daemon WebSocket endpoint following the strict local precedence order.
pub fn resolve_endpoint(config: &EndpointConfig) -> Result<DaemonEndpoint, DiscoveryError> {
    let password = non_empty(config.env_password.as_deref()).map(ToOwned::to_owned);

    if let Some(raw) = non_empty(config.explicit_url.as_deref()) {
        return Ok(DaemonEndpoint {
            ws_url: normalize_ws_url(raw)?,
            password,
            source: EndpointSource::Explicit,
        });
    }

    if let Some(raw) = non_empty(config.env_url.as_deref()) {
        return Ok(DaemonEndpoint {
            ws_url: normalize_ws_url(raw)?,
            password,
            source: EndpointSource::EnvUrl,
        });
    }

    if let Some(home) = &config.home
        && let Some(record) = PidRecord::read(&home.pid_path())?
        && let Some(listen) = non_empty(Some(record.listen.as_str()))
    {
        return Ok(DaemonEndpoint {
            ws_url: normalize_ws_url(listen)?,
            password,
            source: EndpointSource::PidRecord,
        });
    }

    if let Some(listen) = non_empty(config.env_listen.as_deref()) {
        return Ok(DaemonEndpoint {
            ws_url: normalize_ws_url(listen)?,
            password,
            source: EndpointSource::EnvListen,
        });
    }

    if let Some(home) = &config.home {
        let daemon_config = DaemonConfig::load(&home.config_path())?;
        if let Some(listen) = non_empty(daemon_config.listen.as_deref()) {
            return Ok(DaemonEndpoint {
                ws_url: normalize_ws_url(listen)?,
                password,
                source: EndpointSource::ConfigFile,
            });
        }
    }

    Ok(DaemonEndpoint {
        ws_url: normalize_ws_url(DEFAULT_LISTEN)?,
        password,
        source: EndpointSource::Default,
    })
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|trimmed| !trimmed.is_empty())
}

fn invalid(url: &str, reason: &str) -> DiscoveryError {
    DiscoveryError::InvalidUrl {
        url: url.to_string(),
        reason: reason.to_string(),
    }
}

fn validate_authority(
    full_url: &str,
    authority: &str,
    require_port: bool,
) -> Result<(), DiscoveryError> {
    if authority.is_empty() {
        return Err(invalid(full_url, "missing host"));
    }
    if authority
        .chars()
        .any(|ch| ch.is_whitespace() || matches!(ch, '/' | '?' | '#' | '@'))
    {
        return Err(invalid(full_url, "authority contains invalid characters"));
    }

    if let Some(rest) = authority.strip_prefix('[') {
        let Some((host, after)) = rest.split_once(']') else {
            return Err(invalid(full_url, "unterminated IPv6 host bracket"));
        };
        if host.is_empty() {
            return Err(invalid(full_url, "empty IPv6 host"));
        }
        return validate_optional_port(full_url, after, require_port);
    }

    match authority.split_once(':') {
        Some((host, port)) => {
            if host.is_empty() {
                return Err(invalid(full_url, "missing host before port"));
            }
            validate_port(full_url, port)
        }
        None if require_port => Err(invalid(full_url, "bare listen target must be host:port")),
        None => Ok(()),
    }
}

fn validate_optional_port(
    full_url: &str,
    after_bracket: &str,
    require_port: bool,
) -> Result<(), DiscoveryError> {
    if after_bracket.is_empty() {
        if require_port {
            return Err(invalid(full_url, "bare listen target must be host:port"));
        }
        return Ok(());
    }
    let Some(port) = after_bracket.strip_prefix(':') else {
        return Err(invalid(full_url, "unexpected characters after IPv6 host"));
    };
    validate_port(full_url, port)
}

fn validate_port(full_url: &str, port: &str) -> Result<(), DiscoveryError> {
    match port.parse::<u16>() {
        Ok(value) if value > 0 => Ok(()),
        _ => Err(invalid(full_url, &format!("invalid TCP port `{port}`"))),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use paseo_store::{DaemonConfig, PidRecord};

    use super::*;

    struct ScratchHome {
        home: PaseoHome,
    }

    impl ScratchHome {
        fn new() -> Self {
            let root: PathBuf =
                std::env::temp_dir().join(format!("paseo-ui-disc-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&root).expect("create scratch home");
            Self {
                home: PaseoHome::at(root),
            }
        }

        fn write_pid(&self, listen: &str) {
            let record = PidRecord {
                pid: std::process::id(),
                listen: listen.to_string(),
                server_id: "srv-test".to_string(),
                hostname: None,
                version: None,
                started_at: None,
                desktop_managed: false,
            };
            record
                .write(&self.home.pid_path())
                .expect("write pid record");
        }

        fn write_config(&self, listen: &str) {
            let config = DaemonConfig {
                listen: Some(listen.to_string()),
                ..DaemonConfig::default()
            };
            config
                .save(&self.home.config_path())
                .expect("write config.json");
        }
    }

    impl Drop for ScratchHome {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.home.root());
        }
    }

    #[test]
    fn explicit_url_beats_everything() {
        let scratch = ScratchHome::new();
        scratch.write_pid("127.0.0.1:7111");
        scratch.write_config("127.0.0.1:7222");

        let config = EndpointConfig {
            explicit_url: Some("127.0.0.1:9001".into()),
            env_url: Some("ws://127.0.0.1:8001/ws".into()),
            env_listen: Some("127.0.0.1:7333".into()),
            env_password: Some("  secret  ".into()),
            home: Some(scratch.home.clone()),
        };

        let endpoint = resolve_endpoint(&config).expect("resolve explicit");
        assert_eq!(endpoint.ws_url, "ws://127.0.0.1:9001/ws");
        assert_eq!(endpoint.password.as_deref(), Some("secret"));
        assert_eq!(endpoint.source, EndpointSource::Explicit);
    }

    #[test]
    fn env_url_beats_pid_and_config() {
        let scratch = ScratchHome::new();
        scratch.write_pid("127.0.0.1:7111");
        scratch.write_config("127.0.0.1:7222");

        let config = EndpointConfig {
            explicit_url: None,
            env_url: Some("ws://127.0.0.1:8002".into()),
            env_listen: Some("127.0.0.1:7333".into()),
            env_password: Some("   ".into()),
            home: Some(scratch.home.clone()),
        };

        let endpoint = resolve_endpoint(&config).expect("resolve env url");
        assert_eq!(endpoint.ws_url, "ws://127.0.0.1:8002/ws");
        assert_eq!(endpoint.password, None);
        assert_eq!(endpoint.source, EndpointSource::EnvUrl);
    }

    #[test]
    fn pid_record_beats_env_listen_and_config() {
        let scratch = ScratchHome::new();
        scratch.write_pid("127.0.0.1:7111");
        scratch.write_config("127.0.0.1:7222");

        let config = EndpointConfig {
            env_listen: Some("127.0.0.1:7333".into()),
            home: Some(scratch.home.clone()),
            ..EndpointConfig::default()
        };

        let endpoint = resolve_endpoint(&config).expect("resolve pid");
        assert_eq!(endpoint.ws_url, "ws://127.0.0.1:7111/ws");
        assert_eq!(endpoint.source, EndpointSource::PidRecord);
    }

    #[test]
    fn env_listen_beats_config_file() {
        let scratch = ScratchHome::new();
        scratch.write_config("127.0.0.1:7222");

        let config = EndpointConfig {
            env_listen: Some("127.0.0.1:7333".into()),
            home: Some(scratch.home.clone()),
            ..EndpointConfig::default()
        };

        let endpoint = resolve_endpoint(&config).expect("resolve env listen");
        assert_eq!(endpoint.ws_url, "ws://127.0.0.1:7333/ws");
        assert_eq!(endpoint.source, EndpointSource::EnvListen);
    }

    #[test]
    fn config_file_beats_default() {
        let scratch = ScratchHome::new();
        scratch.write_config("127.0.0.1:7222");

        let config = EndpointConfig {
            home: Some(scratch.home.clone()),
            ..EndpointConfig::default()
        };

        let endpoint = resolve_endpoint(&config).expect("resolve config");
        assert_eq!(endpoint.ws_url, "ws://127.0.0.1:7222/ws");
        assert_eq!(endpoint.source, EndpointSource::ConfigFile);
    }

    #[test]
    fn falls_back_to_default_loopback_endpoint() {
        let scratch = ScratchHome::new();
        let config = EndpointConfig {
            home: Some(scratch.home.clone()),
            ..EndpointConfig::default()
        };

        let endpoint = resolve_endpoint(&config).expect("resolve default");
        assert_eq!(endpoint.ws_url, "ws://127.0.0.1:6767/ws");
        assert_eq!(endpoint.password, None);
        assert_eq!(endpoint.source, EndpointSource::Default);
    }

    #[test]
    fn normalizes_bare_host_port_and_ws_paths() {
        assert_eq!(
            normalize_ws_url("127.0.0.1:6767").expect("bare ipv4"),
            "ws://127.0.0.1:6767/ws"
        );
        assert_eq!(
            normalize_ws_url("[::1]:6767").expect("bare ipv6"),
            "ws://[::1]:6767/ws"
        );
        assert_eq!(
            normalize_ws_url("ws://localhost:6767").expect("ws no path"),
            "ws://localhost:6767/ws"
        );
        assert_eq!(
            normalize_ws_url("ws://localhost:6767/").expect("ws slash"),
            "ws://localhost:6767/ws"
        );
        assert_eq!(
            normalize_ws_url("ws://localhost:6767/ws").expect("ws full"),
            "ws://localhost:6767/ws"
        );
    }

    #[test]
    fn rejects_tls_and_non_ws_schemes() {
        for tls_url in [
            "wss://127.0.0.1:6767/ws",
            "WSS://example.com/ws",
            "https://127.0.0.1:6767",
            "HTTPS://example.com/ws",
        ] {
            let err = normalize_ws_url(tls_url).expect_err("must reject TLS");
            assert!(
                matches!(err, DiscoveryError::TlsNotSupported { .. }),
                "expected TlsNotSupported for {tls_url}, got {err:?}"
            );
        }

        for bad_url in [
            "http://127.0.0.1:6767/ws",
            "ftp://127.0.0.1:6767",
            "ws://127.0.0.1:6767/other",
            "ws://",
            "not-a-host-port",
            "127.0.0.1:0",
            "   ",
        ] {
            let err = normalize_ws_url(bad_url).expect_err("must reject invalid URL");
            assert!(
                matches!(err, DiscoveryError::InvalidUrl { .. }),
                "expected InvalidUrl for {bad_url}, got {err:?}"
            );
        }
    }
}
