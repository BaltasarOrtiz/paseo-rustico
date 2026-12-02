//! The checkout families the git surface reads: repository status and pull-request checks.
//!
//! Both report their failure inside the payload, never as an `rpc_error`
//! (`crates/paseo-proto/src/checkout.rs:1-10`).

use paseo_proto::checkout::{
    CheckoutPrStatusPayload, CheckoutPrStatusRequest, CheckoutStatusPayload, CheckoutStatusRequest,
};
use paseo_proto::session::KnownMessage;

use crate::data::client::DaemonEvent;

/// A request for one workspace's repository status.
#[must_use]
pub fn status_request(request_id: String, cwd: &str) -> KnownMessage {
    KnownMessage::CheckoutStatusRequest(CheckoutStatusRequest {
        request_id,
        cwd: cwd.to_string(),
    })
}

/// A request for one workspace's pull request and its checks.
#[must_use]
pub fn pr_status_request(request_id: String, cwd: &str) -> KnownMessage {
    KnownMessage::CheckoutPrStatusRequest(CheckoutPrStatusRequest {
        request_id,
        cwd: cwd.to_string(),
    })
}

/// Maps a `checkout_status_response` onto its event.
#[must_use]
pub fn status(payload: CheckoutStatusPayload) -> DaemonEvent {
    DaemonEvent::CheckoutStatus(Box::new(payload))
}

/// Maps a `checkout_pr_status_response` onto its event.
#[must_use]
pub fn pr_status(payload: CheckoutPrStatusPayload) -> DaemonEvent {
    DaemonEvent::CheckoutPrStatus(Box::new(payload))
}
