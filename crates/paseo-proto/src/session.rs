//! Session messages.
//!
//! A session message is one protocol payload. The catalog is append-only: new message types and
//! new optional fields are added, nothing is removed or narrowed.
//!
//! The TypeScript catalog has 239 inbound and 262 outbound types. This crate models the ones the
//! daemon serves today and passes everything else through untouched as
//! [`SessionMessage::Unrecognized`], so an unknown message is never silently mis-parsed as a
//! known one.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::project::{ProjectListRequest, ProjectListResponse};
use crate::rpc::RpcErrorEnvelope;
use crate::status::{ServerInfo, StatusMessage, StatusPayload};

/// One protocol message.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SessionMessage {
    /// A message type this crate models.
    Known(KnownMessage),
    /// A message type it does not. Preserved verbatim.
    Unrecognized(Value),
}

/// The modelled subset of the catalog.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum KnownMessage {
    /// A status payload, including `server_info`.
    Status(StatusMessage),
    /// A failed request.
    #[serde(rename = "rpc_error")]
    RpcError(RpcErrorEnvelope),
    /// List the registered projects.
    #[serde(rename = "project.list.request")]
    ProjectListRequest(ProjectListRequest),
    /// The answer to [`KnownMessage::ProjectListRequest`].
    #[serde(rename = "project.list.response")]
    ProjectListResponse(ProjectListResponse),
}

impl SessionMessage {
    /// Wraps a `status.server_info` payload.
    #[must_use]
    pub fn server_info(info: ServerInfo) -> Self {
        Self::Known(KnownMessage::Status(StatusMessage {
            payload: StatusPayload::ServerInfo(Box::new(info)),
        }))
    }

    /// Wraps a failure.
    #[must_use]
    pub fn rpc_error(error: crate::rpc::RpcError) -> Self {
        Self::Known(KnownMessage::RpcError(RpcErrorEnvelope::from(error)))
    }

    /// The `type` discriminator, whatever the message is.
    #[must_use]
    pub fn message_type(&self) -> &str {
        match self {
            Self::Known(known) => match known {
                KnownMessage::Status(_) => "status",
                KnownMessage::RpcError(_) => "rpc_error",
                KnownMessage::ProjectListRequest(_) => "project.list.request",
                KnownMessage::ProjectListResponse(_) => "project.list.response",
            },
            Self::Unrecognized(value) => value
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("unknown"),
        }
    }

    /// The request id a request carries at its top level, if any.
    #[must_use]
    pub fn request_id(&self) -> Option<&str> {
        let value = match self {
            Self::Known(KnownMessage::ProjectListRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Unrecognized(value) => value,
            Self::Known(_) => return None,
        };
        value.get("requestId").and_then(Value::as_str)
    }

    /// Parses a message from JSON.
    ///
    /// # Errors
    /// Fails when the value is not an object at all.
    pub fn from_value(value: Value) -> serde_json::Result<Self> {
        if value.is_object() {
            Ok(serde_json::from_value(value)?)
        } else {
            Err(serde::de::Error::custom(
                "session message must be a JSON object",
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_info_round_trips_with_the_status_tag() {
        let message = SessionMessage::server_info(ServerInfo::base("srv-1"));
        let json = serde_json::to_value(&message).unwrap();
        assert_eq!(json["type"], "status");
        assert_eq!(json["payload"]["status"], "server_info");
        assert_eq!(json["payload"]["serverId"], "srv-1");
        assert_eq!(
            json["payload"]["protocolVersion"],
            crate::WS_PROTOCOL_VERSION
        );
    }

    #[test]
    fn unknown_messages_survive_untouched() {
        let raw = serde_json::json!({ "type": "some.future.request", "requestId": "abc", "x": 1 });
        let message = SessionMessage::from_value(raw.clone()).unwrap();
        assert_eq!(message.message_type(), "some.future.request");
        assert_eq!(message.request_id(), Some("abc"));
        assert_eq!(serde_json::to_value(&message).unwrap(), raw);
    }

    #[test]
    fn project_list_request_is_recognized() {
        let message = SessionMessage::from_value(serde_json::json!({
            "type": "project.list.request",
            "requestId": "r1"
        }))
        .unwrap();
        assert!(matches!(
            message,
            SessionMessage::Known(KnownMessage::ProjectListRequest(_))
        ));
        assert_eq!(message.request_id(), Some("r1"));
    }

    #[test]
    fn non_object_is_rejected() {
        assert!(SessionMessage::from_value(serde_json::json!("nope")).is_err());
    }
}
