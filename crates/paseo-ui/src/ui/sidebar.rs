//! Workspaces, agents and daemon status sidebar.

use paseo_proto::agents::AgentDirectoryEntry;
use rune::{El, Tx, row, text};
use rune_kit::Kit;
use rune_kit::shell::{RowStatus, Sidebar, SidebarRow, SidebarSection};

use super::shell::ShellState;
use super::theme;
use super::{CONNECTION_PILL_KEY, agent_row_key, status_dot_key, workspace_row_key};

use crate::state::{
    ConnectionStatus, agent_display_title, agent_status_label, derive_agent_bucket,
};

/// Builds the sidebar for the current shell state.
pub fn sidebar(shell: &ShellState, kit: &Kit) -> El {
    let mut side = Sidebar::new()
        .header(connection_pill(&shell.app.connection, kit))
        .inset(10.0)
        .row_gap(2.0);
    for group in shell.app.project_groups() {
        let rows = section_rows(shell, &group, kit);
        side = side.section(
            SidebarSection::new(group.display_name.clone())
                .count(rows.len())
                .rows(rows),
        );
    }
    side.build(kit)
}

/// Sidebar header showing the daemon connection state.
pub fn connection_pill(status: &ConnectionStatus, kit: &Kit) -> El {
    let color = theme::connection_dot_color(kit, status);
    let detail = match status {
        ConnectionStatus::Online {
            hostname, version, ..
        } => match (hostname, version) {
            (Some(host), Some(version)) => format!("{host} · v{version}"),
            (Some(host), None) => host.clone(),
            _ => "local daemon".to_string(),
        },
        ConnectionStatus::Connecting { attempt, .. } => format!("attempt {attempt}"),
        ConnectionStatus::Offline { reason } => reason.clone(),
        ConnectionStatus::AuthRejected { .. } => "authentication rejected".to_string(),
    };
    row()
        .key(CONNECTION_PILL_KEY)
        .items_center()
        .gap(6.0)
        .px(8.0)
        .py(4.0)
        .radius(kit.radius.sm)
        .fill(kit.c.layer_02)
        .child(theme::dot(color, 7.0))
        .child(
            text(status.label())
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
        .child(
            text(detail)
                .font(kit.ty.small)
                .color(kit.c.text_faint)
                .truncate(),
        )
}

fn section_rows(shell: &ShellState, group: &crate::state::ProjectGroup<'_>, kit: &Kit) -> Vec<El> {
    let mut rows = Vec::new();
    if group.workspaces.is_empty() {
        rows.push(
            SidebarRow::new("No workspaces")
                .select_only()
                .build(kit)
                .key(format!("paseo_empty_project_{}", group.project_id)),
        );
        return rows;
    }
    for item in &group.workspaces {
        rows.push(workspace_row(shell, item, kit));
        for entry in &item.agents {
            rows.push(agent_row(shell, entry, kit));
        }
    }
    rows
}

fn workspace_row(shell: &ShellState, item: &crate::state::WorkspaceItem<'_>, kit: &Kit) -> El {
    let id = item.workspace.id.clone();
    let selected = shell.app.selected_workspace_id.as_deref() == Some(id.as_str());
    let key = workspace_row_key(&id);
    let row_id = id.clone();
    let meta = short_dir(&item.workspace.workspace_directory);
    SidebarRow::new(item.workspace.name.clone())
        .subtitle(meta)
        .status(RowStatus::Other(theme::status_dot(
            kit,
            item.status,
            status_dot_key(&id),
        )))
        .selected(selected)
        .on_select(move |state: &mut ShellState, _tx: &mut Tx| state.select_workspace(&row_id))
        .build(kit)
        .key(key)
}

fn agent_row(shell: &ShellState, entry: &AgentDirectoryEntry, kit: &Kit) -> El {
    let agent = &entry.agent;
    let id = agent.id.clone();
    let selected = shell.app.selected_agent_id.as_deref() == Some(id.as_str());
    let key = agent_row_key(&id);
    let row_id = id.clone();
    let bucket = derive_agent_bucket(agent);
    SidebarRow::new(agent_display_title(agent))
        .subtitle(format!(
            "{} · {}",
            agent.provider,
            agent_status_label(agent)
        ))
        .depth(1)
        .status(RowStatus::Other(theme::status_dot(
            kit,
            bucket,
            status_dot_key(&id),
        )))
        .selected(selected)
        .on_select(move |state: &mut ShellState, _tx: &mut Tx| state.select_agent(&row_id))
        .build(kit)
        .key(key)
}

fn short_dir(path: &str) -> String {
    path.rsplit(['/', '\\'])
        .find(|segment| !segment.is_empty())
        .map_or_else(|| path.to_string(), ToOwned::to_owned)
}
