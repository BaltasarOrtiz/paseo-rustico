//! Live projected timeline view.

use rune::{El, col, hairline, row, text};
use rune_kit::{Button, Collapsible, Kit, Markdown};
use serde_json::Value;

use super::shell::ShellState;
use super::theme;
use crate::state::{AgentTimelineState, StreamingHead, TimelineRow, TimelineRowKind};

/// Key of the scrollable timeline body.
pub const TIMELINE_KEY: &str = "paseo_timeline";
/// Key of the centered conversation column inside the timeline.
pub const TIMELINE_COLUMN_KEY: &str = "paseo_timeline_column";
/// Key of the streaming head block.
pub const TIMELINE_HEAD_KEY: &str = "paseo_timeline_head";
/// Key of the empty/loading placeholder.
pub const TIMELINE_PLACEHOLDER_KEY: &str = "paseo_timeline_placeholder";
/// Key of the timeline error banner.
pub const TIMELINE_ERROR_KEY: &str = "paseo_timeline_error";
/// Key of the "Load older" pagination button.
pub const LOAD_OLDER_KEY: &str = "paseo_load_older";
/// Key of the pending-permission banner.
pub const PERMISSION_BANNER_KEY: &str = "paseo_permission_banner";

/// Key of one committed timeline row.
pub fn row_key(id: &str) -> String {
    format!("paseo_row_{id}")
}

/// Key of the expanded body of one reasoning row.
pub fn reasoning_body_key(id: &str) -> String {
    format!("paseo_reasoning_body_{id}")
}

/// Builds the scrollable projected timeline for the selected agent.
pub fn timeline(state: &ShellState, kit: &Kit) -> El {
    let mut column = col()
        .key(TIMELINE_COLUMN_KEY)
        .w_full()
        .max_w(820.0)
        .gap(12.0)
        .padding(16.0);
    let Some(agent_id) = state.app.selected_agent_id.as_deref() else {
        return scroll(column.child(placeholder("Select an agent to read its timeline.", kit)));
    };
    if let Some(entry) = state.app.agents.get(agent_id)
        && !entry.agent.pending_permissions.is_empty()
    {
        column = column.child(permission_banner(kit));
    }
    let Some(state_timeline) = state.app.timelines.get(agent_id) else {
        return scroll(column.child(placeholder("Loading timeline…", kit)));
    };
    scroll(body_children(column, state_timeline, kit, state))
}

fn scroll(column: El) -> El {
    col()
        .key(TIMELINE_KEY)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .items_center()
        .scroll(rune::ScrollSpec::stick_bottom())
        .child(column)
}

fn permission_banner(kit: &Kit) -> El {
    row()
        .key(PERMISSION_BANNER_KEY)
        .w_full()
        .padding(8.0)
        .radius(kit.radius.sm)
        .fill(kit.c.warning.bg)
        .child(
            text("This agent is waiting on a permission decision.")
                .font(kit.ty.small_medium)
                .color(kit.c.warning.fg),
        )
}

fn body_children(
    body: El,
    state_timeline: &AgentTimelineState,
    kit: &Kit,
    shell: &ShellState,
) -> El {
    let mut body = body;
    if let Some(error) = &state_timeline.error {
        body = body.child(
            text(error.as_str())
                .key(TIMELINE_ERROR_KEY)
                .font(kit.ty.small)
                .color(kit.c.danger.fg),
        );
    }
    if state_timeline.tail.is_empty() && state_timeline.head.is_none() {
        let label = if state_timeline.loading_initial {
            "Loading timeline…"
        } else {
            "No messages yet."
        };
        return body.child(placeholder(label, kit));
    }
    if state_timeline.has_older {
        body = body.child(
            Button::new("Load older")
                .on_press(|state: &mut ShellState| state.load_older())
                .build(kit)
                .key(LOAD_OLDER_KEY),
        );
    }
    if state_timeline.loading_older {
        body = body.child(
            text("Loading older messages…")
                .key("paseo_loading_older")
                .font(kit.ty.small)
                .color(kit.c.text_faint),
        );
    }
    for row_model in &state_timeline.tail {
        body = body.child(tail_row(row_model, kit, shell));
    }
    if let Some(head) = &state_timeline.head {
        body = body.child(head_row(head, kit));
    }
    body
}

fn placeholder(label: &str, kit: &Kit) -> El {
    text(label.to_string())
        .key(TIMELINE_PLACEHOLDER_KEY)
        .font(kit.ty.small)
        .color(kit.c.text_faint)
}

fn tail_row(row_model: &TimelineRow, kit: &Kit, shell: &ShellState) -> El {
    let key = row_key(&row_model.id);
    match &row_model.kind {
        TimelineRowKind::UserMessage { text: body, .. } => user_message(body, kit).key(key),
        TimelineRowKind::AssistantMessage { text: body, .. } => {
            Markdown::new(body.clone()).build(kit).key(key).w_full()
        }
        TimelineRowKind::Reasoning { text: body } => reasoning_block(
            body,
            &row_model.id,
            key,
            kit,
            shell.reasoning_open.contains(&row_model.id),
        ),
        TimelineRowKind::ToolCall {
            name,
            status,
            detail,
            error,
            ..
        } => tool_card(name, status, detail, error.as_ref(), kit).key(key),
        TimelineRowKind::Todo { items } => todo_card(items, kit).key(key),
        TimelineRowKind::Notification { level, message } => {
            notification_banner(level, message, kit).key(key)
        }
        TimelineRowKind::Compaction { trigger, .. } => {
            compaction_divider(trigger.as_deref(), kit).key(key)
        }
    }
}

fn user_message(body: &str, kit: &Kit) -> El {
    row().w_full().justify_end().child(
        col()
            .max_w(560.0)
            .padding(10.0)
            .radius(kit.radius.md)
            .fill(kit.c.layer_03)
            .child(
                text(body.to_string())
                    .font(kit.ty.body)
                    .color(kit.c.text_base)
                    .wrap(),
            ),
    )
}

fn reasoning_block(body: &str, id: &str, key: String, kit: &Kit, open: bool) -> El {
    let block_key = key.clone();
    Collapsible::new("Reasoning", open)
        .ghost()
        .on_toggle(move |state: &mut ShellState| state.toggle_reasoning(&block_key))
        .child(
            text(body.to_string())
                .key(reasoning_body_key(id))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap(),
        )
        .build(kit)
        .key(key)
}

fn tool_card(name: &str, status: &str, detail: &Value, error: Option<&Value>, kit: &Kit) -> El {
    let mut card = col()
        .w_full()
        .gap(4.0)
        .padding(10.0)
        .radius(kit.radius.sm)
        .fill(kit.c.layer_02)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(
                    text(name.to_string())
                        .font(theme::mono(kit))
                        .color(kit.c.text_base),
                )
                .child(
                    text(status.to_string())
                        .font(kit.ty.small)
                        .color(match status {
                            "failed" | "canceled" => kit.c.danger.fg,
                            "running" => kit.c.info.fg,
                            _ => kit.c.text_faint,
                        }),
                ),
        );
    if let Some(summary) = tool_detail(detail) {
        card = card.child(
            text(summary)
                .font(kit.ty.small)
                .color(kit.c.text_faint)
                .max_lines(2),
        );
    } else {
        card = card.child(
            text(format!("tool call {status}"))
                .font(kit.ty.small)
                .color(kit.c.text_faint),
        );
    }
    if let Some(error) = error {
        card = card.child(
            text(error_summary(error))
                .font(kit.ty.small)
                .color(kit.c.danger.fg)
                .max_lines(2),
        );
    }
    card
}

fn todo_card(items: &[paseo_proto::timeline::TodoItem], kit: &Kit) -> El {
    let mut card = col()
        .w_full()
        .gap(4.0)
        .padding(10.0)
        .radius(kit.radius.sm)
        .fill(kit.c.layer_02);
    for item in items {
        let done = item.completed || item.status.as_deref() == Some("completed");
        let glyph = if done { "x" } else { "-" };
        card = card.child(
            row()
                .gap(6.0)
                .child(
                    text(format!("[{glyph}]"))
                        .font(theme::mono(kit))
                        .color(kit.c.text_faint),
                )
                .child(text(item.text.clone()).font(kit.ty.small).color(if done {
                    kit.c.text_faint
                } else {
                    kit.c.text_base
                })),
        );
    }
    card
}

fn notification_banner(level: &str, message: &str, kit: &Kit) -> El {
    let colors = match level {
        "error" => kit.c.danger,
        "warning" => kit.c.warning,
        _ => kit.c.info,
    };
    row()
        .w_full()
        .padding(8.0)
        .radius(kit.radius.sm)
        .fill(colors.bg)
        .child(
            text(message.to_string())
                .font(kit.ty.small)
                .color(colors.fg)
                .wrap(),
        )
}

fn compaction_divider(trigger: Option<&str>, kit: &Kit) -> El {
    let label = match trigger {
        Some("manual") => "Context compacted (manual)",
        _ => "Context compacted",
    };
    row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(hairline(kit.c.border_base).grow(1.0))
        .child(
            text(label.to_string())
                .font(kit.ty.small)
                .color(kit.c.text_faint),
        )
        .child(hairline(kit.c.border_base).grow(1.0))
}

fn head_row(head: &StreamingHead, kit: &Kit) -> El {
    let block = match head {
        StreamingHead::AssistantMessage { text: body, .. } => Markdown::new(body.clone())
            .streaming(true)
            .build(kit)
            .key("paseo_head_markdown")
            .w_full(),
        StreamingHead::Reasoning { text: body, .. } => text(body.clone())
            .key("paseo_head_reasoning")
            .font(kit.ty.small)
            .color(kit.c.text_muted)
            .wrap(),
    };
    col()
        .key(TIMELINE_HEAD_KEY)
        .w_full()
        .gap(4.0)
        .child(block)
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(theme::dot(kit.c.info.fg, 6.0))
                .child(
                    text("Streaming…")
                        .font(kit.ty.small)
                        .color(kit.c.text_faint),
                ),
        )
}

fn tool_detail(detail: &Value) -> Option<String> {
    for field in ["path", "command", "query", "pattern", "url"] {
        if let Some(value) = detail.get(field).and_then(Value::as_str) {
            return Some(value.to_string());
        }
    }
    if detail.is_null() {
        return None;
    }
    let raw = detail.to_string();
    Some(truncate(&raw, 120))
}

fn error_summary(error: &Value) -> String {
    if let Some(message) = error.get("message").and_then(Value::as_str) {
        return truncate(message, 160);
    }
    truncate(&error.to_string(), 160)
}

fn truncate(raw: &str, limit: usize) -> String {
    if raw.chars().count() <= limit {
        return raw.to_string();
    }
    let mut out: String = raw.chars().take(limit.saturating_sub(3)).collect();
    out.push_str("...");
    out
}
