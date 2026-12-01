//! Provider image outputs, as timeline rows.
//!
//! Codex reports an image it viewed or generated as a thread item, and upstream renders those as an
//! assistant message holding a markdown image, never as a row kind of its own
//! (`codex-app-server-agent.ts:2174-2231`, `provider-image-output.ts:278-330`). This module is
//! the pure mapping: an item in, a timeline item out.

use paseo_proto::timeline::{TimelineItem, ToolCall, ToolCallStatus};
use serde_json::{json, Value};

/// The exact sentence upstream writes when a base64 payload has no file to point at
/// (`provider-image-output.ts:306-310`).
const OMITTED: &str =
    "Image output was omitted because it was not available as a file path or URL.";
/// The alt text upstream defaults to (`provider-image-output.ts:281`).
const ALT: &str = "Image";
/// The failure a generated image carries when the provider names none
/// (`codex-app-server-agent.ts:2162`).
const GENERATION_FAILED: &str = "Image generation failed";
/// The tool name a failed generation is reported under (`codex-app-server-agent.ts:2157`).
const GENERATION_TOOL: &str = "image_generation";
/// The hex digits of one escaped byte.
const HEX: &[u8; 16] = b"0123456789ABCDEF";

/// The bytes encodeURIComponent leaves alone: alphabetic, digit, and - _ . ! ~ * ' ( )
/// (`provider-image-output.ts:246-250` delegates the per-segment encoding to it).
const fn unescaped(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
        )
}

/// Maps one normalized Codex item onto an image row, or None for every other kind.
#[must_use]
pub fn row(item: &Value) -> Option<TimelineItem> {
    match item.get("type").and_then(Value::as_str)? {
        "imageView" => markdown_row(&Image {
            path: source_of(item, &["path"]),
            ..Image::default()
        }),
        "imageGeneration" => generation_row(item),
        _ => None,
    }
}

/// What an image output points at, as upstream reads it (`:2138-2170`).
#[derive(Default)]
struct Image {
    path: Option<String>,
    url: Option<String>,
    data: Option<String>,
}

/// One generated image: a failure is a tool call, anything else is markdown or the omitted text
/// (`codex-app-server-agent.ts:2156-2172`).
fn generation_row(item: &Value) -> Option<TimelineItem> {
    if item.get("status").and_then(Value::as_str) == Some("failed") {
        return failed_generation(item);
    }
    let mut image = image_from_result(item.get("result"));
    image.path = source_of(item, &["savedPath", "saved_path"]).or(image.path);
    markdown_row(&image)
}

/// A failed generation becomes the tool call upstream builds from its envelope
/// (`codex-app-server-agent.ts:2156-2161`, `tool-call-mapper.ts:1186-1219`).
fn failed_generation(item: &Value) -> Option<TimelineItem> {
    let call_id = source_of(item, &["id"])?;
    // The prompt key is always written, even when the provider named none
    // (`codex-app-server-agent.ts:2162-2166`).
    let input = json!({
        "prompt": source_of(item, &["revisedPrompt", "revised_prompt"]),
    });
    Some(TimelineItem::ToolCall(ToolCall {
        call_id,
        name: GENERATION_TOOL.to_string(),
        detail: json!({ "type": "unknown", "input": input, "output": null }),
        status: ToolCallStatus::Failed,
        error: Some(
            item.get("failure")
                .filter(|value| !value.is_null())
                .cloned()
                .unwrap_or_else(|| json!({ "message": GENERATION_FAILED })),
        ),
    }))
}

/// The image an `imageGeneration` result carries (`codex-app-server-agent.ts:2138-2170`).
fn image_from_result(result: Option<&Value>) -> Image {
    match result {
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if is_data_image(trimmed) || looks_like_base64(trimmed) {
                Image {
                    data: Some(trimmed.to_string()),
                    ..Image::default()
                }
            } else {
                Image {
                    url: Some(trimmed.to_string()),
                    ..Image::default()
                }
            }
        }
        Some(other) => Image {
            path: source_of(other, &["path", "savedPath", "saved_path"]),
            url: source_of(other, &["url"]),
            data: source_of(other, &["data"]),
        },
        None => Image::default(),
    }
}

/// The markdown row, or the omitted text when only raw bytes are available
/// (`provider-image-output.ts:278-330`).
fn markdown_row(image: &Image) -> Option<TimelineItem> {
    let source = image.path.clone().or_else(|| image.url.clone());
    if let Some(source) = source.as_deref().filter(|text| !is_data_image(text)) {
        return Some(TimelineItem::AssistantMessage {
            text: format!("\n\n![{}]({})\n\n", escape_alt(ALT), escape_source(source)),
            message_id: None,
        });
    }
    if image.data.is_some() || source.is_some() {
        return Some(TimelineItem::AssistantMessage {
            text: OMITTED.to_string(),
            message_id: None,
        });
    }
    None
}

/// The first non-empty string this object carries under one of the keys.
fn source_of(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// Whether this source is already inline image data (`provider-image-output.ts:231-233`).
fn is_data_image(source: &str) -> bool {
    source
        .trim()
        .to_ascii_lowercase()
        .starts_with("data:image/")
}

/// Whether this string is a base64 payload rather than a URL
/// (`codex-app-server-agent.ts:2141-2147`).
///
/// The length is measured before the padding comes off: upstream tests its whole trimmed string
/// against `^[A-Za-z0-9+/]+={0,2}$` and checks `length > 64` on that same string.
fn looks_like_base64(value: &str) -> bool {
    let trimmed = value.trim();
    let body = trimmed
        .strip_suffix("==")
        .or_else(|| trimmed.strip_suffix('='))
        .unwrap_or(trimmed);
    trimmed.len() > 64
        && !body.is_empty()
        && !body.contains('=')
        && body
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/')
}

/// Escapes the alt text (`provider-image-output.ts:238-240`).
fn escape_alt(value: &str) -> String {
    value.replace('\\', "\\\\").replace(']', "\\]")
}

/// Escapes the source, after turning a filesystem path into a file URI
/// (`provider-image-output.ts:270-278`).
fn escape_source(value: &str) -> String {
    markdown_source(value)
        .replace('\\', "\\\\")
        .replace(')', "\\)")
}

/// A path becomes a `file:` URI; anything else is left alone
/// (`provider-image-output.ts:270-276`).
fn markdown_source(value: &str) -> String {
    if let Some(uri) = windows_file_uri(value) {
        return uri;
    }
    if value.starts_with('/') {
        return format!("file://{}", encode_path(value));
    }
    value.to_string()
}

/// The Windows forms, including the extended-length prefix and UNC shares
/// (`provider-image-output.ts:244-264`).
fn windows_file_uri(value: &str) -> Option<String> {
    let network = value.starts_with("\\\\");
    let mut normalized = value.replace('\\', "/");
    let folded = normalized.to_ascii_lowercase();
    if folded.starts_with("//?/unc/") {
        normalized = format!("//{}", normalized.get(8..).unwrap_or_default());
    } else if is_extended_drive(&folded) {
        normalized = normalized.get(4..).unwrap_or_default().to_string();
    }
    if is_drive_path(&normalized) {
        // The drive is written raw and only the tail is encoded
        // (`provider-image-output.ts:258-260`).
        let tail = normalized.get(2..).unwrap_or_default();
        let drive = normalized.get(..2).unwrap_or_default();
        return Some(format!("file:///{drive}{}", encode_path(tail)));
    }
    if network && normalized.starts_with("//") {
        return Some(format!("file:{}", encode_path(&normalized)));
    }
    None
}

/// Whether this is the `C:/` head of a drive path.
fn is_drive_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'/'
}

/// Whether this is a `//?/C:/` extended-length drive path.
fn is_extended_drive(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 7
        && &bytes[..4] == b"//?/"
        && bytes[4].is_ascii_alphabetic()
        && bytes[5] == b':'
        && bytes[6] == b'/'
}

/// Encodes one path, segment by segment (`provider-image-output.ts:242-248`).
fn encode_path(value: &str) -> String {
    value
        .split('/')
        .map(encode_component)
        .collect::<Vec<_>>()
        .join("/")
}

/// encodeURIComponent's set, byte for byte (`provider-image-output.ts:246-250`).
fn encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if unescaped(byte) {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0F)]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(item: &Value) -> Option<String> {
        match row(item) {
            Some(TimelineItem::AssistantMessage { text, message_id }) => {
                assert_eq!(message_id, None, "an image row carries no message id");
                Some(text)
            }
            None => None,
            other => panic!("expected an assistant row, got {other:?}"),
        }
    }

    #[test]
    fn an_image_view_becomes_a_markdown_row() {
        assert_eq!(
            text_of(&json!({ "type": "imageView", "path": "/tmp/paseo image.png" })).as_deref(),
            Some("\n\n![Image](file:///tmp/paseo%20image.png)\n\n")
        );
    }

    #[test]
    fn a_windows_drive_path_becomes_a_file_uri() {
        assert_eq!(
            text_of(&json!({ "type": "imageView", "path": "C:\\Users\\Baltasar\\shot.png" }))
                .as_deref(),
            Some("\n\n![Image](file:///C:/Users/Baltasar/shot.png)\n\n")
        );
    }

    #[test]
    fn an_extended_length_prefix_is_stripped() {
        assert_eq!(
            text_of(&json!({ "type": "imageView", "path": "\\\\?\\C:\\a b\\x.png" })).as_deref(),
            Some("\n\n![Image](file:///C:/a%20b/x.png)\n\n")
        );
    }

    #[test]
    fn a_unc_path_becomes_a_file_uri() {
        assert_eq!(
            text_of(&json!({ "type": "imageView", "path": "\\\\server\\share\\a b.png" }))
                .as_deref(),
            Some("\n\n![Image](file://server/share/a%20b.png)\n\n")
        );
    }

    #[test]
    fn a_relative_path_is_kept_as_it_is() {
        assert_eq!(
            text_of(&json!({ "type": "imageView", "path": "shots/a-b.png" })).as_deref(),
            Some("\n\n![Image](shots/a-b.png)\n\n")
        );
    }

    #[test]
    fn a_closing_parenthesis_in_a_path_is_escaped() {
        assert_eq!(
            text_of(&json!({ "type": "imageView", "path": "/tmp/a)b.png" })).as_deref(),
            Some("\n\n![Image](file:///tmp/a\\)b.png)\n\n")
        );
    }

    #[test]
    fn a_generated_image_with_no_file_says_it_was_omitted() {
        assert_eq!(
            text_of(&json!({
                "type": "imageGeneration",
                "result": { "data": "iVBORw0KGgoAAAANSUhEUg==", "mimeType": "image/png" }
            }))
            .as_deref(),
            Some(OMITTED)
        );
    }

    #[test]
    fn a_generated_image_uses_its_saved_path() {
        assert_eq!(
            text_of(&json!({ "type": "imageGeneration", "savedPath": "/tmp/gen.png" })).as_deref(),
            Some("\n\n![Image](file:///tmp/gen.png)\n\n")
        );
    }

    #[test]
    fn a_failed_generation_becomes_a_tool_call() {
        let row = row(&json!({
            "type": "imageGeneration",
            "status": "failed",
            "id": "ig-1",
            "revisedPrompt": "a cat"
        }))
        .expect("a failed generation is a row");
        assert_eq!(
            row,
            TimelineItem::ToolCall(ToolCall {
                call_id: "ig-1".to_string(),
                name: "image_generation".to_string(),
                detail: json!({ "type": "unknown", "input": { "prompt": "a cat" }, "output": null }),
                status: ToolCallStatus::Failed,
                error: Some(json!({ "message": GENERATION_FAILED })),
            })
        );
    }

    #[test]
    fn a_failed_generation_without_a_prompt_still_carries_the_key() {
        let row = row(&json!({
            "type": "imageGeneration",
            "status": "failed",
            "id": "ig-2"
        }))
        .expect("a failed generation is a row");
        let TimelineItem::ToolCall(call) = row else {
            panic!("a failed generation is a tool call");
        };
        // Upstream writes the prompt field even when the provider named none
        // (`codex-app-server-agent.ts:2162-2166`).
        assert_eq!(
            call.detail,
            json!({ "type": "unknown", "input": { "prompt": null }, "output": null })
        );
    }

    #[test]
    fn base64_length_counts_the_padding_before_it_is_stripped() {
        let padded = format!("{}==", "A".repeat(64));
        assert!(
            looks_like_base64(&padded),
            "a payload longer than 64 bytes with padding is still data"
        );
        assert!(!looks_like_base64(&"A".repeat(64)));
        assert!(looks_like_base64(&"A".repeat(65)));
        assert!(!looks_like_base64("https://x.test/a.png"));
    }

    #[test]
    fn an_image_item_with_no_source_is_dropped() {
        assert_eq!(row(&json!({ "type": "imageView" })), None);
    }

    #[test]
    fn another_item_kind_is_not_an_image() {
        assert_eq!(row(&json!({ "type": "agentMessage", "text": "x" })), None);
    }

    #[test]
    fn the_encoder_matches_encode_uri_component() {
        assert_eq!(encode_component("a b"), "a%20b");
        assert_eq!(encode_component("A-z_0.9!~*'()"), "A-z_0.9!~*'()");
        assert_eq!(encode_component("100%"), "100%25");
        assert_eq!(encode_component("a/b"), "a%2Fb");
        assert_eq!(encode_component("ñ"), "%C3%B1");
    }

    #[test]
    fn a_posix_path_keeps_its_drive_less_scheme() {
        assert_eq!(markdown_source("/a b/c"), "file:///a%20b/c");
        assert_eq!(
            markdown_source("https://x.test/a.png"),
            "https://x.test/a.png"
        );
        assert_eq!(encode_path("/a b/c"), "/a%20b/c");
    }
}
