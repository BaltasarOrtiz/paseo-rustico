//! Adapter from the opencode Rune theme to Paseo semantics.

use rune::{Color, El, TextStyle, el};
use rune_kit::Kit;

use crate::state::{ConnectionStatus, StatusBucket};

/// Resolves the opencode Rune kit for an explicit dark/light choice.
pub fn kit(dark: bool) -> &'static Kit {
    rune_theme_opencode::kit(dark)
}

/// Semantic status-dot colour for a bucket, mirroring upstream Paseo
/// (`packages/app/src/utils/status-dot-color.ts:18-33`): needs-input is amber because it wants
/// something from the user, failed is red, running is blue, attention is green and settled rows
/// drop to the muted border colour.
pub fn status_dot_color(kit: &Kit, bucket: StatusBucket) -> Color {
    match bucket {
        StatusBucket::NeedsInput => kit.c.warning.fg,
        StatusBucket::Failed => kit.c.danger.fg,
        StatusBucket::Running => kit.c.info.fg,
        StatusBucket::Attention => kit.c.success.fg,
        StatusBucket::Done => kit.c.border_muted,
    }
}

/// Dot colour for the daemon connection pill.
pub fn connection_dot_color(kit: &Kit, status: &ConnectionStatus) -> Color {
    match status {
        ConnectionStatus::Online { .. } => kit.c.success.fg,
        ConnectionStatus::Connecting { .. } => kit.c.warning.fg,
        ConnectionStatus::Offline { .. } | ConnectionStatus::AuthRejected { .. } => kit.c.danger.fg,
    }
}

/// The bundled mono face (`OpenMono` once `AppSpec::families` is wired) at the kit's body size.
pub fn mono(kit: &Kit) -> TextStyle {
    kit.ty.mono
}

/// A filled circle of `size` points, the shape Rune's shell uses for status dots.
pub fn dot(color: Color, size: f32) -> El {
    el().size(size, size).radius(size / 2.0).fill(color)
}

/// Status dot element keyed for headless inspection.
pub fn status_dot(kit: &Kit, bucket: StatusBucket, key: String) -> El {
    dot(status_dot_color(kit, bucket), 7.0).key(key)
}
