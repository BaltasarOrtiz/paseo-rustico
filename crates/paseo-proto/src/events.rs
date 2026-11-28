//! Naming which broadcast events a socket wants.
//!
//! On an owned socket nothing is broadcast: an event reaches only the subscription that named it, and
//! carries that subscription's id. A legacy socket may send the request too; it is answered without an
//! id and keeps hearing everything.

use serde::{Deserialize, Serialize};

/// `session.events.set_subscription.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEventsSetSubscriptionRequest {
    /// Correlates the response.
    pub request_id: String,
    /// The event names wanted. A name this daemon never emits is accepted and never matches.
    pub events: Vec<String>,
    /// Whether the client wants `shouldNotify` honoured. Accepted and not used: this daemon never
    /// elects a client to notify.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notifications: Option<bool>,
}

/// `session.events.set_subscription.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionEventsSetSubscriptionResponse {
    /// The response body.
    pub payload: SessionEventsSetSubscriptionPayload,
}

/// The body of the answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEventsSetSubscriptionPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// The id the host named the subscription, on an owned socket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_request_reads_its_events_and_the_optional_flag() {
        let request: SessionEventsSetSubscriptionRequest = serde_json::from_value(
            json!({ "requestId": "r", "events": ["agent_attention_required"], "notifications": true }),
        )
        .unwrap();
        assert_eq!(request.events, vec!["agent_attention_required"]);
        assert_eq!(request.notifications, Some(true));
    }

    #[test]
    fn the_answer_omits_an_absent_id() {
        let answer = SessionEventsSetSubscriptionResponse {
            payload: SessionEventsSetSubscriptionPayload {
                request_id: "r".into(),
                subscription_id: None,
            },
        };
        assert_eq!(
            serde_json::to_value(&answer).unwrap(),
            json!({ "payload": { "requestId": "r" } })
        );
    }
}
