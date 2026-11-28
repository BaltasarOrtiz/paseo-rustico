//! Daemon status RPCs.
//!
//! `daemon.get_status` describes the running process: identity, pid, executable, listen target and
//! provider availability. Providers are not modelled yet, so the list is empty.

use serde::{Deserialize, Serialize};

/// `daemon.get_status.request`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonGetStatusRequest {
    /// Correlates the response.
    pub request_id: String,
    /// Whether provider availability should be included. Accepted and ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_providers: Option<bool>,
}

/// `daemon.get_status.response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonGetStatusResponse {
    /// The response body.
    pub payload: DaemonGetStatusPayload,
}

/// The body of a `daemon.get_status.response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonGetStatusPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// The daemon's stable identity.
    pub server_id: String,
    /// The daemon version, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The daemon process id.
    pub pid: u32,
    /// Path to the executable that backs the process.
    pub node_path: String,
    /// When the daemon started, RFC-3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    /// The advertised listen target. Upstream requires the key, so `None` is written as `null`.
    #[serde(default)]
    pub listen: Option<String>,
    /// Provider availability. Empty until providers exist.
    #[serde(default)]
    pub providers: Vec<serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn request_tolerates_include_providers_and_unknown_fields() {
        let request: DaemonGetStatusRequest = serde_json::from_value(json!({
            "type": "daemon.get_status.request",
            "requestId": "status-1",
            "includeProviders": false,
            "someFutureField": 1
        }))
        .unwrap();
        assert_eq!(request.request_id, "status-1");
        assert_eq!(request.include_providers, Some(false));
    }

    #[test]
    fn response_writes_every_required_field() {
        let response = DaemonGetStatusResponse {
            payload: DaemonGetStatusPayload {
                request_id: "status-1".to_string(),
                server_id: "srv-1".to_string(),
                version: Some("0.1.0".to_string()),
                pid: 42,
                node_path: "C:/paseo.exe".to_string(),
                started_at: Some("2026-11-28T00:00:00Z".to_string()),
                listen: Some("127.0.0.1:6767".to_string()),
                providers: Vec::new(),
            },
        };
        assert_eq!(
            serde_json::to_value(&response).unwrap(),
            json!({
                "payload": {
                    "requestId": "status-1",
                    "serverId": "srv-1",
                    "version": "0.1.0",
                    "pid": 42,
                    "nodePath": "C:/paseo.exe",
                    "startedAt": "2026-11-28T00:00:00Z",
                    "listen": "127.0.0.1:6767",
                    "providers": []
                }
            })
        );
    }

    #[test]
    fn absent_listen_is_null_not_missing() {
        let response = DaemonGetStatusResponse {
            payload: DaemonGetStatusPayload {
                request_id: "status-2".to_string(),
                server_id: "srv-1".to_string(),
                version: None,
                pid: 1,
                node_path: String::new(),
                started_at: None,
                listen: None,
                providers: Vec::new(),
            },
        };
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(value["payload"]["listen"], json!(null));
        assert!(value["payload"].get("version").is_none());
        assert!(value["payload"].get("startedAt").is_none());
    }
}
