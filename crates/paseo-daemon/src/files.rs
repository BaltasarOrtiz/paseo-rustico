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
use std::path::{Component, Path, PathBuf};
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
/// What a request is answered with when the entry it names is gone.
pub(crate) const MISSING: &str = "File or folder no longer exists";

/// The path relative to the workspace root, `/`-separated, `.` for the root itself.
pub(crate) fn display(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let parts: Vec<String> = relative
        .components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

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

/// A path proven to stay inside a registered workspace.
pub(crate) struct Confined {
    /// The canonical workspace directory the path is relative to.
    pub root: PathBuf,
    /// The path as requested, joined to the root: where a new entry would go.
    pub lexical: PathBuf,
    /// The canonical target, `None` when nothing exists there.
    pub real: Option<PathBuf>,
}

/// Confines `path` to the workspace `cwd` anchors to.
///
/// Three refusals, in order: a `cwd` outside every registered workspace, a path that is absolute,
/// prefixed or climbs (before the filesystem is touched), and an existing target whose canonical path
/// leaves the workspace, which is how a symlink out is caught.
pub(crate) fn confine(workspaces: &[Workspace], cwd: &str, path: &str) -> Result<Confined, String> {
    let anchored = anchor(workspaces, cwd).map_err(|error| match error {
        AnchorError::Unregistered { .. } => OUTSIDE.to_string(),
        AnchorError::Unresolved { .. } => error.to_string(),
    })?;
    let relative = Path::new(path);
    if relative
        .components()
        .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
    {
        return Err(OUTSIDE.to_string());
    }
    let lexical = anchored.cwd.join(relative);
    let real = match std::fs::canonicalize(&lexical) {
        Ok(real) if real.starts_with(&anchored.cwd) => Some(real),
        Ok(_) => return Err(OUTSIDE.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.to_string()),
    };
    Ok(Confined {
        root: anchored.cwd,
        lexical,
        real,
    })
}

/// The canonical target inside the workspace, `None` when nothing exists there.
fn resolve(workspaces: &[Workspace], cwd: &str, path: &str) -> Result<Option<PathBuf>, String> {
    Ok(confine(workspaces, cwd, path)?.real)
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
    let Some((modified_at, revision)) = stamp(&metadata) else {
        return fail("The file's modification time cannot be read".to_string());
    };
    let (kind, mime_type) = classify(target);
    FileVersion::Ready {
        cwd: cwd.to_string(),
        path: path.to_string(),
        size: metadata.len(),
        modified_at,
        revision,
        kind,
        mime_type,
    }
}

/// A file's modification time (RFC-3339 UTC) and its revision, which changes whenever its size or
/// timestamp does. Upstream prefixes the device and inode; `std` cannot read them without `unsafe`.
pub(crate) fn stamp(metadata: &std::fs::Metadata) -> Option<(String, String)> {
    let modified = metadata.modified().ok()?;
    let since_epoch = modified.duration_since(UNIX_EPOCH).ok()?;
    let modified_at = OffsetDateTime::from(modified).format(&Rfc3339).ok()?;
    Some((
        modified_at,
        format!("{}:{}", metadata.len(), since_epoch.as_nanos()),
    ))
}

/// The media type a text file's extension implies.
pub(crate) fn text_mime(extension: &str) -> &'static str {
    match extension {
        "json" => "application/json",
        "md" => "text/markdown",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        _ => "text/plain",
    }
}

/// The media type of a picture, `None` for any other extension.
pub(crate) fn image_mime(extension: &str) -> Option<&'static str> {
    match extension {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "ico" => Some("image/x-icon"),
        _ => None,
    }
}

/// The media type a confinement-proven file carries.
pub(crate) fn media_type(target: &Path) -> String {
    classify(target).1
}

/// How a client should open the file: the extension decides pictures, the first bytes decide the rest.
pub(crate) fn classify(target: &Path) -> (FileKind, String) {
    let extension = target
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let image = image_mime(&extension);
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
    let mime = text_mime(&extension);
    (FileKind::Text, mime.to_string())
}
