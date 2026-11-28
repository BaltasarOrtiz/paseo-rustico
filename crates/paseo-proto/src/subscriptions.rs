//! Releasing what a socket subscribed to.
//!
//! In owned-subscription mode every family is released the same way: the client names the
//! subscription id the host gave it. See `guidelines/33-client-parity-findings.md`.

use serde::{Deserialize, Serialize};

/// `subscription.release.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionReleaseRequest {
    /// Correlates the response.
    pub request_id: String,
    /// The subscription to release.
    pub subscription_id: String,
}

/// `subscription.release.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionReleaseResponse {
    /// The response body.
    pub payload: SubscriptionReleasePayload,
}

/// The body of a `subscription.release.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionReleasePayload {
    /// Echo of the request id.
    pub request_id: String,
    /// The id that was released, known or not: releasing can race a teardown, and the client treats
    /// an error here as a broken transport.
    pub subscription_id: String,
}

impl SubscriptionReleaseResponse {
    /// The answer to one release request.
    #[must_use]
    pub fn to(request: &SubscriptionReleaseRequest) -> Self {
        Self {
            payload: SubscriptionReleasePayload {
                request_id: request.request_id.clone(),
                subscription_id: request.subscription_id.clone(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_answer_echoes_both_ids() {
        let request: SubscriptionReleaseRequest =
            serde_json::from_value(json!({ "requestId": "r", "subscriptionId": "s" })).unwrap();
        assert_eq!(
            serde_json::to_value(SubscriptionReleaseResponse::to(&request)).unwrap(),
            json!({ "payload": { "requestId": "r", "subscriptionId": "s" } })
        );
    }
}
