//! Agent directory RPCs.
//!
//! `fetch_agents_request` is the directory snapshot the app waits on after connecting. The
//! daemon serves an empty snapshot today; the entry shape arrives with a real agent store.

use serde::{Deserialize, Serialize};

/// The `subscribe` object of a `fetch_agents_request`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Subscribe {
    /// Client-assigned subscription id, echoed back when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
}

/// `fetch_agents_request`.
///
/// Only `requestId` and `subscribe` are used. `scope`, `includeBackground`, `filter`, `sort`,
/// `page` and `sync` are tolerated and ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchAgentsRequest {
    /// Correlates the response.
    pub request_id: String,
    /// Subscription request, when the client asks for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscribe: Option<Subscribe>,
}

/// `fetch_agents_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FetchAgentsResponse {
    /// The response body.
    pub payload: FetchAgentsPayload,
}

/// The body of a `fetch_agents_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchAgentsPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// Subscription id, omitted when the request did not ask to subscribe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// Directory entries. Empty until a real agent store exists.
    #[serde(default)]
    pub entries: Vec<serde_json::Value>,
    /// Cursor state for the page.
    pub page_info: PageInfo,
}

/// Cursor state for one directory page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageInfo {
    /// Forward cursor, written as an explicit `null`.
    #[serde(default)]
    pub next_cursor: Option<String>,
    /// Backward cursor, written as an explicit `null`.
    #[serde(default)]
    pub prev_cursor: Option<String>,
    /// Whether another page exists.
    pub has_more: bool,
}

impl PageInfo {
    /// The cursor state of an empty first page.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            next_cursor: None,
            prev_cursor: None,
            has_more: false,
        }
    }
}

impl FetchAgentsResponse {
    /// Builds an empty directory snapshot for one request.
    #[must_use]
    pub fn empty(request_id: impl Into<String>, subscription_id: Option<String>) -> Self {
        Self {
            payload: FetchAgentsPayload {
                request_id: request_id.into(),
                subscription_id,
                entries: Vec::new(),
                page_info: PageInfo::empty(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn request_tolerates_every_other_field() {
        let raw = json!({
            "type": "fetch_agents_request",
            "requestId": "agents-1",
            "scope": "active",
            "includeBackground": true,
            "filter": { "x": 1 },
            "sort": [{ "key": "updated_at", "direction": "desc" }],
            "page": { "limit": 200 },
            "subscribe": { "subscriptionId": "legacy:1" },
            "sync": { "cursor": "c1" }
        });
        let request: FetchAgentsRequest = serde_json::from_value(raw).unwrap();
        assert_eq!(request.request_id, "agents-1");
        assert_eq!(
            request
                .subscribe
                .and_then(|subscribe| subscribe.subscription_id),
            Some("legacy:1".to_string())
        );
    }

    #[test]
    fn an_empty_snapshot_writes_explicit_null_cursors() {
        let response = FetchAgentsResponse::empty("agents-1", None);
        assert_eq!(
            serde_json::to_value(&response).unwrap(),
            json!({
                "payload": {
                    "requestId": "agents-1",
                    "entries": [],
                    "pageInfo": {
                        "nextCursor": null,
                        "prevCursor": null,
                        "hasMore": false
                    }
                }
            })
        );
    }
}
