//! The permission tool family. Placeholder: the registration and its handlers land here.
//!
//! A family owns its names: `definitions()` describes what `tools/list` shows and `call()`
//! answers `Some(..)` only for a name this family registered.

use std::sync::Arc;

use serde_json::Value;

use crate::mcp::{CallError, ToolDef, ToolOutcome};
use crate::state::DaemonState;

/// The tools this family registers, in upstream's order.
#[must_use]
pub(crate) fn definitions() -> Vec<ToolDef> {
    Vec::new()
}

/// Answers a call this family owns, or `None` when the name belongs to another family.
#[allow(clippy::unused_async)]
pub(crate) async fn call(
    _state: &Arc<DaemonState>,
    _name: &str,
    _arguments: Value,
) -> Option<Result<ToolOutcome, CallError>> {
    None
}
