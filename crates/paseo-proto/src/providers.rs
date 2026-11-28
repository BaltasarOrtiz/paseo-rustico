//! The providers snapshot: which agent providers the composer can offer.
//!
//! The reply is entries only. A `snapshotHash` without its compact body makes the client fetch
//! again and can fail, so neither is ever produced.

use serde::{Deserialize, Serialize};

/// `get_providers_snapshot_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetProvidersSnapshotRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The directory the client is working in. Availability here does not depend on it.
    #[serde(default)]
    pub cwd: Option<String>,
}

/// `get_providers_snapshot_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GetProvidersSnapshotResponse {
    /// The response body.
    pub payload: ProvidersSnapshotPayload,
}

/// The body of a providers snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProvidersSnapshotPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// Echo of the request's `cwd`, omitted when it had none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// One entry per provider.
    pub entries: Vec<ProviderEntry>,
    /// When the snapshot was built, ISO-8601.
    pub generated_at: String,
}

/// Whether a provider can be used right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderStatus {
    /// Usable.
    Ready,
    /// Still being probed.
    Loading,
    /// The probe failed.
    Error,
    /// Not installed.
    Unavailable,
}

/// One provider.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderEntry {
    /// The provider id, such as `claude`.
    pub provider: String,
    /// Whether it can be used.
    pub status: ProviderStatus,
    /// Whether the user left it enabled.
    pub enabled: bool,
    /// Why it is not ready.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The name shown in the composer.
    pub label: String,
    /// One line about it.
    pub description: String,
    /// The mode a new agent starts in.
    pub default_mode_id: Option<String>,
    /// The permission modes it offers.
    pub modes: Vec<ProviderMode>,
    /// The models it offers.
    pub models: Vec<ProviderModel>,
}

/// A permission mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderMode {
    /// The id the provider takes, such as `acceptEdits`.
    pub id: String,
    /// The name shown in the composer.
    pub label: String,
    /// One line about what the mode does, omitted when the catalog says nothing about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The icon name.
    pub icon: String,
    /// How risky the mode is, which colors it.
    pub color_tier: String,
}

/// A model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModel {
    /// The provider it belongs to.
    pub provider: String,
    /// The id the provider takes.
    pub id: String,
    /// The name shown in the composer.
    pub label: String,
    /// One line about it.
    pub description: String,
    /// Whether a new agent uses it unless told otherwise.
    pub is_default: bool,
    /// The most tokens its context holds.
    pub context_window_max_tokens: u64,
    /// The thinking levels it offers.
    pub thinking_options: Vec<ThinkingOption>,
    /// The thinking level a new agent uses.
    pub default_thinking_option_id: String,
}

/// A thinking level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingOption {
    /// The id the provider takes.
    pub id: String,
    /// The name shown in the composer.
    pub label: String,
    /// Whether it is the default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_default: bool,
}
