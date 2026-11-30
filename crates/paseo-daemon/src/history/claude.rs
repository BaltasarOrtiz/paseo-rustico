//! Claude Code transcripts.
//!
//! Claude Code writes one JSON object per line to
//! `<configDir>/projects/<encoded cwd>/<sessionId>.jsonl`. Only conversation records are read;
//! the file also holds bookkeeping lines that carry no conversation.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use paseo_proto::timeline::{TimelineItem, TodoItem, ToolCall, ToolCallStatus};
use serde_json::{json, Map, Value};

/// A directory name longer than this is cut and given a hash suffix.
const MAX_PROJECT_DIR_LEN: usize = 200;

/// The directory name Claude Code derives from a working directory: every character outside
/// `[a-zA-Z0-9]` becomes `-`, and a long result is cut and made unique with a hash.
#[must_use]
pub fn project_dir_name(cwd: &str) -> String {
    let replaced: String = cwd
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect();
    // The cut counts UTF-16 units upstream; the replaced string is ASCII, so bytes match.
    if replaced.len() <= MAX_PROJECT_DIR_LEN {
        return replaced;
    }
    format!("{}-{}", &replaced[..MAX_PROJECT_DIR_LEN], hash_suffix(cwd))
}

/// The base-36 suffix added to a project directory name that had to be shortened: a 32-bit
/// rolling hash over the UTF-16 units of the original path.
#[must_use]
pub fn hash_suffix(path: &str) -> String {
    let mut hash: i32 = 0;
    for unit in path.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(i32::from(unit));
    }
    to_base36(hash.unsigned_abs())
}

fn to_base36(mut value: u32) -> String {
    if value == 0 {
        return "0".to_string();
    }
    let mut digits = Vec::new();
    while value > 0 {
        let digit = u8::try_from(value % 36).unwrap_or(0);
        digits.push(if digit < 10 {
            b'0' + digit
        } else {
            b'a' + digit - 10
        });
        value /= 36;
    }
    digits.reverse();
    String::from_utf8(digits).unwrap_or_default()
}

/// Where Claude Code keeps its state: `CLAUDE_CONFIG_DIR`, else `~/.claude`.
#[must_use]
pub fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|dir| !dir.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .filter(|home| !home.is_empty())?;
    Some(PathBuf::from(home).join(".claude"))
}

/// The transcript of one session: the file under the working directory's project directory, else
/// the first project directory that holds `<session_id>.jsonl`.
#[must_use]
pub fn transcript_path(config_dir: &Path, cwd: &str, session_id: &str) -> Option<PathBuf> {
    // A session id is a file stem; refuse anything that could leave the projects directory.
    if session_id.is_empty() || session_id.contains(['/', '\\']) || session_id.contains("..") {
        return None;
    }
    let projects = config_dir.join("projects");
    let file = format!("{session_id}.jsonl");

    let direct = projects.join(project_dir_name(cwd)).join(&file);
    if direct.is_file() {
        return Some(direct);
    }
    std::fs::read_dir(&projects)
        .ok()?
        .flatten()
        .map(|entry| entry.path().join(&file))
        .find(|candidate| candidate.is_file())
}

/// Converts a transcript into the flat conversation: `(timestamp, item)` in file order.
///
/// A record without a timestamp takes `fallback_timestamp`.
#[must_use]
pub fn convert_transcript(raw: &str, fallback_timestamp: &str) -> Vec<(String, TimelineItem)> {
    let mut converter = Converter {
        calls: HashMap::new(),
    };
    let mut rows = Vec::new();
    for line in raw.lines() {
        let Ok(Value::Object(record)) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if record.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let timestamp = record
            .get("timestamp")
            .and_then(Value::as_str)
            .filter(|stamp| !stamp.is_empty())
            .unwrap_or(fallback_timestamp)
            .to_string();
        let items = match record.get("type").and_then(Value::as_str) {
            Some("user") => converter.user(&record),
            Some("assistant") => converter.assistant(&record),
            Some("system") => convert_system(&record),
            _ => Vec::new(),
        };
        rows.extend(items.into_iter().map(|item| (timestamp.clone(), item)));
    }
    rows
}

/// What a `tool_use` told us, kept until its result arrives.
struct StartedCall {
    name: String,
    input: Value,
}

struct Converter {
    calls: HashMap<String, StartedCall>,
}

impl Converter {
    fn user(&mut self, record: &Map<String, Value>) -> Vec<TimelineItem> {
        if flag(record, "isCompactSummary") {
            return Vec::new();
        }
        let content = record
            .get("message")
            .and_then(|message| message.get("content"));
        let has_result = content.and_then(Value::as_array).is_some_and(|blocks| {
            blocks
                .iter()
                .any(|block| block_type(block) == "tool_result")
        });
        let synthetic = flag(record, "isSynthetic")
            || flag(record, "isMeta")
            || record
                .get("toolUseResult")
                .is_some_and(|value| !value.is_null());
        if synthetic && !has_result {
            return Vec::new();
        }

        let mut items = Vec::new();
        if let Some(text) = content.and_then(user_text) {
            items.push(TimelineItem::UserMessage {
                text,
                message_id: string_field(record, "uuid"),
                // The transcript knows nothing of the id the caller gave; the projection adds it.
                client_message_id: None,
            });
        }
        if let Some(blocks) = content.and_then(Value::as_array) {
            for block in blocks
                .iter()
                .filter(|block| block_type(block) == "tool_result")
            {
                if let Some(call) = self.settle(block) {
                    items.push(call);
                }
            }
        }
        items
    }

    fn assistant(&mut self, record: &Map<String, Value>) -> Vec<TimelineItem> {
        let Some(content) = record
            .get("message")
            .and_then(|message| message.get("content"))
        else {
            return Vec::new();
        };
        let blocks: Vec<Value> = match content {
            Value::String(text) => vec![json!({ "type": "text", "text": text })],
            Value::Array(blocks) => blocks.clone(),
            _ => return Vec::new(),
        };
        // A record that carries a tool block does not get a message id on its text.
        let tool_like = blocks
            .iter()
            .any(|block| block_type(block).to_lowercase().contains("tool"));
        let message_id = if tool_like {
            None
        } else {
            string_field(record, "uuid")
        };

        let mut snapshots = Vec::new();
        let mut items = Vec::new();
        for block in &blocks {
            match block_type(block) {
                "text" | "text_delta" => {
                    let text = block.get("text").and_then(Value::as_str).unwrap_or("");
                    if !text.trim().is_empty() && !is_noise(text.trim()) {
                        items.push(TimelineItem::AssistantMessage {
                            text: text.to_string(),
                            message_id: message_id.clone(),
                        });
                    }
                }
                "thinking" => {
                    let text = block.get("thinking").and_then(Value::as_str).unwrap_or("");
                    if !text.is_empty() {
                        items.push(TimelineItem::Reasoning {
                            text: text.to_string(),
                        });
                    }
                }
                "tool_use" | "server_tool_use" | "mcp_tool_use" => {
                    if let Some((snapshot, call)) = self.start(block) {
                        snapshots.extend(snapshot);
                        items.push(call);
                    }
                }
                _ => {}
            }
        }
        // The task snapshot leads the record's own items.
        snapshots.extend(items);
        snapshots
    }

    /// A `tool_use` block: a running call, plus a task snapshot for `TodoWrite`.
    fn start(&mut self, block: &Value) -> Option<(Option<TimelineItem>, TimelineItem)> {
        let call_id = block.get("id").and_then(Value::as_str)?.to_string();
        let name = block
            .get("name")
            .and_then(Value::as_str)?
            .trim()
            .to_string();
        let input = block.get("input").cloned().unwrap_or(Value::Null);

        let snapshot = if name == "TodoWrite" {
            todo_snapshot(&input)
        } else {
            None
        };
        let call = TimelineItem::ToolCall(ToolCall {
            call_id: call_id.clone(),
            detail: tool_detail(&name, &input, None),
            name: name.clone(),
            status: ToolCallStatus::Running,
            error: None,
        });
        self.calls.insert(call_id, StartedCall { name, input });
        Some((snapshot, call))
    }

    /// A `tool_result` block: the same call, settled.
    fn settle(&self, block: &Value) -> Option<TimelineItem> {
        let call_id = block
            .get("tool_use_id")
            .and_then(Value::as_str)?
            .to_string();
        let started = self.calls.get(&call_id);
        let name = started
            .map(|call| call.name.clone())
            .or_else(|| {
                block
                    .get("tool_name")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "tool".to_string());
        let input = started.map_or(Value::Null, |call| call.input.clone());
        let output = result_text(block.get("content"));
        let failed = block.get("is_error").and_then(Value::as_bool) == Some(true);

        Some(TimelineItem::ToolCall(ToolCall {
            call_id,
            detail: tool_detail(&name, &input, Some(&output)),
            name,
            status: if failed {
                ToolCallStatus::Failed
            } else {
                ToolCallStatus::Completed
            },
            error: failed.then(|| json!({ "message": output })),
        }))
    }
}

fn convert_system(record: &Map<String, Value>) -> Vec<TimelineItem> {
    if record.get("subtype").and_then(Value::as_str) != Some("compact_boundary") {
        return Vec::new();
    }
    let metadata = record
        .get("compactMetadata")
        .or_else(|| record.get("metadata"));
    let trigger = metadata
        .and_then(|meta| meta.get("trigger"))
        .and_then(Value::as_str);
    let trigger = if trigger == Some("manual") {
        "manual"
    } else {
        "auto"
    };
    vec![TimelineItem::Compaction {
        status: "completed".to_string(),
        trigger: Some(trigger.to_string()),
        pre_tokens: metadata
            .and_then(|meta| meta.get("preTokens"))
            .and_then(Value::as_u64),
        // Claude's transcript does not name a turn for a compaction.
        turn_id: None,
    }]
}

fn flag(record: &Map<String, Value>, key: &str) -> bool {
    record.get(key).and_then(Value::as_bool) == Some(true)
}

fn string_field(record: &Map<String, Value>, key: &str) -> Option<String> {
    record
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn block_type(block: &Value) -> &str {
    block.get("type").and_then(Value::as_str).unwrap_or("")
}

/// Text the user typed: a string, or the text of each block, joined with a blank line.
fn user_text(content: &Value) -> Option<String> {
    let parts: Vec<String> = match content {
        Value::String(text) => vec![text.clone()],
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| {
                block
                    .get("text")
                    .and_then(Value::as_str)
                    .or_else(|| block.get("input").and_then(Value::as_str))
                    .map(str::to_string)
            })
            .collect(),
        _ => return None,
    };
    let parts: Vec<String> = parts
        .iter()
        .map(|part| part.trim())
        .filter(|part| !part.is_empty() && !is_noise(part))
        .filter_map(normalize_prompt)
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n\n"))
    }
}

/// Text Claude Code injects that the user never typed and the app never shows.
fn is_noise(text: &str) -> bool {
    text == "No response requested."
        || (text.starts_with("[Request interrupted by user") && text.ends_with(']'))
        || (text.starts_with("<local-command-stdout>") && text.ends_with("</local-command-stdout>"))
}

/// A slash command is recorded as markup; the user typed `/name args`.
fn normalize_prompt(text: &str) -> Option<String> {
    if !text.contains("<command-message>") {
        return Some(text.to_string());
    }
    let name = tag(text, "command-name")?;
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let name = if name.starts_with('/') {
        name.to_string()
    } else {
        format!("/{name}")
    };
    let args = tag(text, "command-args").unwrap_or_default();
    let args = args.trim();
    Some(if args.is_empty() {
        name
    } else {
        format!("{name} {args}")
    })
}

fn tag(text: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&close)? + start;
    Some(text[start..end].to_string())
}

/// The text of a tool result: a string, or the joined text blocks, else the JSON itself.
fn result_text(content: Option<&Value>) -> String {
    match content {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) if blocks.iter().all(|block| block_type(block) == "text") => {
            blocks
                .iter()
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .collect()
        }
        Some(other) => other.to_string(),
    }
}

fn todo_snapshot(input: &Value) -> Option<TimelineItem> {
    let todos = input.get("todos")?.as_array()?;
    let items = todos
        .iter()
        .enumerate()
        .filter_map(|(index, todo)| {
            let text = ["subject", "content", "text"]
                .iter()
                .find_map(|key| todo.get(*key).and_then(Value::as_str))?
                .trim();
            if text.is_empty() {
                return None;
            }
            let status = todo
                .get("status")
                .and_then(Value::as_str)
                .filter(|status| ["pending", "in_progress", "completed"].contains(status))
                .unwrap_or("pending");
            Some(TodoItem {
                text: text.to_string(),
                completed: status == "completed",
                id: Some(
                    todo.get("id")
                        .and_then(Value::as_str)
                        .map_or_else(|| format!("legacy:{index}"), str::to_string),
                ),
                status: Some(status.to_string()),
                active_form: todo
                    .get("activeForm")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            })
        })
        .collect();
    Some(TimelineItem::Todo { items })
}

/// The `detail` of a tool call. A tool this daemon does not know, or one whose input lacks the
/// fields its detail requires, falls back to `unknown`, which always validates.
pub(crate) fn tool_detail(name: &str, input: &Value, output: Option<&str>) -> Value {
    let lower = name.to_lowercase();
    let text = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| input.get(*key).and_then(Value::as_str))
            .map(str::to_string)
    };
    let output = output.filter(|output| !output.is_empty());
    let mut detail = Map::new();

    let known = match lower.as_str() {
        "bash" | "shell" | "exec_command" => text(&["command", "cmd"]).map(|command| {
            detail.insert("type".into(), json!("shell"));
            detail.insert("command".into(), json!(command));
            if let Some(output) = output {
                detail.insert("output".into(), json!(output));
            }
        }),
        "read" | "read_file" | "view_file" => text(&["file_path", "path", "filePath"])
            .map(|file_path| read_detail(&mut detail, &file_path, input, output)),
        "write" | "write_file" | "create_file" => {
            text(&["file_path", "path", "filePath"]).map(|file_path| {
                detail.insert("type".into(), json!("write"));
                detail.insert("filePath".into(), json!(file_path));
                if let Some(content) = text(&["content"]) {
                    detail.insert("content".into(), json!(content));
                }
            })
        }
        "edit" | "multiedit" | "multi_edit" | "apply_patch" | "apply_diff"
        | "str_replace_editor" => text(&["file_path", "path", "filePath"]).map(|file_path| {
            detail.insert("type".into(), json!("edit"));
            detail.insert("filePath".into(), json!(file_path));
            if let Some(old) = text(&["old_string", "old_str"]) {
                detail.insert("oldString".into(), json!(old));
            }
            if let Some(new) = text(&["new_string", "new_str"]) {
                detail.insert("newString".into(), json!(new));
            }
            if let Some(diff) = text(&["patch", "diff"]) {
                detail.insert("unifiedDiff".into(), json!(diff));
            }
        }),
        "grep" | "glob" | "websearch" | "web_search" | "search" => text(&["query", "q", "pattern"])
            .map(|query| {
                detail.insert("type".into(), json!("search"));
                detail.insert("query".into(), json!(query));
                let tool = match lower.as_str() {
                    "grep" => Some("grep"),
                    "glob" => Some("glob"),
                    "websearch" | "web_search" => Some("web_search"),
                    _ => None,
                };
                if let Some(tool) = tool {
                    detail.insert("toolName".into(), json!(tool));
                }
                if let Some(output) = output {
                    detail.insert("content".into(), json!(output));
                }
            }),
        "webfetch" | "web_fetch" | "webfetchtool" | "web_fetch_tool" => text(&["url"]).map(|url| {
            detail.insert("type".into(), json!("fetch"));
            detail.insert("url".into(), json!(url));
            if let Some(prompt) = text(&["prompt"]) {
                detail.insert("prompt".into(), json!(prompt));
            }
            if let Some(output) = output {
                detail.insert("result".into(), json!(output));
            }
        }),
        "task" | "agent" => {
            detail.insert("type".into(), json!("sub_agent"));
            if let Some(kind) = text(&["subagent_type", "name"]) {
                detail.insert("subAgentType".into(), json!(kind));
            }
            if let Some(description) = text(&["description"]) {
                detail.insert("description".into(), json!(description));
            }
            detail.insert("log".into(), json!(""));
            detail.insert("actions".into(), json!([]));
            Some(())
        }
        _ => None,
    };

    if known.is_some() {
        return Value::Object(detail);
    }
    json!({
        "type": "unknown",
        "input": input,
        "output": output.map_or(Value::Null, |output| {
            serde_json::from_str(output).unwrap_or_else(|_| json!(output))
        })
    })
}

/// Fills `detail` for a file read, stripping the line-number gutter from what came back.
fn read_detail(
    detail: &mut Map<String, Value>,
    file_path: &str,
    input: &Value,
    output: Option<&str>,
) {
    detail.insert("type".into(), json!("read"));
    detail.insert("filePath".into(), json!(file_path));
    let mut offset = input.get("offset").and_then(Value::as_u64);
    if let Some(output) = output {
        let (content, first) = strip_line_numbers(output);
        detail.insert("content".into(), json!(content));
        offset = offset.or(first);
    }
    if let Some(offset) = offset {
        detail.insert("offset".into(), json!(offset));
    }
    if let Some(limit) = input.get("limit").and_then(Value::as_u64) {
        detail.insert("limit".into(), json!(limit));
    }
}

/// Removes the `cat -n` gutter (`   12→text`) from a file read, returning the first line number
/// it showed. Text that is not numbered on every non-empty line is left alone.
fn strip_line_numbers(output: &str) -> (String, Option<u64>) {
    let mut first = None;
    let mut stripped = Vec::new();
    for line in output.split('\n') {
        if line.trim().is_empty() {
            stripped.push(line.to_string());
            continue;
        }
        let trimmed = line.trim_start();
        let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
        let rest = &trimmed[digits..];
        let separator = rest.chars().next();
        if digits == 0 || !matches!(separator, Some('\u{2192}' | '\t')) {
            return (output.to_string(), None);
        }
        if first.is_none() {
            first = trimmed[..digits].parse().ok();
        }
        stripped.push(rest[separator.map_or(0, char::len_utf8)..].to_string());
    }
    (stripped.join("\n"), first)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn transcript(records: &[Value]) -> String {
        records
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn items(raw: &str) -> Vec<Value> {
        convert_transcript(raw, "2026-11-28T00:00:00Z")
            .into_iter()
            .map(|(_, item)| serde_json::to_value(item).expect("an item serializes"))
            .collect()
    }

    fn user(uuid: &str, content: &Value, extra: &Value) -> Value {
        let mut record = json!({
            "type": "user",
            "uuid": uuid,
            "isSidechain": false,
            "timestamp": "2026-11-25T02:15:19.740Z",
            "message": { "role": "user", "content": content }
        });
        merge(&mut record, extra);
        record
    }

    fn assistant(uuid: &str, content: &Value) -> Value {
        json!({
            "type": "assistant",
            "uuid": uuid,
            "isSidechain": false,
            "timestamp": "2026-11-25T02:15:26.566Z",
            "message": { "role": "assistant", "content": content }
        })
    }

    fn merge(base: &mut Value, extra: &Value) {
        if let (Some(base), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                base.insert(key.clone(), value.clone());
            }
        }
    }

    #[test]
    fn the_project_directory_replaces_every_non_alphanumeric_character() {
        assert_eq!(
            project_dir_name("H:\\GitHub Projects\\aryux"),
            "H--GitHub-Projects-aryux"
        );
        assert_eq!(project_dir_name("/home/a.b_c/d"), "-home-a-b-c-d");
    }

    #[test]
    fn a_long_project_directory_is_cut_and_hashed() {
        let cwd = format!("/{}", "a".repeat(250));
        let name = project_dir_name(&cwd);
        assert!(name.starts_with('-'), "name = {name}");
        assert_eq!(&name[..200], &format!("-{}", "a".repeat(199)));
        assert_eq!(&name[200..201], "-");
        assert_eq!(&name[201..], hash_suffix(&cwd));
        assert_eq!(hash_suffix("a"), "2p");
    }

    #[test]
    fn user_and_assistant_text_become_messages_with_the_record_uuid() {
        let raw = transcript(&[
            user(
                "u1",
                &json!([{ "type": "text", "text": "  hello  " }]),
                &json!({}),
            ),
            assistant(
                "a1",
                &json!([
                    { "type": "thinking", "thinking": "hmm", "signature": "x" },
                    { "type": "text", "text": "hi there" }
                ]),
            ),
        ]);

        assert_eq!(
            items(&raw),
            vec![
                json!({ "type": "user_message", "text": "hello", "messageId": "u1" }),
                json!({ "type": "reasoning", "text": "hmm" }),
                json!({ "type": "assistant_message", "text": "hi there", "messageId": "a1" }),
            ]
        );
    }

    #[test]
    fn a_record_timestamp_is_kept_and_a_missing_one_takes_the_fallback() {
        let mut bare = assistant("a2", &json!([{ "type": "text", "text": "x" }]));
        bare.as_object_mut().expect("object").remove("timestamp");
        let raw = transcript(&[
            assistant("a1", &json!([{ "type": "text", "text": "x" }])),
            bare,
        ]);

        let stamps: Vec<String> = convert_transcript(&raw, "2026-11-28T00:00:00Z")
            .into_iter()
            .map(|(timestamp, _)| timestamp)
            .collect();
        assert_eq!(
            stamps,
            vec!["2026-11-25T02:15:26.566Z", "2026-11-28T00:00:00Z"]
        );
    }

    #[test]
    fn bookkeeping_sidechain_and_invalid_lines_are_ignored() {
        let mut sidechain = assistant("a9", &json!([{ "type": "text", "text": "side" }]));
        merge(&mut sidechain, &json!({ "isSidechain": true }));
        let raw = [
            json!({ "type": "queue-operation", "operation": "enqueue" }).to_string(),
            json!({ "type": "attachment", "attachment": {} }).to_string(),
            json!({ "type": "file-history-snapshot" }).to_string(),
            "not json at all".to_string(),
            sidechain.to_string(),
            assistant("a1", &json!([{ "type": "text", "text": "kept" }])).to_string(),
        ]
        .join("\n");

        assert_eq!(
            items(&raw),
            vec![json!({ "type": "assistant_message", "text": "kept", "messageId": "a1" })]
        );
    }

    #[test]
    fn injected_and_noise_user_text_is_dropped() {
        let raw = transcript(&[
            user(
                "u1",
                &json!([{ "type": "text", "text": "caveat" }]),
                &json!({ "isMeta": true }),
            ),
            user("u2", &json!("[Request interrupted by user]"), &json!({})),
            user("u3", &json!("No response requested."), &json!({})),
            user(
                "u4",
                &json!("<local-command-stdout>done</local-command-stdout>"),
                &json!({}),
            ),
            user("u5", &json!("real question"), &json!({})),
        ]);

        assert_eq!(
            items(&raw),
            vec![json!({ "type": "user_message", "text": "real question", "messageId": "u5" })]
        );
    }

    #[test]
    fn a_slash_command_is_shown_as_the_command_the_user_typed() {
        let raw = transcript(&[
            user(
                "u1",
                &json!("<command-message>x</command-message><command-name>/review</command-name><command-args>src</command-args>"),
                &json!({}),
            ),
            user(
                "u2",
                &json!("<command-message>x</command-message><command-name>clear</command-name><command-args></command-args>"),
                &json!({}),
            ),
        ]);

        assert_eq!(
            items(&raw),
            vec![
                json!({ "type": "user_message", "text": "/review src", "messageId": "u1" }),
                json!({ "type": "user_message", "text": "/clear", "messageId": "u2" }),
            ]
        );
    }

    #[test]
    fn a_tool_use_and_its_result_share_a_call_id_and_the_detail_follows_the_tool() {
        let raw = transcript(&[
            assistant(
                "a1",
                &json!([
                    { "type": "text", "text": "running it" },
                    { "type": "tool_use", "id": "t1", "name": "Bash",
                      "input": { "command": "git status" } }
                ]),
            ),
            user(
                "u2",
                &json!([{ "type": "tool_result", "tool_use_id": "t1", "content": "clean" }]),
                &json!({ "toolUseResult": { "stdout": "clean" } }),
            ),
        ]);

        assert_eq!(
            items(&raw),
            vec![
                // A record with a tool block carries no message id on its text.
                json!({ "type": "assistant_message", "text": "running it" }),
                json!({
                    "type": "tool_call", "callId": "t1", "name": "Bash", "status": "running",
                    "error": null,
                    "detail": { "type": "shell", "command": "git status" }
                }),
                json!({
                    "type": "tool_call", "callId": "t1", "name": "Bash", "status": "completed",
                    "error": null,
                    "detail": { "type": "shell", "command": "git status", "output": "clean" }
                }),
            ]
        );
    }

    #[test]
    fn a_tool_result_flagged_as_an_error_fails_the_call() {
        let raw = transcript(&[
            assistant(
                "a1",
                &json!([{ "type": "tool_use", "id": "t1", "name": "Bash",
                          "input": { "command": "false" } }]),
            ),
            user(
                "u2",
                &json!([{ "type": "tool_result", "tool_use_id": "t1", "is_error": true,
                          "content": [{ "type": "text", "text": "exit 1" }] }]),
                &json!({}),
            ),
        ]);

        let rows = items(&raw);
        assert_eq!(rows[1]["status"], "failed");
        assert!(rows[1]["error"].is_object(), "row = {}", rows[1]);
        assert_eq!(rows[1]["detail"]["output"], "exit 1");
    }

    #[test]
    fn file_tools_search_tools_and_unknown_tools_map_to_their_details() {
        let raw = transcript(&[
            assistant(
                "a1",
                &json!([
                    { "type": "tool_use", "id": "r", "name": "Read",
                      "input": { "file_path": "/a.rs", "limit": 3 } },
                    { "type": "tool_use", "id": "w", "name": "Write",
                      "input": { "file_path": "/b.rs", "content": "fn b() {}" } },
                    { "type": "tool_use", "id": "e", "name": "Edit",
                      "input": { "file_path": "/c.rs", "old_string": "x", "new_string": "y" } },
                    { "type": "tool_use", "id": "g", "name": "Grep",
                      "input": { "pattern": "todo" } },
                    { "type": "tool_use", "id": "f", "name": "WebFetch",
                      "input": { "url": "https://e.test", "prompt": "summarize" } },
                    { "type": "tool_use", "id": "s", "name": "Task",
                      "input": { "subagent_type": "Explore", "description": "map it" } },
                    { "type": "tool_use", "id": "m", "name": "mcp__x__y", "input": { "k": 1 } }
                ]),
            ),
            user(
                "u2",
                &json!([
                    { "type": "tool_result", "tool_use_id": "r",
                      "content": "     7\u{2192}alpha\n     8\u{2192}beta" },
                    { "type": "tool_result", "tool_use_id": "m", "content": "{\"ok\":true}" }
                ]),
                &json!({}),
            ),
        ]);

        let rows = items(&raw);
        let detail = |index: usize| rows[index]["detail"].clone();
        assert_eq!(
            detail(0),
            json!({ "type": "read", "filePath": "/a.rs", "limit": 3 })
        );
        assert_eq!(
            detail(1),
            json!({ "type": "write", "filePath": "/b.rs", "content": "fn b() {}" })
        );
        assert_eq!(
            detail(2),
            json!({ "type": "edit", "filePath": "/c.rs", "oldString": "x", "newString": "y" })
        );
        assert_eq!(
            detail(3),
            json!({ "type": "search", "query": "todo", "toolName": "grep" })
        );
        assert_eq!(
            detail(4),
            json!({ "type": "fetch", "url": "https://e.test", "prompt": "summarize" })
        );
        assert_eq!(
            detail(5),
            json!({ "type": "sub_agent", "subAgentType": "Explore", "description": "map it",
                    "log": "", "actions": [] })
        );
        assert_eq!(
            detail(6),
            json!({ "type": "unknown", "input": { "k": 1 }, "output": null })
        );
        // The settled read strips the `cat -n` gutter and keeps where it started.
        assert_eq!(
            rows[7]["detail"],
            json!({ "type": "read", "filePath": "/a.rs", "limit": 3, "offset": 7,
                    "content": "alpha\nbeta" })
        );
        assert_eq!(
            rows[8]["detail"],
            json!({ "type": "unknown", "input": { "k": 1 }, "output": { "ok": true } })
        );
    }

    #[test]
    fn a_todo_write_adds_a_task_snapshot_before_the_records_other_items() {
        let raw = transcript(&[assistant(
            "a1",
            &json!([
                { "type": "text", "text": "planning" },
                { "type": "tool_use", "id": "t1", "name": "TodoWrite", "input": { "todos": [
                    { "content": "write tests", "status": "completed", "activeForm": "Writing tests" },
                    { "content": "ship it" }
                ] } }
            ]),
        )]);

        let rows = items(&raw);
        assert_eq!(
            rows[0],
            json!({ "type": "todo", "items": [
                { "text": "write tests", "completed": true, "id": "legacy:0",
                  "status": "completed", "activeForm": "Writing tests" },
                { "text": "ship it", "completed": false, "id": "legacy:1", "status": "pending" }
            ] })
        );
        assert_eq!(rows[1]["type"], "assistant_message");
        assert_eq!(rows[2]["type"], "tool_call");
    }

    #[test]
    fn a_compact_boundary_becomes_a_completed_compaction() {
        let raw = transcript(&[json!({
            "type": "system", "subtype": "compact_boundary", "uuid": "c1",
            "timestamp": "2026-11-25T03:00:00.000Z",
            "compactMetadata": { "trigger": "manual", "preTokens": 12345 }
        })]);

        assert_eq!(
            items(&raw),
            vec![
                json!({ "type": "compaction", "status": "completed", "trigger": "manual",
                         "preTokens": 12345 })
            ]
        );
    }
}
