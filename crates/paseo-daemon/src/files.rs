//! What a workspace file looks like, for `fs.file.subscribe.request`.
//!
//! A version is metadata: size, timestamp and kind. The bytes are never read past the first few
//! kilobytes used to tell text from binary, and never leave the daemon.
//!
//! The path is client input that reaches the filesystem, so it is confined three times: the `cwd` must
//! anchor to a registered workspace ([`crate::git::anchor`], the rule the checkout family uses), the
//! path itself may not climb or be absolute, and a target that exists must still canonicalize to
//! somewhere under the anchored directory, which refuses a symlink that leads out.

use std::io::Read;
use std::path::{Component, Path};
use std::time::UNIX_EPOCH;

use paseo_model::workspace::Workspace;
use paseo_proto::files::{FileKind, FileVersion};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::git::{anchor, AnchorError};

/// Upstream's message for every path that escapes the workspace.
const OUTSIDE: &str = "Access outside of workspace is not allowed";
/// How much of a file is read to tell text from binary.
const SNIFF_BYTES: u64 = 8192;

/// The version of `path` under `cwd`, never an error: a path that cannot be answered is a
/// [`FileVersion::Error`] so the panel can say why.
#[must_use]
pub fn version(workspaces: &[Workspace], cwd: &str, path: &str) -> FileVersion {
    match resolve(workspaces, cwd, path) {
        Ok(Some(target)) => describe(cwd, path, &target),
        Ok(None) => FileVersion::Missing {
            cwd: cwd.to_string(),
            path: path.to_string(),
        },
        Err(error) => FileVersion::Error {
            cwd: cwd.to_string(),
            path: path.to_string(),
            error,
        },
    }
}

/// The canonical target inside the workspace, `None` when nothing exists there.
fn resolve(
    workspaces: &[Workspace],
    cwd: &str,
    path: &str,
) -> Result<Option<std::path::PathBuf>, String> {
    let anchored = anchor(workspaces, cwd).map_err(|error| match error {
        AnchorError::Unregistered { .. } => OUTSIDE.to_string(),
        AnchorError::Unresolved { .. } => error.to_string(),
    })?;
    let relative = Path::new(path);
    // Lexical first, so a refused path never reaches the filesystem.
    if relative
        .components()
        .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
    {
        return Err(OUTSIDE.to_string());
    }
    match std::fs::canonicalize(anchored.cwd.join(relative)) {
        Ok(real) if real.starts_with(&anchored.cwd) => Ok(Some(real)),
        Ok(_) => Err(OUTSIDE.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

/// Reads the metadata of a target that already passed confinement.
fn describe(cwd: &str, path: &str, target: &Path) -> FileVersion {
    let fail = |error: String| FileVersion::Error {
        cwd: cwd.to_string(),
        path: path.to_string(),
        error,
    };
    let metadata = match std::fs::metadata(target) {
        Ok(metadata) => metadata,
        Err(error) => return fail(error.to_string()),
    };
    if !metadata.is_file() {
        return fail("Requested path is not a file".to_string());
    }
    let Ok(modified) = metadata.modified() else {
        return fail("The file has no modification time".to_string());
    };
    let Ok(since_epoch) = modified.duration_since(UNIX_EPOCH) else {
        return fail("The file's modification time precedes the epoch".to_string());
    };
    let Ok(modified_at) = OffsetDateTime::from(modified).format(&Rfc3339) else {
        return fail("The file's modification time cannot be formatted".to_string());
    };
    let (kind, mime_type) = classify(target);
    FileVersion::Ready {
        cwd: cwd.to_string(),
        path: path.to_string(),
        size: metadata.len(),
        modified_at,
        // Upstream prefixes the device and inode; `std` cannot read them without `unsafe`.
        revision: format!("{}:{}", metadata.len(), since_epoch.as_nanos()),
        kind,
        mime_type,
    }
}

/// How a client should open the file: the extension decides pictures, the first bytes decide the rest.
fn classify(target: &Path) -> (FileKind, String) {
    let extension = target
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let image = match extension.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "ico" => Some("image/x-icon"),
        _ => None,
    };
    if let Some(mime) = image {
        return (FileKind::Image, mime.to_string());
    }
    let mut head = Vec::new();
    let sniffed = std::fs::File::open(target)
        .and_then(|file| file.take(SNIFF_BYTES).read_to_end(&mut head))
        .is_ok();
    if sniffed && head.contains(&0) {
        return (FileKind::Binary, "application/octet-stream".to_string());
    }
    let mime = match extension.as_str() {
        "json" => "application/json",
        "md" => "text/markdown",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        _ => "text/plain",
    };
    (FileKind::Text, mime.to_string())
}
