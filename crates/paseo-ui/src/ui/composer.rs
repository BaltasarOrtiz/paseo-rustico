//! Prompt composer docked under the timeline.

use rune::{El, col, row, text};
use rune_kit::{Button, ButtonVariant, Kit, TextArea};

use super::shell::ShellState;
use crate::state::is_agent_running;

/// Key of the composer container.
pub const COMPOSER_KEY: &str = "paseo_composer";
/// Key of the centered composer column.
pub const COMPOSER_COLUMN_KEY: &str = "paseo_composer_column";
/// Key of the send button.
pub const SEND_KEY: &str = "paseo_send";
/// Key of the stop/cancel button.
pub const STOP_KEY: &str = "paseo_stop";
/// Key of the composer error banner.
pub const COMPOSER_ERROR_KEY: &str = "paseo_composer_error";

/// Builds the docked composer for the selected agent.
pub fn composer(state: &ShellState, kit: &Kit) -> El {
    let running = state
        .app
        .selected_agent_id
        .as_ref()
        .and_then(|id| state.app.agents.get(id))
        .is_some_and(|entry| is_agent_running(&entry.agent));
    let mut controls = row().items_center().gap(6.0).child(
        Button::new("Send")
            .variant(ButtonVariant::Submit)
            .on_press(|state: &mut ShellState| state.send_prompt())
            .build(kit)
            .key(SEND_KEY),
    );
    if running {
        controls = controls.child(
            Button::new("Stop")
                .variant(ButtonVariant::Danger)
                .on_press(|state: &mut ShellState| state.cancel_agent())
                .build(kit)
                .key(STOP_KEY),
        );
    }
    let mut column = col()
        .key(COMPOSER_COLUMN_KEY)
        .w_full()
        .max_w(820.0)
        .gap(6.0);
    if let Some(error) = &state.app.composer.error {
        column = column.child(
            text(error.as_str())
                .key(COMPOSER_ERROR_KEY)
                .font(kit.ty.small)
                .color(kit.c.danger.fg),
        );
    }
    col().key(COMPOSER_KEY).w_full().items_center().child(
        column.child(
            TextArea::new(&state.draft)
                .placeholder("Message the agent…")
                .auto_grow(1, 6)
                .width(None)
                .on_submit(|state: &mut ShellState, _tx: &mut rune::Tx| state.send_prompt())
                .trailing(controls)
                .build(kit),
        ),
    )
}
