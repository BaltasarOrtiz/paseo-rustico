//! The file explorer: browsing a workspace, reading and editing a file, and managing entries.
//!
//! Everything here changes or reveals the user's files on a client's say-so, so every path goes through
//! [`crate::files::confine`] first (a registered workspace, no absolute path, no `..`, no symlink out).
//! Anything that *changes* the filesystem is additionally refused inside `.git`: this daemon runs no
//! mutating git, and an explorer that could delete the repository would undo that guarantee from the side.
//! A failure is always the answer's own `error` field, never an `rpc_error`.

use std::io::Write;
use std::path::{Component, Path, PathBuf};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use paseo_model::workspace::Workspace;
use paseo_proto::explorer::{
    ContentEncoding, EntryKind, ExplorerDirectory, ExplorerEntry, ExplorerFile, ExplorerMode,
    FileEntryCreatePayload, FileEntryCreateRequest, FileEntryCreateResponse,
    FileEntryDeletePayload, FileEntryDeleteRequest, FileEntryDeleteResponse,
    FileEntryDuplicatePayload, FileEntryDuplicateRequest, FileEntryDuplicateResponse,
    FileEntryRenamePayload, FileEntryRenameRequest, FileEntryRenameResponse, FileExplorerPayload,
    FileExplorerRequest, FileExplorerResponse, FileWritePayload, FileWriteRequest,
    FileWriteResponse, FileWriteResult, WriteEncoding,
};
use paseo_proto::files::{FileKind, FileVersion};
use paseo_proto::session::{KnownMessage, SessionMessage};

use crate::files::{confine, display, image_mime, stamp, text_mime, Confined, MISSING};
use crate::state::DaemonState;

/// A file larger than this is not read inline.
const MAX_INLINE_BYTES: u64 = 8 * 1024 * 1024;
/// A file larger than this is not edited through the protocol.
const MAX_EDITABLE_BYTES: u64 = 1024 * 1024;
/// What every change inside `.git` is answered with.
const GIT_GUARD: &str = "The .git directory cannot be changed from the file explorer";

/// What a read of the filesystem produced.
pub enum Served {
    /// One JSON answer.
    Answer(SessionMessage),
    /// The binary frames of a read the client asked to receive as bytes.
    Frames(Vec<Vec<u8>>),
}

/// Answers one explorer request, or `None` when the message is not one.
pub async fn serve(state: &DaemonState, message: &SessionMessage) -> Option<Served> {
    let SessionMessage::Known(known) = message else {
        return None;
    };
    let workspaces = state.workspaces.read().await.clone();
    let known = known.clone();
    // The filesystem is blocking, and a large tree can take a while.
    tokio::task::spawn_blocking(move || answer(&workspaces, &known))
        .await
        .ok()
        .flatten()
}

fn answer(workspaces: &[Workspace], known: &KnownMessage) -> Option<Served> {
    if let KnownMessage::FileExplorerRequest(request) = known {
        // A client that can take bytes gets the file as frames; every refusal stays a JSON answer.
        if let Some(frames) = crate::transfer::read_frames(workspaces, request) {
            return Some(Served::Frames(frames));
        }
    }
    let message = match known {
        KnownMessage::FileExplorerRequest(request) => {
            KnownMessage::FileExplorerResponse(Box::new(explore(workspaces, request)))
        }
        KnownMessage::FileWriteRequest(request) => {
            KnownMessage::FileWriteResponse(Box::new(write(workspaces, request)))
        }
        KnownMessage::FileEntryCreateRequest(request) => {
            KnownMessage::FileEntryCreateResponse(create(workspaces, request))
        }
        KnownMessage::FileEntryRenameRequest(request) => {
            KnownMessage::FileEntryRenameResponse(rename(workspaces, request))
        }
        KnownMessage::FileEntryDuplicateRequest(request) => {
            KnownMessage::FileEntryDuplicateResponse(duplicate(workspaces, request))
        }
        KnownMessage::FileEntryDeleteRequest(request) => {
            KnownMessage::FileEntryDeleteResponse(delete(workspaces, request))
        }
        _ => return None,
    };
    Some(Served::Answer(SessionMessage::Known(message)))
}

// ------------------------------------------------------------------ shared

/// Whether a path has a `.git` component, which nothing that changes the filesystem may touch.
fn inside_git(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .any(|part| matches!(part, Component::Normal(name) if name == ".git"))
}

/// [`confine`], then the `.git` guard, for a request that changes something.
fn confine_for_change(workspaces: &[Workspace], cwd: &str, path: &str) -> Result<Confined, String> {
    let confined = confine(workspaces, cwd, path)?;
    if inside_git(&confined.root, &confined.lexical)
        || confined
            .real
            .as_ref()
            .is_some_and(|real| inside_git(&confined.root, real))
    {
        return Err(GIT_GUARD.to_string());
    }
    Ok(confined)
}

fn extension_of(path: &Path) -> String {
    path.extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

// ------------------------------------------------------------------ list and read

fn explore(workspaces: &[Workspace], request: &FileExplorerRequest) -> FileExplorerResponse {
    let path = request.path.clone().unwrap_or_else(|| ".".to_string());
    let outcome = match request.mode {
        ExplorerMode::List => {
            list(workspaces, &request.cwd, &path).map(|found| (Some(found), None))
        }
        ExplorerMode::File => read(workspaces, &request.cwd, &path, request.max_bytes)
            .map(|found| (None, Some(found))),
    };
    let (directory, file, error) = match outcome {
        Ok((directory, file)) => (directory, file, None),
        Err(error) => (None, None, Some(error)),
    };
    FileExplorerResponse {
        payload: FileExplorerPayload {
            cwd: request.cwd.clone(),
            path: directory
                .as_ref()
                .map_or(path, |found: &ExplorerDirectory| found.path.clone()),
            mode: request.mode,
            directory,
            file,
            error,
            request_id: request.request_id.clone(),
        },
    }
}

fn list(workspaces: &[Workspace], cwd: &str, path: &str) -> Result<ExplorerDirectory, String> {
    let confined = confine(workspaces, cwd, path)?;
    let real = confined.real.clone().ok_or_else(|| MISSING.to_string())?;
    if !real.is_dir() {
        return Err("Requested path is not a directory".to_string());
    }
    let mut entries = Vec::new();
    for item in std::fs::read_dir(&real).map_err(|error| error.to_string())? {
        let Ok(item) = item else { continue };
        let name = item.file_name().to_string_lossy().into_owned();
        // A dangling link, an unreadable entry or a link that leads out is skipped, not an error.
        let Ok(target) = std::fs::canonicalize(item.path()) else {
            continue;
        };
        if !target.starts_with(&confined.root) {
            continue;
        }
        let Ok(metadata) = std::fs::metadata(&target) else {
            continue;
        };
        let Some((modified_at, _)) = stamp(&metadata) else {
            continue;
        };
        entries.push(ExplorerEntry {
            path: display(&confined.root, &confined.lexical.join(&name)),
            name,
            kind: if metadata.is_dir() {
                EntryKind::Directory
            } else {
                EntryKind::File
            },
            size: metadata.len(),
            modified_at,
        });
    }
    // Newest first; the name breaks ties. RFC-3339 UTC with the same width compares as time.
    entries.sort_by(|left, right| {
        right
            .modified_at
            .cmp(&left.modified_at)
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });
    Ok(ExplorerDirectory {
        path: display(&confined.root, &confined.lexical),
        entries,
    })
}

fn read(
    workspaces: &[Workspace],
    cwd: &str,
    path: &str,
    max_bytes: Option<u64>,
) -> Result<ExplorerFile, String> {
    let confined = confine(workspaces, cwd, path)?;
    let real = confined.real.clone().ok_or_else(|| MISSING.to_string())?;
    let metadata = std::fs::metadata(&real).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("Requested path is not a file".to_string());
    }
    let limit = max_bytes.map_or(MAX_INLINE_BYTES, |max| max.min(MAX_INLINE_BYTES));
    if metadata.len() > limit {
        return Err("File is too large to display".to_string());
    }
    let (modified_at, revision) = stamp(&metadata)
        .ok_or_else(|| "The file's modification time cannot be read".to_string())?;
    let bytes = std::fs::read(&real).map_err(|error| error.to_string())?;
    let extension = extension_of(&real);
    let shown = display(&confined.root, &confined.lexical);

    let (kind, encoding, content, mime) = if let Some(mime) = image_mime(&extension) {
        (
            FileKind::Image,
            ContentEncoding::Base64,
            Some(STANDARD.encode(&bytes)),
            mime,
        )
    } else if bytes.contains(&0) || std::str::from_utf8(&bytes).is_err() {
        (
            FileKind::Binary,
            ContentEncoding::None,
            None,
            "application/octet-stream",
        )
    } else {
        (
            FileKind::Text,
            ContentEncoding::Utf8,
            Some(String::from_utf8_lossy(&bytes).into_owned()),
            text_mime(&extension),
        )
    };
    Ok(ExplorerFile {
        path: shown,
        kind,
        encoding,
        content,
        mime_type: Some(mime.to_string()),
        size: metadata.len(),
        modified_at,
        revision: Some(revision),
    })
}

// ------------------------------------------------------------------ write

fn write(workspaces: &[Workspace], request: &FileWriteRequest) -> FileWriteResponse {
    FileWriteResponse {
        payload: FileWritePayload {
            result: write_file(workspaces, request),
            request_id: request.request_id.clone(),
        },
    }
}

fn failed(error: impl std::fmt::Display) -> FileWriteResult {
    FileWriteResult::Error {
        error: error.to_string(),
    }
}

/// The version a conflict carries: what the file is now.
fn current_version(cwd: &str, path: &str, real: &Path) -> FileVersion {
    match std::fs::metadata(real) {
        Ok(metadata) => match stamp(&metadata) {
            Some((modified_at, revision)) => FileVersion::Ready {
                cwd: cwd.to_string(),
                path: path.to_string(),
                size: metadata.len(),
                modified_at,
                revision,
                kind: FileKind::Text,
                mime_type: "text/plain".to_string(),
            },
            None => FileVersion::Error {
                cwd: cwd.to_string(),
                path: path.to_string(),
                error: "The file's modification time cannot be read".to_string(),
            },
        },
        Err(_) => FileVersion::Missing {
            cwd: cwd.to_string(),
            path: path.to_string(),
        },
    }
}

/// Whether the file is still what the caller last saw. A revision, when sent, wins over the time.
fn matches_expectation(metadata: &std::fs::Metadata, request: &FileWriteRequest) -> bool {
    let Some((modified_at, revision)) = stamp(metadata) else {
        return false;
    };
    match &request.expected_revision {
        Some(expected) => *expected == revision,
        None => request.expected_modified_at == modified_at,
    }
}

fn write_file(workspaces: &[Workspace], request: &FileWriteRequest) -> FileWriteResult {
    let bytes = match request.content_encoding {
        Some(WriteEncoding::Base64) => match STANDARD.decode(request.content.as_bytes()) {
            Ok(bytes) => bytes,
            Err(_) => return failed("The content is not valid base64"),
        },
        _ => request.content.clone().into_bytes(),
    };
    if bytes.len() as u64 > MAX_EDITABLE_BYTES {
        return failed("File is too large to edit");
    }
    let confined = match confine_for_change(workspaces, &request.cwd, &request.path) {
        Ok(confined) => confined,
        Err(error) => return failed(error),
    };
    // Writing never creates a file: a path with nothing at it is a conflict the caller must resolve.
    let Some(real) = confined.real.clone() else {
        return FileWriteResult::Conflict {
            version: FileVersion::Missing {
                cwd: request.cwd.clone(),
                path: request.path.clone(),
            },
        };
    };
    let metadata = match std::fs::metadata(&real) {
        Ok(metadata) => metadata,
        Err(error) => return failed(error),
    };
    if !metadata.is_file() {
        return failed("Requested path is not a file");
    }
    if metadata.len() > MAX_EDITABLE_BYTES {
        return failed("File is too large to edit");
    }
    if !matches!(request.content_encoding, Some(WriteEncoding::Base64)) {
        let current = match std::fs::read(&real) {
            Ok(current) => current,
            Err(error) => return failed(error),
        };
        if current.contains(&0) || std::str::from_utf8(&current).is_err() {
            return failed("Binary files cannot be edited");
        }
    }
    if !matches_expectation(&metadata, request) {
        return FileWriteResult::Conflict {
            version: current_version(&request.cwd, &request.path, &real),
        };
    }
    replace_file(&real, &bytes, request)
}

/// Writes `bytes` to a temporary file beside `real` and renames it over the target, so a reader never
/// sees half a file. The expectation is checked once more just before the rename.
fn replace_file(real: &Path, bytes: &[u8], request: &FileWriteRequest) -> FileWriteResult {
    let Some(directory) = real.parent() else {
        return failed("The file has no directory");
    };
    let temporary = directory.join(format!(".paseo-{}.tmp", uuid::Uuid::new_v4()));
    let outcome = (|| -> Result<FileWriteResult, String> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|error| error.to_string())?;
        file.write_all(bytes).map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())?;
        drop(file);
        if let Ok(original) = std::fs::metadata(real) {
            // Keep the file's permissions: an edit must not turn an executable into a plain file.
            let _ = std::fs::set_permissions(&temporary, original.permissions());
        }
        let latest = std::fs::metadata(real).map_err(|error| error.to_string())?;
        if !matches_expectation(&latest, request) {
            return Ok(FileWriteResult::Conflict {
                version: current_version(&request.cwd, &request.path, real),
            });
        }
        std::fs::rename(&temporary, real).map_err(|error| error.to_string())?;
        let stats = std::fs::metadata(real).map_err(|error| error.to_string())?;
        let (modified_at, revision) = stamp(&stats)
            .ok_or_else(|| "The file's modification time cannot be read".to_string())?;
        Ok(FileWriteResult::Written {
            modified_at,
            size: stats.len(),
            revision: Some(revision),
        })
    })();
    // Whatever happened, no temporary file stays behind.
    let _ = std::fs::remove_file(&temporary);
    outcome.unwrap_or_else(failed)
}

// ------------------------------------------------------------------ entries

/// A name for a new or renamed entry, trimmed, or why it is refused.
fn valid_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() || name == "." || name == ".." {
        return Err("Invalid name".to_string());
    }
    if name.contains('/') || name.contains('\\') {
        return Err("Name cannot contain path separators".to_string());
    }
    Ok(name.to_string())
}

fn already_exists(name: &str) -> String {
    format!("\"{name}\" already exists")
}

fn io_message(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::NotFound => MISSING.to_string(),
        _ => error.to_string(),
    }
}

fn create(workspaces: &[Workspace], request: &FileEntryCreateRequest) -> FileEntryCreateResponse {
    let outcome = create_entry(workspaces, request);
    FileEntryCreateResponse {
        payload: FileEntryCreatePayload {
            cwd: request.cwd.clone(),
            parent_path: request.parent_path.clone(),
            success: outcome.is_ok(),
            path: outcome.as_ref().ok().cloned(),
            error: outcome.err(),
            request_id: request.request_id.clone(),
        },
    }
}

fn create_entry(
    workspaces: &[Workspace],
    request: &FileEntryCreateRequest,
) -> Result<String, String> {
    let name = valid_name(&request.name)?;
    let parent = confine_for_change(workspaces, &request.cwd, &request.parent_path)?;
    let real = parent.real.clone().ok_or_else(|| MISSING.to_string())?;
    if !real.is_dir() {
        return Err("Parent path is not a directory".to_string());
    }
    let target = real.join(&name);
    let created = match request.kind {
        EntryKind::Directory => std::fs::create_dir(&target),
        EntryKind::File => std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map(drop),
    };
    created.map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            already_exists(&name)
        } else {
            error.to_string()
        }
    })?;
    Ok(display(&parent.root, &parent.lexical.join(&name)))
}

fn rename(workspaces: &[Workspace], request: &FileEntryRenameRequest) -> FileEntryRenameResponse {
    let outcome = rename_entry(workspaces, request);
    FileEntryRenameResponse {
        payload: FileEntryRenamePayload {
            cwd: request.cwd.clone(),
            path: request.path.clone(),
            success: outcome.is_ok(),
            renamed_path: outcome.as_ref().ok().cloned(),
            error: outcome.err(),
            request_id: request.request_id.clone(),
        },
    }
}

/// The entry itself, and its parent directory, for an operation on the entry rather than its target.
fn entry_of(confined: &Confined, verb: &str) -> Result<(PathBuf, PathBuf), String> {
    if confined.lexical == confined.root {
        return Err(format!("Cannot {verb} the workspace root"));
    }
    let parent = confined
        .lexical
        .parent()
        .ok_or_else(|| MISSING.to_string())?
        .to_path_buf();
    Ok((confined.lexical.clone(), parent))
}

fn rename_entry(
    workspaces: &[Workspace],
    request: &FileEntryRenameRequest,
) -> Result<String, String> {
    let name = valid_name(&request.name)?;
    let confined = confine_for_change(workspaces, &request.cwd, &request.path)?;
    let (source, parent) = entry_of(&confined, "rename")?;
    std::fs::symlink_metadata(&source).map_err(|error| io_message(&error))?;
    let target = parent.join(&name);
    if target != source && std::fs::symlink_metadata(&target).is_ok() {
        // A case-only rename names the same entry, which is fine; anything else is a clash.
        let same = std::fs::canonicalize(&target).ok() == std::fs::canonicalize(&source).ok()
            && target.to_string_lossy().to_lowercase() == source.to_string_lossy().to_lowercase();
        if !same {
            return Err(already_exists(&name));
        }
    }
    // Upstream renames a tracked file with `git mv`; this daemon runs no mutating git, so git will see
    // a deletion and an untracked file until the user stages them.
    std::fs::rename(&source, &target).map_err(|error| io_message(&error))?;
    Ok(display(&confined.root, &target))
}

fn duplicate(
    workspaces: &[Workspace],
    request: &FileEntryDuplicateRequest,
) -> FileEntryDuplicateResponse {
    let outcome = duplicate_entry(workspaces, request);
    FileEntryDuplicateResponse {
        payload: FileEntryDuplicatePayload {
            cwd: request.cwd.clone(),
            path: request.path.clone(),
            success: outcome.is_ok(),
            duplicated_path: outcome.as_ref().ok().cloned(),
            error: outcome.err(),
            request_id: request.request_id.clone(),
        },
    }
}

fn duplicate_entry(
    workspaces: &[Workspace],
    request: &FileEntryDuplicateRequest,
) -> Result<String, String> {
    let confined = confine_for_change(workspaces, &request.cwd, &request.path)?;
    let (source, parent) = entry_of(&confined, "duplicate")?;
    let metadata = std::fs::symlink_metadata(&source).map_err(|error| io_message(&error))?;
    let name = source
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| MISSING.to_string())?;
    let (stem, extension) = if metadata.is_dir() {
        (name.clone(), String::new())
    } else {
        match Path::new(&name).extension() {
            Some(extension) => (
                Path::new(&name)
                    .file_stem()
                    .map_or_else(|| name.clone(), |stem| stem.to_string_lossy().into_owned()),
                format!(".{}", extension.to_string_lossy()),
            ),
            None => (name.clone(), String::new()),
        }
    };
    let mut copy = 1_u32;
    let target = loop {
        let suffix = if copy == 1 {
            " copy".to_string()
        } else {
            format!(" copy {copy}")
        };
        let candidate = parent.join(format!("{stem}{suffix}{extension}"));
        if std::fs::symlink_metadata(&candidate).is_err() {
            break candidate;
        }
        copy += 1;
    };
    if metadata.is_dir() {
        copy_tree(&source, &target)?;
    } else if metadata.file_type().is_symlink() {
        return Err("Cannot duplicate a symbolic link".to_string());
    } else {
        std::fs::copy(&source, &target).map_err(|error| io_message(&error))?;
    }
    Ok(display(&confined.root, &target))
}

/// Copies a directory tree, refusing one that holds a symbolic link rather than guessing what a copy of
/// the link should be: recreating one needs a privilege Windows does not always grant.
fn copy_tree(source: &Path, target: &Path) -> Result<(), String> {
    const LINKS: &str = "Cannot duplicate a folder that contains symbolic links";
    // The whole tree is checked first, so a refusal leaves no half copy behind.
    fn has_link(directory: &Path) -> std::io::Result<bool> {
        for item in std::fs::read_dir(directory)? {
            let item = item?;
            let kind = item.file_type()?;
            if kind.is_symlink() || (kind.is_dir() && has_link(&item.path())?) {
                return Ok(true);
            }
        }
        Ok(false)
    }
    fn copy(source: &Path, target: &Path) -> std::io::Result<()> {
        std::fs::create_dir(target)?;
        for item in std::fs::read_dir(source)? {
            let item = item?;
            let destination = target.join(item.file_name());
            if item.file_type()?.is_dir() {
                copy(&item.path(), &destination)?;
            } else {
                std::fs::copy(item.path(), destination)?;
            }
        }
        Ok(())
    }
    if has_link(source).map_err(|error| io_message(&error))? {
        return Err(LINKS.to_string());
    }
    copy(source, target).map_err(|error| {
        // Do not leave a partial copy behind.
        let _ = std::fs::remove_dir_all(target);
        io_message(&error)
    })
}

fn delete(workspaces: &[Workspace], request: &FileEntryDeleteRequest) -> FileEntryDeleteResponse {
    let outcome = delete_entry(workspaces, request);
    FileEntryDeleteResponse {
        payload: FileEntryDeletePayload {
            cwd: request.cwd.clone(),
            path: request.path.clone(),
            success: outcome.is_ok(),
            error: outcome.err(),
            request_id: request.request_id.clone(),
        },
    }
}

fn delete_entry(workspaces: &[Workspace], request: &FileEntryDeleteRequest) -> Result<(), String> {
    let confined = confine_for_change(workspaces, &request.cwd, &request.path)?;
    let (entry, _) = entry_of(&confined, "delete")?;
    // `symlink_metadata`, so a link is removed and never the thing it points at.
    let metadata = std::fs::symlink_metadata(&entry).map_err(|error| io_message(&error))?;
    let removed = if metadata.is_dir() {
        std::fs::remove_dir_all(&entry)
    } else {
        std::fs::remove_file(&entry).or_else(|error| {
            // A directory symlink on Windows is removed as a directory.
            if metadata.file_type().is_symlink() {
                std::fs::remove_dir(&entry)
            } else {
                Err(error)
            }
        })
    };
    removed.map_err(|error| io_message(&error))
}
