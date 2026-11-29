//! The project icon: a favicon the workspace already carries, served inline as base64.
//!
//! Upstream's search order is kept: the priority directories first, then each package of a monorepo, then
//! the root. The file is read only after it is found, and only when it passes the two upstream refusals — the
//! 32 KiB cap and the square-image rule. Two tightenings: the directory must anchor to a registered
//! workspace, and the scan never follows a symbolic link, so nothing outside the workspace is read.

use std::fs;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use paseo_model::workspace::Workspace;
use paseo_proto::session::{KnownMessage, SessionMessage};
use paseo_proto::transfer::{
    ProjectIcon, ProjectIconPayload, ProjectIconRequest, ProjectIconResponse,
};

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

/// Answers one `project_icon_request`, or `None` when the message is not one.
pub async fn serve(state: &DaemonState, message: &SessionMessage) -> Option<SessionMessage> {
    let SessionMessage::Known(KnownMessage::ProjectIconRequest(request)) = message else {
        return None;
    };
    let workspaces = state.workspaces.read().await.clone();
    let asked = request.clone();
    let answer = tokio::task::spawn_blocking(move || answer(&workspaces, &asked))
        .await
        .ok()?;
    Some(SessionMessage::Known(KnownMessage::ProjectIconResponse(
        Box::new(answer),
    )))
}

/// The answer, with the icon when the workspace has a usable one.
fn answer(workspaces: &[Workspace], request: &ProjectIconRequest) -> ProjectIconResponse {
    let cwd = request.cwd.trim().to_string();
    let request_id = request.request_id.clone();
    let (icon, error) = match locate(workspaces, &cwd) {
        Ok(root) => (find_icon(&root).and_then(|path| read_icon(&path)), None),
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
    if let Some(mime) = sniff(data) {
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
fn sniff(data: &[u8]) -> Option<&'static str> {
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
}
