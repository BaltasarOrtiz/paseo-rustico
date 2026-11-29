//! The project icon: a favicon the workspace already carries, served inline as base64.
//!
//! Upstream's search order is kept: the priority directories first, then each package of a monorepo, then
//! the root. The file is read only after it is found, and only when it passes the two upstream refusals — the
//! 32 KiB cap and the square-image rule. Two tightenings: the directory must anchor to a registered
//! workspace, and the scan never follows a symbolic link, so nothing outside the workspace is read.
//!
//! The same module stores a project's custom icon: `project.icon.set.request` writes the uploaded bytes under
//! `<PASEO_HOME>/projects/icons/` and records a fresh revision in the project registry, `automatic` clears
//! both, and `project.icon.get.request` returns what was stored, falling back to the project's own discovered
//! icon when nothing is stored. The legacy cwd search keeps answering the same bytes.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use paseo_model::project::Project;
use paseo_model::workspace::Workspace;
use paseo_proto::project::{
    ProjectIconAsset, ProjectIconGetPayload, ProjectIconGetRequest, ProjectIconGetResponse,
    ProjectIconSetPayload, ProjectIconSetRequest, ProjectIconSetResponse, ProjectIconSource,
};
use paseo_proto::session::{KnownMessage, SessionMessage};
use paseo_proto::transfer::{
    ProjectIcon, ProjectIconPayload, ProjectIconRequest, ProjectIconResponse,
};
use paseo_store::PaseoHome;

use crate::git::anchor;
use crate::state::DaemonState;

/// Upstream's message for every path that escapes the workspace.
const OUTSIDE: &str = "Access outside of workspace is not allowed";
/// The largest icon served, upstream's cap.
const MAX_ICON_BYTES: u64 = 32 * 1024;
/// How deep the search reaches, upstream's default.
const MAX_DEPTH: usize = 3;
/// The PNG signature, which also opens an ICO frame that holds a PNG.
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// Upstream's refusal for a project id the registry does not hold.
const PROJECT_NOT_FOUND: &str = "Project not found";
/// Upstream's refusal for a registry write that could not happen.
const UPDATE_FAILED: &str = "Failed to update project icon";
/// Upstream's three upload refusals, verbatim.
const ICON_TOO_LARGE: &str = "Icon must be 512 KB or smaller";
/// A file whose magic bytes are not an accepted image.
const ICON_UNSUPPORTED: &str = "Unsupported or invalid icon file";
/// A valid image that is not square or is too wide.
const ICON_NOT_SQUARE: &str = "Icon must be a square image up to 1024x1024";
/// The largest custom icon upstream accepts.
const MAX_CUSTOM_BYTES: usize = 512 * 1024;
/// The largest custom icon edge upstream accepts.
const MAX_CUSTOM_EDGE: u32 = 1024;
/// The directory, under the home's `projects` folder, that holds stored icons.
const ICON_DIR: &str = "icons";

/// Icon names in priority order; a `*` matches any run of characters.
const ICON_PATTERNS: [&str; 20] = [
    "favicon.svg",
    "favicon.png",
    "favicon-*.svg",
    "favicon-*.png",
    "favico.svg",
    "favico.png",
    "icon.svg",
    "icon.png",
    "app-icon.svg",
    "app-icon.png",
    "apple-touch-icon.png",
    "apple-touch-icon-*.png",
    "icon-*.png",
    "android-chrome-*.png",
    "safari-pinned-tab.svg",
    "mstile-*.png",
    "logo.svg",
    "logo.png",
    "favicon.ico",
    "favico.ico",
];
/// The directories searched first, in order.
const PRIORITY_DIRS: [&str; 6] = ["public", "static", "priv/static", "assets", "images", "img"];
/// The monorepo folders whose packages are searched too.
const MONOREPO_DIRS: [&str; 2] = ["packages", "apps"];
/// Directories the search never enters.
const IGNORED_DIRS: [&str; 15] = [
    ".git",
    "node_modules",
    "dist",
    "build",
    ".next",
    ".nuxt",
    ".output",
    "coverage",
    ".cache",
    "vendor",
    "src",
    "lib",
    "test",
    "tests",
    "__tests__",
];

/// Answers one of the three icon requests, or `None` when the message is not one.
pub async fn serve(state: &DaemonState, message: &SessionMessage) -> Option<SessionMessage> {
    match message {
        SessionMessage::Known(KnownMessage::ProjectIconRequest(request)) => {
            let workspaces = state.workspaces.read().await.clone();
            let asked = request.clone();
            let answer = tokio::task::spawn_blocking(move || answer(&workspaces, &asked))
                .await
                .ok()?;
            Some(SessionMessage::Known(KnownMessage::ProjectIconResponse(
                Box::new(answer),
            )))
        }
        SessionMessage::Known(KnownMessage::ProjectIconSetRequest(request)) => {
            Some(SessionMessage::Known(KnownMessage::ProjectIconSetResponse(
                set(state, request).await,
            )))
        }
        SessionMessage::Known(KnownMessage::ProjectIconGetRequest(request)) => {
            Some(SessionMessage::Known(KnownMessage::ProjectIconGetResponse(
                get(state, request).await,
            )))
        }
        _ => None,
    }
}

/// One registry rewrite: the records file, the icon destination, and what to store there.
struct IconChange {
    /// `<PASEO_HOME>/projects/projects.json`.
    registry: PathBuf,
    /// Where the image bytes live.
    icon: PathBuf,
    /// The project the change belongs to.
    project_id: String,
    /// The new bytes, or `None` to clear the stored icon.
    bytes: Option<Vec<u8>>,
    /// The revision to record, or `None` to go back to automatic.
    revision: Option<String>,
}

/// Stores or clears a project's custom icon.
async fn set(state: &DaemonState, request: &ProjectIconSetRequest) -> ProjectIconSetResponse {
    let known = state
        .projects
        .read()
        .await
        .iter()
        .any(|project| project.project_id == request.project_id);
    if !known {
        return refused(request, PROJECT_NOT_FOUND);
    }

    let (bytes, revision) = match &request.source {
        ProjectIconSource::Automatic => (None, None),
        ProjectIconSource::Upload { data } => match decode_icon(data) {
            Ok(bytes) => (Some(bytes), Some(uuid::Uuid::new_v4().to_string())),
            Err(error) => return refused(request, error),
        },
    };

    let change = IconChange {
        registry: state.home.projects_path(),
        icon: icon_path(&state.home, &request.project_id),
        project_id: request.project_id.clone(),
        bytes,
        revision: revision.clone(),
    };
    let outcome = {
        let _serial = state.workspace_write.lock().await;
        tokio::task::spawn_blocking(move || persist(&change)).await
    };
    if !matches!(outcome, Ok(Ok(()))) {
        return refused(request, UPDATE_FAILED);
    }

    if let Some(record) = state
        .projects
        .write()
        .await
        .iter_mut()
        .find(|project| project.project_id == request.project_id)
    {
        record.custom_icon_revision = revision;
        record.updated_at = crate::state::now_rfc3339();
    }

    ProjectIconSetResponse {
        payload: ProjectIconSetPayload {
            request_id: request.request_id.clone(),
            project_id: request.project_id.clone(),
            accepted: true,
            error: None,
        },
    }
}

/// The refusal answer, with upstream's message.
fn refused(request: &ProjectIconSetRequest, error: &str) -> ProjectIconSetResponse {
    ProjectIconSetResponse {
        payload: ProjectIconSetPayload {
            request_id: request.request_id.clone(),
            project_id: request.project_id.clone(),
            accepted: false,
            error: Some(error.to_string()),
        },
    }
}

/// Reads the stored custom icon, then the project's own discovered icon, or answers an explicit
/// `null`.
///
/// The custom icon wins. With none stored, the project's `rootPath` is searched exactly as the legacy
/// cwd request searches a workspace, so a project with a favicon always has an icon to show.
async fn get(state: &DaemonState, request: &ProjectIconGetRequest) -> ProjectIconGetResponse {
    let root = state
        .projects
        .read()
        .await
        .iter()
        .find(|project| project.project_id == request.project_id)
        .map(|project| project.root_path.clone());
    let (icon, error) = match root {
        Some(root) => {
            let path = icon_path(&state.home, &request.project_id);
            let stored = tokio::task::spawn_blocking(move || fs::read(path).ok())
                .await
                .ok()
                .flatten();
            let icon = if let Some(icon) = stored.as_deref().and_then(stored_icon) {
                Some(icon)
            } else {
                let root = PathBuf::from(root);
                tokio::task::spawn_blocking(move || automatic_icon(&root))
                    .await
                    .ok()
                    .flatten()
                    .map(asset_of)
            };
            (icon, None)
        }
        None => (None, Some(PROJECT_NOT_FOUND.to_string())),
    };

    ProjectIconGetResponse {
        payload: ProjectIconGetPayload {
            project_id: request.project_id.clone(),
            icon,
            error,
            request_id: request.request_id.clone(),
        },
    }
}

/// Where one project's stored icon lives.
fn icon_path(home: &PaseoHome, project_id: &str) -> PathBuf {
    home.root()
        .join("projects")
        .join(ICON_DIR)
        .join(format!("{}.bin", hex(project_id.as_bytes())))
}

/// Lowercase hex, so the file name carries no separators a project id could contain.
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Decodes and validates an upload, answering the first refusal it earns.
fn decode_icon(data: &str) -> Result<Vec<u8>, &'static str> {
    let bytes = STANDARD.decode(data).map_err(|_| ICON_UNSUPPORTED)?;
    validate_icon(&bytes)?;
    Ok(bytes)
}

/// Upstream's three refusals, in its order: size, format, then shape.
fn validate_icon(bytes: &[u8]) -> Result<(), &'static str> {
    if bytes.is_empty() || bytes.len() > MAX_CUSTOM_BYTES {
        return Err(ICON_TOO_LARGE);
    }
    let Some((width, height)) = dimensions_of(bytes) else {
        return Err(ICON_UNSUPPORTED);
    };
    if width != height || width > MAX_CUSTOM_EDGE {
        return Err(ICON_NOT_SQUARE);
    }
    Ok(())
}

/// Rewrites the icon file and the registry entry, refusing before anything is touched when the
/// registry cannot be read.
fn persist(change: &IconChange) -> io::Result<()> {
    let mut records = read_registry(&change.registry)?;
    let Some(record) = records
        .iter_mut()
        .find(|project| project.project_id == change.project_id)
    else {
        return Err(io::Error::new(io::ErrorKind::NotFound, PROJECT_NOT_FOUND));
    };

    match &change.bytes {
        Some(bytes) => paseo_store::write_file_atomic(&change.icon, bytes)?,
        None => remove_icon(&change.icon),
    }
    record.custom_icon_revision.clone_from(&change.revision);
    record.updated_at = crate::state::now_rfc3339();

    if let Err(error) = paseo_store::write_json_atomic(&change.registry, &records) {
        // The registry did not take the revision, so nothing may point at the new bytes.
        if change.bytes.is_some() {
            let _ = fs::remove_file(&change.icon);
        }
        return Err(error);
    }
    Ok(())
}

/// Deletes a stored icon. A missing file is already the desired state.
fn remove_icon(path: &Path) {
    if let Err(error) = fs::remove_file(path) {
        if error.kind() != io::ErrorKind::NotFound {
            tracing::warn!(%error, path = %path.display(), "could not delete a project icon");
        }
    }
}

/// The registry, parsed. A missing or corrupt file is an error, never an empty registry: writing
/// over it would delete every project it holds.
fn read_registry(path: &Path) -> io::Result<Vec<Project>> {
    let raw = fs::read_to_string(path)?;
    serde_json::from_str(&raw).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// The stored bytes as an asset, when they are one of the accepted formats.
fn stored_icon(bytes: &[u8]) -> Option<ProjectIconAsset> {
    mime_of(bytes).map(|mime| ProjectIconAsset {
        data: STANDARD.encode(bytes),
        mime_type: mime.to_string(),
    })
}

/// The icon a directory already carries, by the same search and checks as the legacy request.
fn automatic_icon(root: &Path) -> Option<ProjectIcon> {
    find_icon(root).and_then(|path| read_icon(&path))
}

/// The same icon in the get/set wire shape.
fn asset_of(icon: ProjectIcon) -> ProjectIconAsset {
    ProjectIconAsset {
        data: icon.data,
        mime_type: icon.mime_type,
    }
}

/// The answer, with the icon when the workspace has a usable one.
fn answer(workspaces: &[Workspace], request: &ProjectIconRequest) -> ProjectIconResponse {
    let cwd = request.cwd.trim().to_string();
    let request_id = request.request_id.clone();
    let (icon, error) = match locate(workspaces, &cwd) {
        Ok(root) => (automatic_icon(&root), None),
        Err(error) => (None, Some(error)),
    };
    ProjectIconResponse {
        payload: ProjectIconPayload {
            cwd,
            icon,
            error,
            request_id,
        },
    }
}

/// The anchored workspace directory the search starts from.
fn locate(workspaces: &[Workspace], cwd: &str) -> Result<PathBuf, String> {
    if cwd.is_empty() {
        return Err(OUTSIDE.to_string());
    }
    anchor(workspaces, cwd)
        .map(|anchored| anchored.cwd)
        .map_err(|_| OUTSIDE.to_string())
}

/// Searches a workspace in upstream's order.
fn find_icon(root: &Path) -> Option<PathBuf> {
    for priority in PRIORITY_DIRS {
        let path = root.join(priority);
        if let Some(found) = search(&path, MAX_DEPTH - 1) {
            return Some(found);
        }
    }
    if let Some(found) = search_monorepo(root) {
        return Some(found);
    }
    find_in_dir(root)
}

/// Searches `packages/*` and `apps/*`, each in the priority order then at its root.
fn search_monorepo(root: &Path) -> Option<PathBuf> {
    for mono in MONOREPO_DIRS {
        let mut packages = subdirectories(&root.join(mono));
        packages.sort();
        for package in packages {
            for priority in PRIORITY_DIRS {
                if let Some(found) = search(&package.join(priority), MAX_DEPTH - 1) {
                    return Some(found);
                }
            }
            if let Some(found) = find_in_dir(&package) {
                return Some(found);
            }
        }
    }
    None
}

/// One directory, then its subdirectories while the depth lasts.
fn search(dir: &Path, remaining: usize) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    if let Some(found) = find_in_dir(dir) {
        return Some(found);
    }
    if remaining == 0 {
        return None;
    }
    let mut children = subdirectories(dir);
    children.sort();
    children
        .into_iter()
        .find_map(|child| search(&child, remaining - 1))
}

/// The first icon name in this directory, in pattern order.
fn find_in_dir(dir: &Path) -> Option<PathBuf> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    for pattern in ICON_PATTERNS {
        for name in &names {
            if !matches_pattern(name, pattern) {
                continue;
            }
            let path = dir.join(name);
            // A link is not followed: the workspace record does not cover what it points at.
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.is_file() {
                return Some(path);
            }
        }
    }
    None
}

/// The directories directly inside one, ignoring the ones upstream ignores.
fn subdirectories(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            !IGNORED_DIRS.contains(&name.as_ref())
        })
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect()
}

/// Whether a file name matches one pattern, where `*` stands for any run of characters.
fn matches_pattern(name: &str, pattern: &str) -> bool {
    match pattern.split_once('*') {
        Some((prefix, suffix)) => {
            name.len() >= prefix.len() + suffix.len()
                && name.starts_with(prefix)
                && name.ends_with(suffix)
        }
        None => name == pattern,
    }
}

/// Reads and validates one icon.
fn read_icon(path: &Path) -> Option<ProjectIcon> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_ICON_BYTES {
        return None;
    }
    let data = fs::read(path).ok()?;
    let (mime, bytes) = classify(&data, path);
    let (mime, bytes) = if mime == "image/x-icon" {
        match ico_png_frame(&bytes) {
            Some(frame) => ("image/png".to_string(), frame),
            None => (mime, bytes),
        }
    } else {
        (mime, bytes)
    };
    if !is_square(&bytes, &mime) {
        return None;
    }
    Some(ProjectIcon {
        data: STANDARD.encode(&bytes),
        mime_type: mime,
    })
}

/// The media type, from the magic bytes first and the extension second.
fn classify(data: &[u8], path: &Path) -> (String, Vec<u8>) {
    if let Some(mime) = mime_of(data) {
        return (mime.to_string(), data.to_vec());
    }
    let extension = path
        .extension()
        .map(|value| value.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let mime = match extension.as_str() {
        "ico" => "image/x-icon",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "application/octet-stream",
    };
    (mime.to_string(), data.to_vec())
}

/// The media type the magic bytes spell, when they spell one.
fn mime_of(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(&PNG_SIGNATURE) {
        return Some("image/png");
    }
    if data.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some("image/jpeg");
    }
    if data.len() >= 6 && &data[..3] == b"GIF" {
        return Some("image/gif");
    }
    if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if data.len() >= 6
        && data[0] == 0
        && data[1] == 0
        && data[2] == 1
        && data[3] == 0
        && u16::from_le_bytes([data[4], data[5]]) > 0
    {
        return Some("image/x-icon");
    }
    None
}

/// The largest PNG frame inside an ICO container, when one is there.
fn ico_png_frame(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 6 || data[0] != 0 || data[1] != 0 || data[2] != 1 || data[3] != 0 {
        return None;
    }
    let count = u16::from_le_bytes([data[4], data[5]]);
    let mut best: Option<(u16, Vec<u8>)> = None;
    for index in 0..usize::from(count) {
        let at = 6 + index * 16;
        if at + 16 > data.len() {
            break;
        }
        let width = if data[at] == 0 {
            256
        } else {
            u16::from(data[at])
        };
        let size = usize::try_from(u32::from_le_bytes([
            data[at + 8],
            data[at + 9],
            data[at + 10],
            data[at + 11],
        ]))
        .ok()?;
        let offset = usize::try_from(u32::from_le_bytes([
            data[at + 12],
            data[at + 13],
            data[at + 14],
            data[at + 15],
        ]))
        .ok()?;
        let Some(end) = offset.checked_add(size) else {
            continue;
        };
        if end > data.len() {
            continue;
        }
        let frame = &data[offset..end];
        if frame.starts_with(&PNG_SIGNATURE)
            && best
                .as_ref()
                .is_none_or(|(best_width, _)| width > *best_width)
        {
            best = Some((width, frame.to_vec()));
        }
    }
    best.map(|(_, frame)| frame)
}

/// Whether the image is square, which is all upstream asks of an icon.
fn is_square(data: &[u8], mime: &str) -> bool {
    let Some((width, height)) = dimensions(data, mime) else {
        return false;
    };
    width == height
}

/// The image's size, from its own header. `None` for a format outside the five, or for bytes
/// truncated before the size is known.
fn dimensions_of(data: &[u8]) -> Option<(u32, u32)> {
    match mime_of(data)? {
        "image/png" => png_dimensions(data),
        "image/jpeg" => jpeg_dimensions(data),
        "image/gif" => gif_dimensions(data),
        "image/webp" => webp_dimensions(data),
        "image/x-icon" => ico_dimensions(data),
        _ => None,
    }
}

/// An ICO's size is the width and height of its first directory entry.
fn ico_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 22 || data[0] != 0 || data[1] != 0 || data[2] != 1 || data[3] != 0 {
        return None;
    }
    Some((edge(data[6]), edge(data[7])))
}

/// An ICO dimension byte, where zero stands for 256.
fn edge(byte: u8) -> u32 {
    if byte == 0 {
        256
    } else {
        u32::from(byte)
    }
}

/// The image's size, for the formats whose header carries it.
fn dimensions(data: &[u8], mime: &str) -> Option<(u32, u32)> {
    match mime {
        "image/png" => png_dimensions(data),
        "image/jpeg" => jpeg_dimensions(data),
        "image/gif" => gif_dimensions(data),
        "image/webp" => webp_dimensions(data),
        // An ICO carries frames of its own sizes, and an SVG can be any shape: upstream trusts both.
        "image/x-icon" | "image/svg+xml" => Some((1, 1)),
        _ => None,
    }
}

/// A PNG's size is at bytes 16 and 20 of its IHDR chunk.
fn png_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 24 || !data.starts_with(&PNG_SIGNATURE) {
        return None;
    }
    Some((
        u32::from_be_bytes([data[16], data[17], data[18], data[19]]),
        u32::from_be_bytes([data[20], data[21], data[22], data[23]]),
    ))
}

/// A GIF's size is two little-endian words after its signature.
fn gif_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 10 || &data[..3] != b"GIF" {
        return None;
    }
    Some((
        u32::from(u16::from_le_bytes([data[6], data[7]])),
        u32::from(u16::from_le_bytes([data[8], data[9]])),
    ))
}

/// A JPEG's size sits in a start-of-frame marker.
fn jpeg_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 4 || data[0] != 0xff || data[1] != 0xd8 {
        return None;
    }
    let mut at = 2;
    while at + 8 < data.len() {
        if data[at] != 0xff {
            at += 1;
            continue;
        }
        let marker = data[at + 1];
        if (0xc0..=0xc2).contains(&marker) {
            let height = u16::from_be_bytes([data[at + 5], data[at + 6]]);
            let width = u16::from_be_bytes([data[at + 7], data[at + 8]]);
            return Some((u32::from(width), u32::from(height)));
        }
        let length = usize::from(u16::from_be_bytes([data[at + 2], data[at + 3]]));
        at += 2 + length;
    }
    None
}

/// A WEBP's size depends on whether its first chunk is lossy or lossless.
fn webp_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 30 || &data[..4] != b"RIFF" || &data[8..12] != b"WEBP" {
        return None;
    }
    match &data[12..16] {
        b"VP8 " => Some((
            u32::from(u16::from_le_bytes([data[26], data[27]]) & 0x3fff),
            u32::from(u16::from_le_bytes([data[28], data[29]]) & 0x3fff),
        )),
        b"VP8L" => {
            let bits = u32::from_le_bytes([data[21], data[22], data[23], data[24]]);
            Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glob_matches_only_its_own_shape() {
        assert!(matches_pattern("favicon-32.png", "favicon-*.png"));
        assert!(matches_pattern("favicon.png", "favicon.png"));
        assert!(!matches_pattern("favicon-32.png", "favicon.png"));
        assert!(!matches_pattern("xfavicon-32.png", "favicon-*.png"));
    }

    #[test]
    fn a_square_png_is_square_and_a_wide_one_is_not() {
        let mut square = PNG_SIGNATURE.to_vec();
        square.extend_from_slice(&[0, 0, 0, 13]);
        square.extend_from_slice(b"IHDR");
        square.extend_from_slice(&32_u32.to_be_bytes());
        square.extend_from_slice(&32_u32.to_be_bytes());
        assert!(is_square(&square, "image/png"));
        square[19] = 16;
        assert!(!is_square(&square, "image/png"));
    }

    #[test]
    fn an_unknown_format_is_never_square() {
        assert!(!is_square(b"plain text", "application/octet-stream"));
    }

    fn png_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut out = PNG_SIGNATURE.to_vec();
        out.extend_from_slice(&[0, 0, 0, 13]);
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        out
    }

    fn jpeg_bytes(width: u16, height: u16) -> Vec<u8> {
        let mut out = vec![0xff, 0xd8, 0xff, 0xc0, 0x00, 0x11, 0x08];
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&[0; 9]);
        out
    }

    fn gif_bytes(width: u16, height: u16) -> Vec<u8> {
        let mut out = b"GIF89a".to_vec();
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
        out
    }

    fn webp_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut out = vec![0; 30];
        out[..4].copy_from_slice(b"RIFF");
        out[8..12].copy_from_slice(b"WEBP");
        out[12..16].copy_from_slice(b"VP8L");
        let bits = (width - 1) | ((height - 1) << 14);
        out[21..25].copy_from_slice(&bits.to_le_bytes());
        out
    }

    fn ico_bytes(width: u8, height: u8) -> Vec<u8> {
        // A real ICO is a 6-byte header plus one 16-byte directory entry.
        let mut out = vec![0, 0, 1, 0, 1, 0];
        out.push(width);
        out.push(height);
        out.extend_from_slice(&[0; 14]);
        out
    }

    #[test]
    fn the_magic_bytes_name_each_accepted_format() {
        assert_eq!(mime_of(&png_bytes(16, 16)), Some("image/png"));
        assert_eq!(mime_of(&jpeg_bytes(16, 16)), Some("image/jpeg"));
        assert_eq!(mime_of(&gif_bytes(16, 16)), Some("image/gif"));
        assert_eq!(mime_of(&webp_bytes(16, 16)), Some("image/webp"));
        assert_eq!(mime_of(&ico_bytes(16, 16)), Some("image/x-icon"));
        assert_eq!(mime_of(b"plain text"), None);
    }

    #[test]
    fn each_format_reports_its_own_dimensions() {
        assert_eq!(dimensions_of(&png_bytes(16, 32)), Some((16, 32)));
        assert_eq!(dimensions_of(&jpeg_bytes(16, 32)), Some((16, 32)));
        assert_eq!(dimensions_of(&gif_bytes(16, 32)), Some((16, 32)));
        assert_eq!(dimensions_of(&webp_bytes(16, 32)), Some((16, 32)));
        assert_eq!(dimensions_of(&ico_bytes(16, 32)), Some((16, 32)));
        assert_eq!(dimensions_of(&ico_bytes(0, 0)), Some((256, 256)));
    }

    #[test]
    fn a_truncated_image_has_no_dimensions() {
        let png = png_bytes(16, 16);
        assert_eq!(dimensions_of(&png[..12]), None);
        assert_eq!(dimensions_of(&jpeg_bytes(16, 16)[..6]), None);
        assert_eq!(dimensions_of(b"GIF"), None);
        assert_eq!(dimensions_of(&webp_bytes(16, 16)[..20]), None);
        assert_eq!(dimensions_of(&ico_bytes(16, 16)[..10]), None);
    }

    #[test]
    fn validation_refuses_in_upstreams_order() {
        assert_eq!(validate_icon(&[]), Err(ICON_TOO_LARGE));
        assert_eq!(validate_icon(b"plain text"), Err(ICON_UNSUPPORTED));
        assert_eq!(validate_icon(&png_bytes(64, 32)), Err(ICON_NOT_SQUARE));
        assert_eq!(validate_icon(&png_bytes(2048, 2048)), Err(ICON_NOT_SQUARE));
        assert!(validate_icon(&png_bytes(1024, 1024)).is_ok());

        let mut oversized = png_bytes(16, 16);
        oversized.resize(MAX_CUSTOM_BYTES + 1, 0);
        assert_eq!(validate_icon(&oversized), Err(ICON_TOO_LARGE));
    }

    #[test]
    fn the_stored_icon_name_is_hex() {
        assert_eq!(hex(b"prj_1"), "70726a5f31");
    }
}
