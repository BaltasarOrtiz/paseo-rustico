//! Downloads: the single-use tokens behind the HTTP route, and the address each one names.
//!
//! A token is a capability, not a session: the route that spends it accepts no other credential (upstream
//! exempts it from bearer auth too), so the token's lifetime and its single use are the whole guard. It is
//! spent when it is read, before its expiry is checked, so a replay never works even when the first spend
//! came too late.

use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use paseo_model::workspace::Workspace;
use paseo_proto::explorer::{ExplorerMode, FileExplorerRequest};
use paseo_proto::session::{KnownMessage, SessionMessage};
use paseo_proto::transfer::{
    FileDownloadTokenPayload, FileDownloadTokenRequest, FileDownloadTokenResponse,
};
use paseo_proto::transfer_frame::{self, Encoding, Frame, Metadata};

use crate::files::{confine, display, media_type, MISSING};
use crate::state::DaemonState;

/// Upstream's answer to a blank `cwd`.
const CWD_REQUIRED: &str = "cwd is required";
/// Upstream's answer to a path that names something other than a file.
const NOT_A_FILE: &str = "Requested path is not a file";
/// How long a token lives, upstream's default.
const TOKEN_TTL: Duration = Duration::from_secs(60);

/// A file a token has been issued for.
pub struct Download {
    /// The resolved target.
    pub path: PathBuf,
    /// The name offered to the browser.
    pub file_name: String,
    /// Its media type.
    pub mime_type: String,
}

/// The unspent download tokens.
pub struct DownloadTokens {
    ttl: Duration,
    entries: Mutex<HashMap<String, (Download, Instant)>>,
}

impl DownloadTokens {
    /// A store that keeps a token for upstream's default lifetime.
    #[must_use]
    pub fn new() -> Self {
        Self::with_ttl(TOKEN_TTL)
    }

    fn with_ttl(ttl: Duration) -> Self {
        Self {
            ttl,
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// Issues a token for a file.
    pub fn issue(&self, download: Download) -> String {
        let token = uuid::Uuid::new_v4().to_string();
        let expires_at = Instant::now() + self.ttl;
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(token.clone(), (download, expires_at));
        token
    }

    /// Spends a token, removing it whether or not it had already expired.
    pub fn consume(&self, token: &str) -> Option<Download> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (download, expires_at) = entries.remove(token)?;
        (Instant::now() < expires_at).then_some(download)
    }
}

impl Default for DownloadTokens {
    fn default() -> Self {
        Self::new()
    }
}

/// A download that passed confinement.
struct Located {
    /// The path relative to the workspace, normalized.
    path: String,
    /// Where it is.
    real: PathBuf,
    /// The name to save it under.
    file_name: String,
    /// Its media type.
    mime: String,
    /// Its size in bytes.
    size: u64,
}

/// Answers one `file_download_token_request`, or `None` when the message is not one.
pub async fn serve(state: &DaemonState, message: &SessionMessage) -> Option<SessionMessage> {
    let SessionMessage::Known(KnownMessage::FileDownloadTokenRequest(request)) = message else {
        return None;
    };
    let workspaces = state.workspaces.read().await.clone();
    let asked = request.clone();
    let located = tokio::task::spawn_blocking(move || locate(&workspaces, &asked))
        .await
        .ok()?;
    let payload = answer(state, request, located);
    Some(SessionMessage::Known(
        KnownMessage::FileDownloadTokenResponse(Box::new(FileDownloadTokenResponse { payload })),
    ))
}

/// The answer, with the token when the file can be downloaded.
fn answer(
    state: &DaemonState,
    request: &FileDownloadTokenRequest,
    located: Result<Located, String>,
) -> FileDownloadTokenPayload {
    let cwd = request.cwd.trim().to_string();
    let request_id = request.request_id.clone();
    match located {
        Ok(found) => {
            let token = state.downloads.issue(Download {
                path: found.real,
                file_name: found.file_name.clone(),
                mime_type: found.mime.clone(),
            });
            FileDownloadTokenPayload {
                cwd,
                path: found.path,
                token: Some(token),
                file_name: Some(found.file_name),
                mime_type: Some(found.mime),
                size: Some(found.size),
                error: None,
                request_id,
            }
        }
        Err(error) => FileDownloadTokenPayload {
            cwd,
            path: request.path.clone(),
            token: None,
            file_name: None,
            mime_type: None,
            size: None,
            error: Some(error),
            request_id,
        },
    }
}

/// Confines the path and reads what the token must remember about it.
fn locate(workspaces: &[Workspace], request: &FileDownloadTokenRequest) -> Result<Located, String> {
    let cwd = request.cwd.trim();
    if cwd.is_empty() {
        return Err(CWD_REQUIRED.to_string());
    }
    let confined = confine(workspaces, cwd, &request.path)?;
    let real = confined.real.clone().ok_or_else(|| MISSING.to_string())?;
    let metadata = std::fs::metadata(&real).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err(NOT_A_FILE.to_string());
    }
    let file_name = real
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| MISSING.to_string())?;
    Ok(Located {
        path: display(&confined.root, &confined.lexical),
        mime: media_type(&real),
        real,
        file_name,
        size: metadata.len(),
    })
}

/// The most a binary read may hold: the whole transfer is buffered before the socket writes it.
const MAX_BINARY_BYTES: u64 = 64 * 1024 * 1024;
/// How much one chunk carries.
const CHUNK_BYTES: usize = 256 * 1024;

/// The frames a `file_explorer_request` answers when the client can take binary, or `None` when it must be
/// answered inline.
///
/// The inline path also produces every refusal (a path outside the workspace, a non-file, a size over the
/// request's cap), so this returns `None` for those and lets that answer be the one the client sees.
pub(crate) fn read_frames(
    workspaces: &[Workspace],
    request: &FileExplorerRequest,
) -> Option<Vec<Vec<u8>>> {
    if request.mode != ExplorerMode::File || request.accept_binary != Some(true) {
        return None;
    }
    let confined = confine(
        workspaces,
        &request.cwd,
        request.path.as_deref().unwrap_or("."),
    )
    .ok()?;
    let real = confined.real.clone()?;
    let metadata = std::fs::metadata(&real).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let limit = request
        .max_bytes
        .unwrap_or(MAX_BINARY_BYTES)
        .min(MAX_BINARY_BYTES);
    if metadata.len() > limit {
        return None;
    }

    let (modified_at, revision) = crate::files::stamp(&metadata)?;
    let (kind, mime) = crate::files::classify(&real);
    let begin = Frame::Begin {
        request_id: request.request_id.clone(),
        metadata: Metadata {
            mime,
            size: metadata.len(),
            encoding: if matches!(kind, paseo_proto::files::FileKind::Text) {
                Encoding::Utf8
            } else {
                Encoding::Binary
            },
            modified_at,
            revision: Some(revision),
            file_name: None,
        },
    };
    let mut frames = vec![transfer_frame::encode(&begin).ok()?.to_vec()];
    let mut file = std::fs::File::open(&real).ok()?;
    let mut buffer = vec![0_u8; CHUNK_BYTES];
    loop {
        let taken = file.read(&mut buffer).ok()?;
        if taken == 0 {
            break;
        }
        let chunk = Frame::Chunk {
            request_id: request.request_id.clone(),
            payload: bytes::Bytes::copy_from_slice(&buffer[..taken]),
        };
        frames.push(transfer_frame::encode(&chunk).ok()?.to_vec());
    }
    let end = Frame::End {
        request_id: request.request_id.clone(),
    };
    frames.push(transfer_frame::encode(&end).ok()?.to_vec());
    Some(frames)
}

/// RFC 6266's attachment disposition for a download.
///
/// A name that is not plain ASCII also gets `filename*=UTF-8''...`, because browsers do not read raw
/// non-ASCII bytes in `filename`; a name with a percent escape gets it too, so browsers do not decode
/// the escape in `filename`. Non-printable characters become `?` so the header cannot be split.
#[must_use]
pub fn content_disposition(file_name: &str) -> String {
    let ascii: String = file_name
        .chars()
        .map(|ch| if (' '..='~').contains(&ch) { ch } else { '?' })
        .collect();
    let quoted = ascii.replace('\\', "\\\\").replace('"', "\\\"");
    let mut disposition = format!("attachment; filename=\"{quoted}\"");
    if ascii != file_name || has_percent_escape(file_name) {
        disposition.push_str("; filename*=UTF-8''");
        disposition.push_str(&encode_extended(file_name));
    }
    disposition
}

/// Whether a name holds a `%XX` escape, which a browser would otherwise decode.
fn has_percent_escape(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.windows(3).any(|window| {
        window[0] == b'%' && window[1].is_ascii_hexdigit() && window[2].is_ascii_hexdigit()
    })
}

/// `encodeURIComponent`, minus the characters upstream then escapes as well.
fn encode_extended(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for &byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' => {
                out.push(char::from(byte));
            }
            _ => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push('%');
                out.push(char::from(HEX[usize::from(byte >> 4)]));
                out.push(char::from(HEX[usize::from(byte & 0x0f)]));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_name_needs_only_the_quoted_form() {
        assert_eq!(
            content_disposition("report.txt"),
            "attachment; filename=\"report.txt\""
        );
    }

    #[test]
    fn a_name_with_quotes_or_a_backslash_is_escaped() {
        assert_eq!(
            content_disposition("a\"b\\c.txt"),
            "attachment; filename=\"a\\\"b\\\\c.txt\""
        );
    }

    #[test]
    fn a_non_ascii_name_adds_the_extended_form() {
        assert_eq!(
            content_disposition("informe año.txt"),
            "attachment; filename=\"informe a?o.txt\"; filename*=UTF-8''informe%20a%C3%B1o.txt"
        );
    }

    #[test]
    fn a_name_with_a_percent_escape_adds_the_extended_form() {
        assert_eq!(
            content_disposition("100%25.txt"),
            "attachment; filename=\"100%25.txt\"; filename*=UTF-8''100%2525.txt"
        );
    }

    #[test]
    fn a_token_is_spent_once() {
        let store = DownloadTokens::new();
        let token = store.issue(Download {
            path: PathBuf::from("/tmp/a.txt"),
            file_name: "a.txt".into(),
            mime_type: "text/plain".into(),
        });
        assert!(store.consume(&token).is_some());
        assert!(store.consume(&token).is_none());
    }

    #[test]
    fn an_expired_token_is_still_spent_and_refused() {
        let store = DownloadTokens::with_ttl(Duration::ZERO);
        let token = store.issue(Download {
            path: PathBuf::from("/tmp/a.txt"),
            file_name: "a.txt".into(),
            mime_type: "text/plain".into(),
        });
        assert!(store.consume(&token).is_none());
        assert!(store.consume(&token).is_none());
    }
}
