//! Session messages.
//!
//! A session message is one protocol payload. The catalog is append-only: new message types and
//! new optional fields are added, nothing is removed or narrowed.
//!
//! The TypeScript catalog has 239 inbound and 262 outbound types. This crate models the ones the
//! daemon serves today and passes everything else through untouched as
//! [`SessionMessage::Unrecognized`], so an unknown message is never silently mis-parsed as a
//! known one.
//!
//! The reverse also matters: a message whose `type` is modelled but whose body does not match
//! the model lands in `Unrecognized` too, because the enum is untagged. Use
//! [`SessionMessage::is_malformed_known`] to tell it apart from a genuinely unknown type.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent_config::{
    AgentConfigApplyRequest, AgentConfigApplyResponse, SetAgentFeatureRequest,
    SetAgentFeatureResponse, SetAgentModeRequest, SetAgentModeResponse, SetAgentModelRequest,
    SetAgentModelResponse, SetAgentThinkingRequest, SetAgentThinkingResponse,
};
use crate::agents::{
    AgentUpdateMessage, FetchAgentRequest, FetchAgentResponse, FetchAgentsRequest,
    FetchAgentsResponse,
};
use crate::attention::{
    AgentAttentionRequiredMessage, ClearAgentAttentionRequest, ClearAgentAttentionResponse,
};
use crate::checkout::{
    CheckoutDiffGetRequest, CheckoutDiffGetResponse, CheckoutDiffUpdate, CheckoutPrStatusRequest,
    CheckoutPrStatusResponse, CheckoutStatusRequest, CheckoutStatusResponse,
    SubscribeCheckoutDiffRequest, SubscribeCheckoutDiffResponse, UnsubscribeCheckoutDiffRequest,
};
use crate::checkout_history::{
    BranchSuggestionsRequest, BranchSuggestionsResponse, CheckoutCommitFileDiffRequest,
    CheckoutCommitFileDiffResponse, CheckoutCommitsListRequest, CheckoutCommitsListResponse,
    CheckoutWorktreesListRequest, CheckoutWorktreesListResponse, ValidateBranchRequest,
    ValidateBranchResponse,
};
use crate::checkout_write::{
    CheckoutCommitRequest, CheckoutCommitResponse, CheckoutDiscardChangesRequest,
    CheckoutDiscardChangesResponse, CheckoutMergeFromBaseRequest, CheckoutMergeFromBaseResponse,
    CheckoutMergeRequest, CheckoutMergeResponse, CheckoutPullRequest, CheckoutPullResponse,
    CheckoutPushRequest, CheckoutPushResponse, CheckoutSwitchBranchRequest,
    CheckoutSwitchBranchResponse,
};
use crate::close_items::{CloseItemsRequest, CloseItemsResponse};
use crate::daemon::{
    DaemonGetStatusRequest, DaemonGetStatusResponse, GetDaemonConfigRequest,
    GetDaemonConfigResponse, SetDaemonConfigRequest, SetDaemonConfigResponse,
};
use crate::diff::{DiffSubscribeRequest, DiffSubscribeResponse, DiffUnsubscribeRequest};
use crate::events::{SessionEventsSetSubscriptionRequest, SessionEventsSetSubscriptionResponse};
use crate::explorer::{
    FileEntryCreateRequest, FileEntryCreateResponse, FileEntryDeleteRequest,
    FileEntryDeleteResponse, FileEntryDuplicateRequest, FileEntryDuplicateResponse,
    FileEntryRenameRequest, FileEntryRenameResponse, FileExplorerRequest, FileExplorerResponse,
    FileWriteRequest, FileWriteResponse,
};
use crate::files::{
    FileSubscribeRequest, FileSubscribeResponse, FileUnsubscribeRequest, FileUnsubscribeResponse,
    FileUpdate,
};
use crate::labels::{WorkspaceLabelListRequest, WorkspaceLabelListResponse};
use crate::lifecycle::{
    AgentArchivedMessage, AgentDeletedMessage, AgentRewindRequest, AgentRewindResponse,
    ArchiveAgentRequest, CancelAgentRequest, CancelAgentResponse, CreateAgentRequest,
    DeleteAgentRequest, SendAgentMessageRequest, SendAgentMessageResponse,
};
use crate::permissions::{
    AgentPermissionRequestMessage, AgentPermissionResolvedMessage, AgentPermissionResponseMessage,
};
use crate::project::{
    ProjectIconGetRequest, ProjectIconGetResponse, ProjectIconSetRequest, ProjectIconSetResponse,
    ProjectListRequest, ProjectListResponse,
};
use crate::provider_subagents::{
    ProviderSubagentListRequest, ProviderSubagentListResponse, ProviderSubagentTimelineRequest,
    ProviderSubagentTimelineResponse, ProviderSubagentUpdate,
};
use crate::providers::{GetProvidersSnapshotRequest, GetProvidersSnapshotResponse};
use crate::rpc::RpcErrorEnvelope;
use crate::status::{ServerInfo, StatusMessage, StatusPayload};
use crate::subscriptions::{SubscriptionReleaseRequest, SubscriptionReleaseResponse};
use crate::terminal::{
    CaptureTerminalRequest, CaptureTerminalResponse, CreateTerminalRequest, CreateTerminalResponse,
    KillTerminalRequest, KillTerminalResponse, ListTerminalsRequest, ListTerminalsResponse,
    RenameTerminalRequest, RenameTerminalResponse, SubscribeTerminalRequest,
    SubscribeTerminalResponse, SubscribeTerminalsRequest, TerminalAttentionRequired,
    TerminalInputRequest, TerminalStreamExit, TerminalsChanged, UnsubscribeTerminalRequest,
    UnsubscribeTerminalsRequest,
};
use crate::timeline::{
    AgentStreamMessage, FetchAgentTimelineRequest, FetchAgentTimelineResponse,
    SetTimelineSubscriptionRequest, SetTimelineSubscriptionResponse, TimelineReplacementMessage,
};
use crate::transfer::{
    FileDownloadTokenRequest, FileDownloadTokenResponse, FileUploadRequest, FileUploadResponse,
    ProjectIconRequest, ProjectIconResponse,
};
use crate::workspaces::{
    ArchiveWorkspaceRequest, ArchiveWorkspaceResponse, FetchWorkspacesRequest,
    FetchWorkspacesResponse, WorkspaceUpdate,
};
use crate::worktrees::{
    CreatePaseoWorktreeRequest, CreatePaseoWorktreeResponse, PaseoWorktreeArchiveRequest,
    PaseoWorktreeArchiveResponse, PaseoWorktreeListRequest, PaseoWorktreeListResponse,
};

/// One protocol message.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SessionMessage {
    /// A message type this crate models.
    Known(KnownMessage),
    /// A message type it does not. Preserved verbatim.
    Unrecognized(Value),
}

/// The modelled subset of the catalog.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum KnownMessage {
    /// A status payload, including `server_info`.
    Status(StatusMessage),
    /// A failed request.
    #[serde(rename = "rpc_error")]
    RpcError(RpcErrorEnvelope),
    /// List the registered projects.
    #[serde(rename = "project.list.request")]
    ProjectListRequest(ProjectListRequest),
    /// The answer to [`KnownMessage::ProjectListRequest`].
    #[serde(rename = "project.list.response")]
    ProjectListResponse(ProjectListResponse),
    /// List a provider's own children of one agent.
    #[serde(rename = "agent.provider_subagents.list.request")]
    ProviderSubagentListRequest(ProviderSubagentListRequest),
    /// The answer to [`KnownMessage::ProviderSubagentListRequest`].
    #[serde(rename = "agent.provider_subagents.list.response")]
    ProviderSubagentListResponse(ProviderSubagentListResponse),
    /// Read one provider-owned child's own conversation.
    #[serde(rename = "agent.provider_subagents.timeline.get.request")]
    ProviderSubagentTimelineRequest(ProviderSubagentTimelineRequest),
    /// The answer to [`KnownMessage::ProviderSubagentTimelineRequest`].
    #[serde(rename = "agent.provider_subagents.timeline.get.response")]
    ProviderSubagentTimelineResponse(Box<ProviderSubagentTimelineResponse>),
    /// A provider-owned child appeared, changed or disappeared.
    #[serde(rename = "agent.provider_subagents.update")]
    ProviderSubagentUpdate(Box<ProviderSubagentUpdate>),
    /// A session-level latency probe.
    #[serde(rename = "ping")]
    Ping(PingMessage),
    /// The answer to [`KnownMessage::Ping`].
    #[serde(rename = "pong")]
    Pong(PongMessage),
    /// Fetch the agent directory.
    #[serde(rename = "fetch_agents_request")]
    FetchAgentsRequest(FetchAgentsRequest),
    /// The answer to [`KnownMessage::FetchAgentsRequest`].
    #[serde(rename = "fetch_agents_response")]
    FetchAgentsResponse(FetchAgentsResponse),
    /// List the providers the composer can offer.
    #[serde(rename = "get_providers_snapshot_request")]
    GetProvidersSnapshotRequest(GetProvidersSnapshotRequest),
    /// The answer to [`KnownMessage::GetProvidersSnapshotRequest`].
    #[serde(rename = "get_providers_snapshot_response")]
    GetProvidersSnapshotResponse(Box<GetProvidersSnapshotResponse>),
    /// A tool permission question for the app.
    #[serde(rename = "agent_permission_request")]
    AgentPermissionRequest(Box<AgentPermissionRequestMessage>),
    /// A permission question was answered or withdrawn.
    #[serde(rename = "agent_permission_resolved")]
    AgentPermissionResolved(AgentPermissionResolvedMessage),
    /// The app's answer to a permission question.
    #[serde(rename = "agent_permission_response")]
    AgentPermissionResponse(AgentPermissionResponseMessage),
    /// Create an agent.
    #[serde(rename = "create_agent_request")]
    CreateAgentRequest(Box<CreateAgentRequest>),
    /// Send an agent a message, which starts a turn.
    #[serde(rename = "send_agent_message_request")]
    SendAgentMessageRequest(SendAgentMessageRequest),
    /// The answer to [`KnownMessage::SendAgentMessageRequest`].
    #[serde(rename = "send_agent_message_response")]
    SendAgentMessageResponse(SendAgentMessageResponse),
    /// Cancel an agent's turn.
    #[serde(rename = "cancel_agent_request")]
    CancelAgentRequest(CancelAgentRequest),
    /// The answer to [`KnownMessage::CancelAgentRequest`].
    #[serde(rename = "cancel_agent_response")]
    CancelAgentResponse(Box<CancelAgentResponse>),
    /// Rewind an agent's conversation to one of its user messages.
    #[serde(rename = "agent.rewind.request")]
    AgentRewindRequest(AgentRewindRequest),
    /// The answer to [`KnownMessage::AgentRewindRequest`].
    #[serde(rename = "agent.rewind.response")]
    AgentRewindResponse(Box<AgentRewindResponse>),
    /// Archive an agent: keep its record and take it out of the directory.
    #[serde(rename = "archive_agent_request")]
    ArchiveAgentRequest(ArchiveAgentRequest),
    /// The answer to [`KnownMessage::ArchiveAgentRequest`].
    #[serde(rename = "agent_archived")]
    AgentArchived(AgentArchivedMessage),
    /// Delete an agent: remove its record.
    #[serde(rename = "delete_agent_request")]
    DeleteAgentRequest(DeleteAgentRequest),
    /// The answer to [`KnownMessage::DeleteAgentRequest`].
    #[serde(rename = "agent_deleted")]
    AgentDeleted(AgentDeletedMessage),
    /// Change an agent's permission mode.
    #[serde(rename = "set_agent_mode_request")]
    SetAgentModeRequest(SetAgentModeRequest),
    /// The answer to [`KnownMessage::SetAgentModeRequest`].
    #[serde(rename = "set_agent_mode_response")]
    SetAgentModeResponse(SetAgentModeResponse),
    /// Change an agent's model.
    #[serde(rename = "set_agent_model_request")]
    SetAgentModelRequest(SetAgentModelRequest),
    /// The answer to [`KnownMessage::SetAgentModelRequest`].
    #[serde(rename = "set_agent_model_response")]
    SetAgentModelResponse(SetAgentModelResponse),
    /// Change an agent's thinking level.
    #[serde(rename = "set_agent_thinking_request")]
    SetAgentThinkingRequest(SetAgentThinkingRequest),
    /// The answer to [`KnownMessage::SetAgentThinkingRequest`].
    #[serde(rename = "set_agent_thinking_response")]
    SetAgentThinkingResponse(SetAgentThinkingResponse),
    /// Toggle one named provider feature.
    #[serde(rename = "set_agent_feature_request")]
    SetAgentFeatureRequest(SetAgentFeatureRequest),
    /// The answer to [`KnownMessage::SetAgentFeatureRequest`].
    #[serde(rename = "set_agent_feature_response")]
    SetAgentFeatureResponse(SetAgentFeatureResponse),
    /// Apply several settings of one agent in a single request.
    #[serde(rename = "agent.config.apply.request")]
    AgentConfigApplyRequest(AgentConfigApplyRequest),
    /// The answer to [`KnownMessage::AgentConfigApplyRequest`].
    #[serde(rename = "agent.config.apply.response")]
    AgentConfigApplyResponse(AgentConfigApplyResponse),
    /// An agent needs the human, announced on the feed every socket receives.
    #[serde(rename = "agent_attention_required")]
    AgentAttentionRequired(AgentAttentionRequiredMessage),
    /// Fetch one agent.
    #[serde(rename = "fetch_agent_request")]
    FetchAgentRequest(FetchAgentRequest),
    /// The answer to [`KnownMessage::FetchAgentRequest`].
    #[serde(rename = "fetch_agent_response")]
    FetchAgentResponse(FetchAgentResponse),
    /// Choose the agents whose timeline stream the socket receives.
    #[serde(rename = "agent.timeline.set_subscription.request")]
    SetTimelineSubscriptionRequest(SetTimelineSubscriptionRequest),
    /// The answer to [`KnownMessage::SetTimelineSubscriptionRequest`].
    #[serde(rename = "agent.timeline.set_subscription.response")]
    SetTimelineSubscriptionResponse(SetTimelineSubscriptionResponse),
    /// Fetch one page of an agent's timeline.
    #[serde(rename = "fetch_agent_timeline_request")]
    FetchAgentTimelineRequest(FetchAgentTimelineRequest),
    /// The answer to [`KnownMessage::FetchAgentTimelineRequest`].
    #[serde(rename = "fetch_agent_timeline_response")]
    FetchAgentTimelineResponse(Box<FetchAgentTimelineResponse>),
    /// A live event of one agent, pushed to sockets subscribed to its timeline.
    #[serde(rename = "agent_stream")]
    AgentStream(Box<AgentStreamMessage>),
    /// The timeline a socket holds for an agent no longer applies.
    #[serde(rename = "agent.timeline.replacement")]
    TimelineReplacement(TimelineReplacementMessage),
    /// A live change to the agent directory, pushed to subscribed sockets.
    #[serde(rename = "agent_update")]
    AgentUpdate(AgentUpdateMessage),
    /// Fetch the workspace directory.
    #[serde(rename = "fetch_workspaces_request")]
    FetchWorkspacesRequest(FetchWorkspacesRequest),
    /// The answer to [`KnownMessage::FetchWorkspacesRequest`].
    #[serde(rename = "fetch_workspaces_response")]
    FetchWorkspacesResponse(FetchWorkspacesResponse),
    /// List the terminals for one directory or workspace.
    #[serde(rename = "list_terminals_request")]
    ListTerminalsRequest(ListTerminalsRequest),
    /// The answer to [`KnownMessage::ListTerminalsRequest`].
    #[serde(rename = "list_terminals_response")]
    ListTerminalsResponse(ListTerminalsResponse),
    /// Watch the terminal directory for one scope.
    #[serde(rename = "subscribe_terminals_request")]
    SubscribeTerminalsRequest(SubscribeTerminalsRequest),
    /// Release one terminal directory subscription. Never answered.
    #[serde(rename = "unsubscribe_terminals_request")]
    UnsubscribeTerminalsRequest(UnsubscribeTerminalsRequest),
    /// The whole terminal directory for one subscription.
    #[serde(rename = "terminals_changed")]
    TerminalsChanged(TerminalsChanged),
    /// Create a PTY-backed terminal.
    #[serde(rename = "create_terminal_request")]
    CreateTerminalRequest(CreateTerminalRequest),
    /// The answer to [`KnownMessage::CreateTerminalRequest`].
    #[serde(rename = "create_terminal_response")]
    CreateTerminalResponse(CreateTerminalResponse),
    /// Attach to a terminal's byte stream.
    #[serde(rename = "subscribe_terminal_request")]
    SubscribeTerminalRequest(SubscribeTerminalRequest),
    /// The answer to [`KnownMessage::SubscribeTerminalRequest`].
    #[serde(rename = "subscribe_terminal_response")]
    SubscribeTerminalResponse(SubscribeTerminalResponse),
    /// Release one terminal stream. Never answered.
    #[serde(rename = "unsubscribe_terminal_request")]
    UnsubscribeTerminalRequest(UnsubscribeTerminalRequest),
    /// Write to, resize or report a mouse event on a terminal.
    #[serde(rename = "terminal_input")]
    TerminalInput(TerminalInputRequest),
    /// Kill a terminal.
    #[serde(rename = "kill_terminal_request")]
    KillTerminalRequest(KillTerminalRequest),
    /// The answer to [`KnownMessage::KillTerminalRequest`].
    #[serde(rename = "kill_terminal_response")]
    KillTerminalResponse(KillTerminalResponse),
    /// Read a range of a terminal's lines.
    #[serde(rename = "capture_terminal_request")]
    CaptureTerminalRequest(CaptureTerminalRequest),
    /// The answer to [`KnownMessage::CaptureTerminalRequest`].
    #[serde(rename = "capture_terminal_response")]
    CaptureTerminalResponse(CaptureTerminalResponse),
    /// Change a terminal's title.
    #[serde(rename = "terminal.rename.request")]
    TerminalRenameRequest(RenameTerminalRequest),
    /// The answer to [`KnownMessage::TerminalRenameRequest`].
    #[serde(rename = "terminal.rename.response")]
    TerminalRenameResponse(RenameTerminalResponse),
    /// One terminal observation ended.
    #[serde(rename = "terminal_stream_exit")]
    TerminalStreamExit(TerminalStreamExit),
    /// A terminal wants the human.
    #[serde(rename = "terminal_attention_required")]
    TerminalAttentionRequired(TerminalAttentionRequired),
    /// Describe the running daemon.
    #[serde(rename = "daemon.get_status.request")]
    DaemonGetStatusRequest(DaemonGetStatusRequest),
    /// The answer to [`KnownMessage::DaemonGetStatusRequest`].
    #[serde(rename = "daemon.get_status.response")]
    DaemonGetStatusResponse(DaemonGetStatusResponse),
    /// Read the effective daemon configuration.
    #[serde(rename = "get_daemon_config_request")]
    GetDaemonConfigRequest(GetDaemonConfigRequest),
    /// The answer to [`KnownMessage::GetDaemonConfigRequest`].
    #[serde(rename = "get_daemon_config_response")]
    GetDaemonConfigResponse(GetDaemonConfigResponse),
    /// Patch the daemon configuration.
    #[serde(rename = "set_daemon_config_request")]
    SetDaemonConfigRequest(SetDaemonConfigRequest),
    /// The answer to [`KnownMessage::SetDaemonConfigRequest`].
    #[serde(rename = "set_daemon_config_response")]
    SetDaemonConfigResponse(SetDaemonConfigResponse),
    /// Describe what one workspace's checkout looks like.
    #[serde(rename = "checkout_status_request")]
    CheckoutStatusRequest(CheckoutStatusRequest),
    /// The answer to [`KnownMessage::CheckoutStatusRequest`].
    #[serde(rename = "checkout_status_response")]
    CheckoutStatusResponse(Box<CheckoutStatusResponse>),
    /// Read the pull request of the anchored workspace's branch.
    #[serde(rename = "checkout_pr_status_request")]
    CheckoutPrStatusRequest(CheckoutPrStatusRequest),
    /// The answer to [`KnownMessage::CheckoutPrStatusRequest`].
    #[serde(rename = "checkout_pr_status_response")]
    CheckoutPrStatusResponse(Box<CheckoutPrStatusResponse>),
    /// Read the patch of one comparison in a workspace.
    #[serde(rename = "checkout.diff.get.request")]
    CheckoutDiffGetRequest(CheckoutDiffGetRequest),
    /// The answer to [`KnownMessage::CheckoutDiffGetRequest`].
    #[serde(rename = "checkout.diff.get.response")]
    CheckoutDiffGetResponse(Box<CheckoutDiffGetResponse>),
    /// Watch one comparison and receive it again whenever it changes.
    #[serde(rename = "subscribe_checkout_diff_request")]
    SubscribeCheckoutDiffRequest(Box<SubscribeCheckoutDiffRequest>),
    /// The answer to a subscribe request.
    #[serde(rename = "subscribe_checkout_diff_response")]
    SubscribeCheckoutDiffResponse(Box<SubscribeCheckoutDiffResponse>),
    /// Release a diff stream. It carries no request id, so nothing answers it.
    #[serde(rename = "unsubscribe_checkout_diff_request")]
    UnsubscribeCheckoutDiffRequest(UnsubscribeCheckoutDiffRequest),
    /// A diff stream's payload changed.
    #[serde(rename = "checkout_diff_update")]
    CheckoutDiffUpdate(Box<CheckoutDiffUpdate>),
    /// Commit the anchored workspace's changes.
    #[serde(rename = "checkout_commit_request")]
    CheckoutCommitRequest(CheckoutCommitRequest),
    /// The answer to [`KnownMessage::CheckoutCommitRequest`].
    #[serde(rename = "checkout_commit_response")]
    CheckoutCommitResponse(CheckoutCommitResponse),
    /// Merge the current branch into its base.
    #[serde(rename = "checkout_merge_request")]
    CheckoutMergeRequest(CheckoutMergeRequest),
    /// The answer to [`KnownMessage::CheckoutMergeRequest`].
    #[serde(rename = "checkout_merge_response")]
    CheckoutMergeResponse(CheckoutMergeResponse),
    /// Merge the base into the current branch.
    #[serde(rename = "checkout_merge_from_base_request")]
    CheckoutMergeFromBaseRequest(CheckoutMergeFromBaseRequest),
    /// The answer to [`KnownMessage::CheckoutMergeFromBaseRequest`].
    #[serde(rename = "checkout_merge_from_base_response")]
    CheckoutMergeFromBaseResponse(CheckoutMergeFromBaseResponse),
    /// Pull the current branch.
    #[serde(rename = "checkout_pull_request")]
    CheckoutPullRequest(CheckoutPullRequest),
    /// The answer to [`KnownMessage::CheckoutPullRequest`].
    #[serde(rename = "checkout_pull_response")]
    CheckoutPullResponse(CheckoutPullResponse),
    /// Push the current branch.
    #[serde(rename = "checkout_push_request")]
    CheckoutPushRequest(CheckoutPushRequest),
    /// The answer to [`KnownMessage::CheckoutPushRequest`].
    #[serde(rename = "checkout_push_response")]
    CheckoutPushResponse(CheckoutPushResponse),
    /// Check out a local or remote-tracking branch.
    #[serde(rename = "checkout_switch_branch_request")]
    CheckoutSwitchBranchRequest(CheckoutSwitchBranchRequest),
    /// The answer to [`KnownMessage::CheckoutSwitchBranchRequest`].
    #[serde(rename = "checkout_switch_branch_response")]
    CheckoutSwitchBranchResponse(CheckoutSwitchBranchResponse),
    /// Restore a set of working-tree paths.
    #[serde(rename = "checkout.discard_changes.request")]
    CheckoutDiscardChangesRequest(CheckoutDiscardChangesRequest),
    /// The answer to [`KnownMessage::CheckoutDiscardChangesRequest`].
    #[serde(rename = "checkout.discard_changes.response")]
    CheckoutDiscardChangesResponse(CheckoutDiscardChangesResponse),
    /// `checkout.commits.list.request`.
    #[serde(rename = "checkout.commits.list.request")]
    CheckoutCommitsListRequest(CheckoutCommitsListRequest),
    /// `checkout.commits.list.response`.
    #[serde(rename = "checkout.commits.list.response")]
    CheckoutCommitsListResponse(CheckoutCommitsListResponse),
    /// `checkout.worktrees.list.request`.
    #[serde(rename = "checkout.worktrees.list.request")]
    CheckoutWorktreesListRequest(CheckoutWorktreesListRequest),
    /// `checkout.worktrees.list.response`.
    #[serde(rename = "checkout.worktrees.list.response")]
    CheckoutWorktreesListResponse(CheckoutWorktreesListResponse),
    /// `checkout.commits.file_diff.request`.
    #[serde(rename = "checkout.commits.file_diff.request")]
    CheckoutCommitFileDiffRequest(CheckoutCommitFileDiffRequest),
    /// `checkout.commits.file_diff.response`.
    #[serde(rename = "checkout.commits.file_diff.response")]
    CheckoutCommitFileDiffResponse(Box<CheckoutCommitFileDiffResponse>),
    /// `validate_branch_request`.
    #[serde(rename = "validate_branch_request")]
    ValidateBranchRequest(ValidateBranchRequest),
    /// `validate_branch_response`.
    #[serde(rename = "validate_branch_response")]
    ValidateBranchResponse(ValidateBranchResponse),
    /// `branch_suggestions_request`.
    #[serde(rename = "branch_suggestions_request")]
    BranchSuggestionsRequest(BranchSuggestionsRequest),
    /// `branch_suggestions_response`.
    #[serde(rename = "branch_suggestions_response")]
    BranchSuggestionsResponse(BranchSuggestionsResponse),
    /// `file_explorer_request`.
    #[serde(rename = "file_explorer_request")]
    FileExplorerRequest(FileExplorerRequest),
    /// `file_explorer_response`.
    #[serde(rename = "file_explorer_response")]
    FileExplorerResponse(Box<FileExplorerResponse>),
    /// `fs.file.write.request`.
    #[serde(rename = "fs.file.write.request")]
    FileWriteRequest(FileWriteRequest),
    /// `fs.file.write.response`.
    #[serde(rename = "fs.file.write.response")]
    FileWriteResponse(Box<FileWriteResponse>),
    /// `fs.entry.create.request`.
    #[serde(rename = "fs.entry.create.request")]
    FileEntryCreateRequest(FileEntryCreateRequest),
    /// `fs.entry.create.response`.
    #[serde(rename = "fs.entry.create.response")]
    FileEntryCreateResponse(FileEntryCreateResponse),
    /// `fs.entry.rename.request`.
    #[serde(rename = "fs.entry.rename.request")]
    FileEntryRenameRequest(FileEntryRenameRequest),
    /// `fs.entry.rename.response`.
    #[serde(rename = "fs.entry.rename.response")]
    FileEntryRenameResponse(FileEntryRenameResponse),
    /// `fs.entry.duplicate.request`.
    #[serde(rename = "fs.entry.duplicate.request")]
    FileEntryDuplicateRequest(FileEntryDuplicateRequest),
    /// `fs.entry.duplicate.response`.
    #[serde(rename = "fs.entry.duplicate.response")]
    FileEntryDuplicateResponse(FileEntryDuplicateResponse),
    /// `fs.entry.delete.request`.
    #[serde(rename = "fs.entry.delete.request")]
    FileEntryDeleteRequest(FileEntryDeleteRequest),
    /// `fs.entry.delete.response`.
    #[serde(rename = "fs.entry.delete.response")]
    FileEntryDeleteResponse(FileEntryDeleteResponse),
    /// `file_download_token_request`: earn a single-use token for the HTTP download route.
    #[serde(rename = "file_download_token_request")]
    FileDownloadTokenRequest(FileDownloadTokenRequest),
    /// The answer to [`KnownMessage::FileDownloadTokenRequest`].
    #[serde(rename = "file_download_token_response")]
    FileDownloadTokenResponse(Box<FileDownloadTokenResponse>),
    /// `file.upload.request`: the bytes follow as binary frames, and the answer waits for them.
    #[serde(rename = "file.upload.request")]
    FileUploadRequest(FileUploadRequest),
    /// The answer to [`KnownMessage::FileUploadRequest`], sent when the transfer ends.
    #[serde(rename = "file.upload.response")]
    FileUploadResponse(Box<FileUploadResponse>),
    /// `project_icon_request`: the icon a workspace already carries.
    #[serde(rename = "project_icon_request")]
    ProjectIconRequest(ProjectIconRequest),
    /// The answer to [`KnownMessage::ProjectIconRequest`].
    #[serde(rename = "project_icon_response")]
    ProjectIconResponse(Box<ProjectIconResponse>),
    /// The worktrees this daemon created for a repository.
    #[serde(rename = "paseo_worktree_list_request")]
    PaseoWorktreeListRequest(PaseoWorktreeListRequest),
    /// The answer to [`KnownMessage::PaseoWorktreeListRequest`].
    #[serde(rename = "paseo_worktree_list_response")]
    PaseoWorktreeListResponse(Box<PaseoWorktreeListResponse>),
    /// Archive one workspace record, or every record at a worktree directory.
    #[serde(rename = "paseo_worktree_archive_request")]
    PaseoWorktreeArchiveRequest(PaseoWorktreeArchiveRequest),
    /// The answer to [`KnownMessage::PaseoWorktreeArchiveRequest`].
    #[serde(rename = "paseo_worktree_archive_response")]
    PaseoWorktreeArchiveResponse(Box<PaseoWorktreeArchiveResponse>),
    /// Create a Paseo worktree from the current branch.
    #[serde(rename = "create_paseo_worktree_request")]
    CreatePaseoWorktreeRequest(Box<CreatePaseoWorktreeRequest>),
    /// The answer to [`KnownMessage::CreatePaseoWorktreeRequest`].
    #[serde(rename = "create_paseo_worktree_response")]
    CreatePaseoWorktreeResponse(Box<CreatePaseoWorktreeResponse>),
    /// Archive one workspace by id.
    #[serde(rename = "archive_workspace_request")]
    ArchiveWorkspaceRequest(ArchiveWorkspaceRequest),
    /// The answer to [`KnownMessage::ArchiveWorkspaceRequest`].
    #[serde(rename = "archive_workspace_response")]
    ArchiveWorkspaceResponse(Box<ArchiveWorkspaceResponse>),
    /// A workspace appeared, changed or went away.
    #[serde(rename = "workspace_update")]
    WorkspaceUpdate(Box<WorkspaceUpdate>),
    /// Watch a comparison in the modern protocol: the patch follows as binary frames.
    #[serde(rename = "diff.subscribe.request")]
    DiffSubscribeRequest(DiffSubscribeRequest),
    /// The answer to [`KnownMessage::DiffSubscribeRequest`]; the patch follows as binary frames.
    #[serde(rename = "diff.subscribe.response")]
    DiffSubscribeResponse(DiffSubscribeResponse),
    /// Release a modern diff stream. It carries no request id, so nothing answers it.
    #[serde(rename = "diff.unsubscribe.request")]
    DiffUnsubscribeRequest(DiffUnsubscribeRequest),
    /// Watch one workspace file's version.
    #[serde(rename = "fs.file.subscribe.request")]
    FileSubscribeRequest(FileSubscribeRequest),
    /// The answer to [`KnownMessage::FileSubscribeRequest`].
    #[serde(rename = "fs.file.subscribe.response")]
    FileSubscribeResponse(Box<FileSubscribeResponse>),
    /// Release a file stream.
    #[serde(rename = "fs.file.unsubscribe.request")]
    FileUnsubscribeRequest(FileUnsubscribeRequest),
    /// The answer to [`KnownMessage::FileUnsubscribeRequest`].
    #[serde(rename = "fs.file.unsubscribe.response")]
    FileUnsubscribeResponse(FileUnsubscribeResponse),
    /// A watched file's version changed.
    #[serde(rename = "fs.file.update")]
    FileUpdate(Box<FileUpdate>),
    /// Read the workspace label catalog.
    #[serde(rename = "workspace.label.list.request")]
    WorkspaceLabelListRequest(WorkspaceLabelListRequest),
    /// The answer to [`KnownMessage::WorkspaceLabelListRequest`].
    #[serde(rename = "workspace.label.list.response")]
    WorkspaceLabelListResponse(Box<WorkspaceLabelListResponse>),
    /// Choose which broadcast events this socket wants.
    #[serde(rename = "session.events.set_subscription.request")]
    SessionEventsSetSubscriptionRequest(SessionEventsSetSubscriptionRequest),
    /// The answer to [`KnownMessage::SessionEventsSetSubscriptionRequest`].
    #[serde(rename = "session.events.set_subscription.response")]
    SessionEventsSetSubscriptionResponse(SessionEventsSetSubscriptionResponse),
    /// Release a subscription of any family by the id the host gave it.
    #[serde(rename = "subscription.release.request")]
    SubscriptionReleaseRequest(SubscriptionReleaseRequest),
    /// The answer to [`KnownMessage::SubscriptionReleaseRequest`].
    #[serde(rename = "subscription.release.response")]
    SubscriptionReleaseResponse(SubscriptionReleaseResponse),
    /// Forget the attention state of one agent or several.
    #[serde(rename = "clear_agent_attention")]
    ClearAgentAttention(ClearAgentAttentionRequest),
    /// The answer to [`KnownMessage::ClearAgentAttention`].
    #[serde(rename = "clear_agent_attention_response")]
    ClearAgentAttentionResponse(ClearAgentAttentionResponse),
    /// Archive agents and close terminals in one call.
    #[serde(rename = "close_items_request")]
    CloseItemsRequest(CloseItemsRequest),
    /// The answer to [`KnownMessage::CloseItemsRequest`].
    #[serde(rename = "close_items_response")]
    CloseItemsResponse(CloseItemsResponse),
    /// Store or clear a project's custom icon.
    #[serde(rename = "project.icon.set.request")]
    ProjectIconSetRequest(ProjectIconSetRequest),
    /// The answer to [`KnownMessage::ProjectIconSetRequest`].
    #[serde(rename = "project.icon.set.response")]
    ProjectIconSetResponse(ProjectIconSetResponse),
    /// Read a project's custom icon.
    #[serde(rename = "project.icon.get.request")]
    ProjectIconGetRequest(ProjectIconGetRequest),
    /// The answer to [`KnownMessage::ProjectIconGetRequest`].
    #[serde(rename = "project.icon.get.response")]
    ProjectIconGetResponse(ProjectIconGetResponse),
}

impl KnownMessage {
    /// Every `type` discriminator this crate models.
    pub const TYPES: &'static [&'static str] = &[
        "status",
        "rpc_error",
        "project.list.request",
        "project.list.response",
        "agent.provider_subagents.list.request",
        "agent.provider_subagents.list.response",
        "agent.provider_subagents.timeline.get.request",
        "agent.provider_subagents.timeline.get.response",
        "agent.provider_subagents.update",
        "ping",
        "pong",
        "fetch_agents_request",
        "fetch_agents_response",
        "agent_update",
        "agent_stream",
        "agent.timeline.replacement",
        "get_providers_snapshot_request",
        "get_providers_snapshot_response",
        "agent_permission_request",
        "agent_permission_resolved",
        "agent_permission_response",
        "create_agent_request",
        "send_agent_message_request",
        "send_agent_message_response",
        "cancel_agent_request",
        "cancel_agent_response",
        "agent.rewind.request",
        "agent.rewind.response",
        "archive_agent_request",
        "agent_archived",
        "delete_agent_request",
        "agent_deleted",
        "set_agent_mode_request",
        "set_agent_mode_response",
        "set_agent_model_request",
        "set_agent_model_response",
        "set_agent_thinking_request",
        "set_agent_thinking_response",
        "set_agent_feature_request",
        "set_agent_feature_response",
        "agent.config.apply.request",
        "agent.config.apply.response",
        "agent_attention_required",
        "fetch_agent_request",
        "fetch_agent_response",
        "agent.timeline.set_subscription.request",
        "agent.timeline.set_subscription.response",
        "fetch_agent_timeline_request",
        "fetch_agent_timeline_response",
        "fetch_workspaces_request",
        "fetch_workspaces_response",
        "list_terminals_request",
        "list_terminals_response",
        "subscribe_terminals_request",
        "unsubscribe_terminals_request",
        "terminals_changed",
        "create_terminal_request",
        "create_terminal_response",
        "subscribe_terminal_request",
        "subscribe_terminal_response",
        "unsubscribe_terminal_request",
        "terminal_input",
        "kill_terminal_request",
        "kill_terminal_response",
        "capture_terminal_request",
        "capture_terminal_response",
        "terminal.rename.request",
        "terminal.rename.response",
        "terminal_stream_exit",
        "terminal_attention_required",
        "daemon.get_status.request",
        "daemon.get_status.response",
        "get_daemon_config_request",
        "get_daemon_config_response",
        "set_daemon_config_request",
        "set_daemon_config_response",
        "checkout_status_request",
        "checkout_status_response",
        "checkout_pr_status_request",
        "checkout_pr_status_response",
        "checkout.diff.get.request",
        "checkout.diff.get.response",
        "subscribe_checkout_diff_request",
        "subscribe_checkout_diff_response",
        "unsubscribe_checkout_diff_request",
        "checkout_diff_update",
        "checkout.commits.list.request",
        "checkout.commits.list.response",
        "checkout.worktrees.list.request",
        "checkout.worktrees.list.response",
        "checkout.commits.file_diff.request",
        "checkout.commits.file_diff.response",
        "validate_branch_request",
        "validate_branch_response",
        "branch_suggestions_request",
        "branch_suggestions_response",
        "file_explorer_request",
        "file_explorer_response",
        "fs.file.write.request",
        "fs.file.write.response",
        "fs.entry.create.request",
        "fs.entry.create.response",
        "fs.entry.rename.request",
        "fs.entry.rename.response",
        "fs.entry.duplicate.request",
        "fs.entry.duplicate.response",
        "fs.entry.delete.request",
        "fs.entry.delete.response",
        "file_download_token_request",
        "file_download_token_response",
        "file.upload.request",
        "file.upload.response",
        "project_icon_request",
        "project_icon_response",
        "paseo_worktree_list_request",
        "paseo_worktree_list_response",
        "paseo_worktree_archive_request",
        "paseo_worktree_archive_response",
        "create_paseo_worktree_request",
        "create_paseo_worktree_response",
        "archive_workspace_request",
        "archive_workspace_response",
        "workspace_update",
        "diff.subscribe.request",
        "diff.subscribe.response",
        "diff.unsubscribe.request",
        "fs.file.subscribe.request",
        "fs.file.subscribe.response",
        "fs.file.unsubscribe.request",
        "fs.file.unsubscribe.response",
        "fs.file.update",
        "workspace.label.list.request",
        "workspace.label.list.response",
        "session.events.set_subscription.request",
        "session.events.set_subscription.response",
        "subscription.release.request",
        "subscription.release.response",
        "checkout_commit_request",
        "checkout_commit_response",
        "checkout_merge_request",
        "checkout_merge_response",
        "checkout_merge_from_base_request",
        "checkout_merge_from_base_response",
        "checkout_pull_request",
        "checkout_pull_response",
        "checkout_push_request",
        "checkout_push_response",
        "checkout_switch_branch_request",
        "checkout_switch_branch_response",
        "checkout.discard_changes.request",
        "checkout.discard_changes.response",
        "clear_agent_attention",
        "clear_agent_attention_response",
        "close_items_request",
        "close_items_response",
        "project.icon.set.request",
        "project.icon.set.response",
        "project.icon.get.request",
        "project.icon.get.response",
    ];
}

/// A session-level latency probe.
///
/// Distinct from the envelope `{"type":"ping"}` liveness frame: this one travels inside a
/// `session` frame and expects a [`PongMessage`] answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PingMessage {
    /// Correlates the answer.
    pub request_id: String,
    /// The client's send time, echoed back when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_sent_at: Option<i64>,
}

/// The answer to a [`PingMessage`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PongMessage {
    /// The latency timings.
    pub payload: PongPayload,
}

/// Latency timings for one [`PingMessage`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PongPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// Echo of the client's send time, absent when the client did not send one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_sent_at: Option<i64>,
    /// Server receive time, epoch milliseconds.
    pub server_received_at: i64,
    /// Server send time, epoch milliseconds.
    pub server_sent_at: i64,
}

/// The `type` of the message families added after the first milestones, kept apart so no single
/// function grows past the lint.
fn later_type(message: &KnownMessage) -> &'static str {
    match message {
        KnownMessage::CheckoutCommitsListRequest(_) => "checkout.commits.list.request",
        KnownMessage::CheckoutCommitsListResponse(_) => "checkout.commits.list.response",
        KnownMessage::CheckoutWorktreesListRequest(_) => "checkout.worktrees.list.request",
        KnownMessage::CheckoutWorktreesListResponse(_) => "checkout.worktrees.list.response",
        KnownMessage::CheckoutCommitFileDiffRequest(_) => "checkout.commits.file_diff.request",
        KnownMessage::CheckoutCommitFileDiffResponse(_) => "checkout.commits.file_diff.response",
        KnownMessage::ValidateBranchRequest(_) => "validate_branch_request",
        KnownMessage::ValidateBranchResponse(_) => "validate_branch_response",
        KnownMessage::BranchSuggestionsRequest(_) => "branch_suggestions_request",
        KnownMessage::BranchSuggestionsResponse(_) => "branch_suggestions_response",
        KnownMessage::FileExplorerRequest(_) => "file_explorer_request",
        KnownMessage::FileExplorerResponse(_) => "file_explorer_response",
        KnownMessage::FileWriteRequest(_) => "fs.file.write.request",
        KnownMessage::FileWriteResponse(_) => "fs.file.write.response",
        KnownMessage::FileEntryCreateRequest(_) => "fs.entry.create.request",
        KnownMessage::FileEntryCreateResponse(_) => "fs.entry.create.response",
        KnownMessage::FileEntryRenameRequest(_) => "fs.entry.rename.request",
        KnownMessage::FileEntryRenameResponse(_) => "fs.entry.rename.response",
        KnownMessage::FileEntryDuplicateRequest(_) => "fs.entry.duplicate.request",
        KnownMessage::FileEntryDuplicateResponse(_) => "fs.entry.duplicate.response",
        KnownMessage::FileEntryDeleteRequest(_) => "fs.entry.delete.request",
        KnownMessage::FileEntryDeleteResponse(_) => "fs.entry.delete.response",
        KnownMessage::FileDownloadTokenRequest(_) => "file_download_token_request",
        KnownMessage::FileDownloadTokenResponse(_) => "file_download_token_response",
        KnownMessage::FileUploadRequest(_) => "file.upload.request",
        KnownMessage::FileUploadResponse(_) => "file.upload.response",
        KnownMessage::ProjectIconRequest(_) => "project_icon_request",
        KnownMessage::ProjectIconResponse(_) => "project_icon_response",
        KnownMessage::PaseoWorktreeListRequest(_) => "paseo_worktree_list_request",
        KnownMessage::PaseoWorktreeListResponse(_) => "paseo_worktree_list_response",
        KnownMessage::PaseoWorktreeArchiveRequest(_) => "paseo_worktree_archive_request",
        KnownMessage::PaseoWorktreeArchiveResponse(_) => "paseo_worktree_archive_response",
        KnownMessage::CreatePaseoWorktreeRequest(_) => "create_paseo_worktree_request",
        KnownMessage::CreatePaseoWorktreeResponse(_) => "create_paseo_worktree_response",
        KnownMessage::ArchiveWorkspaceRequest(_) => "archive_workspace_request",
        KnownMessage::ArchiveWorkspaceResponse(_) => "archive_workspace_response",
        KnownMessage::WorkspaceUpdate(_) => "workspace_update",
        KnownMessage::DiffSubscribeRequest(_) => "diff.subscribe.request",
        KnownMessage::DiffSubscribeResponse(_) => "diff.subscribe.response",
        KnownMessage::DiffUnsubscribeRequest(_) => "diff.unsubscribe.request",
        KnownMessage::FileSubscribeRequest(_) => "fs.file.subscribe.request",
        KnownMessage::FileSubscribeResponse(_) => "fs.file.subscribe.response",
        KnownMessage::FileUnsubscribeRequest(_) => "fs.file.unsubscribe.request",
        KnownMessage::FileUnsubscribeResponse(_) => "fs.file.unsubscribe.response",
        KnownMessage::FileUpdate(_) => "fs.file.update",
        KnownMessage::WorkspaceLabelListRequest(_) => "workspace.label.list.request",
        KnownMessage::WorkspaceLabelListResponse(_) => "workspace.label.list.response",
        KnownMessage::SessionEventsSetSubscriptionRequest(_) => {
            "session.events.set_subscription.request"
        }
        KnownMessage::SessionEventsSetSubscriptionResponse(_) => {
            "session.events.set_subscription.response"
        }
        KnownMessage::SubscriptionReleaseRequest(_) => "subscription.release.request",
        KnownMessage::SubscriptionReleaseResponse(_) => "subscription.release.response",
        KnownMessage::CheckoutCommitRequest(_) => "checkout_commit_request",
        KnownMessage::CheckoutCommitResponse(_) => "checkout_commit_response",
        KnownMessage::CheckoutMergeRequest(_) => "checkout_merge_request",
        KnownMessage::CheckoutMergeResponse(_) => "checkout_merge_response",
        KnownMessage::CheckoutMergeFromBaseRequest(_) => "checkout_merge_from_base_request",
        KnownMessage::CheckoutMergeFromBaseResponse(_) => "checkout_merge_from_base_response",
        KnownMessage::CheckoutPullRequest(_) => "checkout_pull_request",
        KnownMessage::CheckoutPullResponse(_) => "checkout_pull_response",
        KnownMessage::CheckoutPushRequest(_) => "checkout_push_request",
        KnownMessage::CheckoutPushResponse(_) => "checkout_push_response",
        KnownMessage::CheckoutSwitchBranchRequest(_) => "checkout_switch_branch_request",
        KnownMessage::CheckoutSwitchBranchResponse(_) => "checkout_switch_branch_response",
        KnownMessage::CheckoutDiscardChangesRequest(_) => "checkout.discard_changes.request",
        KnownMessage::CheckoutDiscardChangesResponse(_) => "checkout.discard_changes.response",
        KnownMessage::CheckoutPrStatusRequest(_) => "checkout_pr_status_request",
        KnownMessage::CheckoutPrStatusResponse(_) => "checkout_pr_status_response",
        KnownMessage::ClearAgentAttention(_) => "clear_agent_attention",
        KnownMessage::ClearAgentAttentionResponse(_) => "clear_agent_attention_response",
        KnownMessage::CloseItemsRequest(_) => "close_items_request",
        KnownMessage::CloseItemsResponse(_) => "close_items_response",
        KnownMessage::ProjectIconSetRequest(_) => "project.icon.set.request",
        KnownMessage::ProjectIconSetResponse(_) => "project.icon.set.response",
        KnownMessage::ProjectIconGetRequest(_) => "project.icon.get.request",
        KnownMessage::ProjectIconGetResponse(_) => "project.icon.get.response",
        _ => "unknown",
    }
}

/// The request id of the later request families, kept apart for the same reason as [`later_type`].
fn later_request_id(message: &KnownMessage) -> Option<&str> {
    match message {
        KnownMessage::CheckoutCommitsListRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::CheckoutWorktreesListRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::CheckoutCommitFileDiffRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::ValidateBranchRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::BranchSuggestionsRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::FileExplorerRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::FileWriteRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::FileEntryCreateRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::FileEntryRenameRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::FileEntryDuplicateRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::FileEntryDeleteRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::FileDownloadTokenRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::FileUploadRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::ProjectIconRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::PaseoWorktreeListRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::PaseoWorktreeArchiveRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::ArchiveWorkspaceRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::CreatePaseoWorktreeRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::DiffSubscribeRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::FileSubscribeRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::FileUnsubscribeRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::WorkspaceLabelListRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::SessionEventsSetSubscriptionRequest(request) => {
            Some(request.request_id.as_str())
        }
        KnownMessage::SubscriptionReleaseRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::CheckoutCommitRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::CheckoutMergeRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::CheckoutMergeFromBaseRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::CheckoutPullRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::CheckoutPushRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::CheckoutSwitchBranchRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::CheckoutDiscardChangesRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::CheckoutPrStatusRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::ClearAgentAttention(request) => request.request_id.as_deref(),
        KnownMessage::CloseItemsRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::ProjectIconSetRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::ProjectIconGetRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::ProviderSubagentListRequest(request) => Some(request.request_id.as_str()),
        KnownMessage::ProviderSubagentTimelineRequest(request) => Some(request.request_id.as_str()),
        _ => None,
    }
}

impl SessionMessage {
    /// Wraps a `status.server_info` payload.
    #[must_use]
    pub fn server_info(info: ServerInfo) -> Self {
        Self::Known(KnownMessage::Status(StatusMessage {
            payload: StatusPayload::ServerInfo(Box::new(info)),
        }))
    }

    /// Wraps a failure.
    #[must_use]
    pub fn rpc_error(error: crate::rpc::RpcError) -> Self {
        Self::Known(KnownMessage::RpcError(RpcErrorEnvelope::from(error)))
    }

    /// The `type` discriminator, whatever the message is.
    #[must_use]
    // One line per modeled type; the catalog is long by nature.
    #[allow(clippy::too_many_lines)]
    pub fn message_type(&self) -> &str {
        match self {
            Self::Known(known) => match known {
                KnownMessage::Status(_) => "status",
                KnownMessage::RpcError(_) => "rpc_error",
                KnownMessage::ProjectListRequest(_) => "project.list.request",
                KnownMessage::ProjectListResponse(_) => "project.list.response",
                KnownMessage::ProviderSubagentListRequest(_) => {
                    "agent.provider_subagents.list.request"
                }
                KnownMessage::ProviderSubagentListResponse(_) => {
                    "agent.provider_subagents.list.response"
                }
                KnownMessage::ProviderSubagentTimelineRequest(_) => {
                    "agent.provider_subagents.timeline.get.request"
                }
                KnownMessage::ProviderSubagentTimelineResponse(_) => {
                    "agent.provider_subagents.timeline.get.response"
                }
                KnownMessage::ProviderSubagentUpdate(_) => "agent.provider_subagents.update",
                KnownMessage::Ping(_) => "ping",
                KnownMessage::Pong(_) => "pong",
                KnownMessage::FetchAgentsRequest(_) => "fetch_agents_request",
                KnownMessage::FetchAgentsResponse(_) => "fetch_agents_response",
                KnownMessage::AgentUpdate(_) => "agent_update",
                KnownMessage::AgentStream(_) => "agent_stream",
                KnownMessage::TimelineReplacement(_) => "agent.timeline.replacement",
                KnownMessage::GetProvidersSnapshotRequest(_) => "get_providers_snapshot_request",
                KnownMessage::GetProvidersSnapshotResponse(_) => "get_providers_snapshot_response",
                KnownMessage::AgentPermissionRequest(_) => "agent_permission_request",
                KnownMessage::AgentPermissionResolved(_) => "agent_permission_resolved",
                KnownMessage::AgentPermissionResponse(_) => "agent_permission_response",
                KnownMessage::CreateAgentRequest(_) => "create_agent_request",
                KnownMessage::SendAgentMessageRequest(_) => "send_agent_message_request",
                KnownMessage::SendAgentMessageResponse(_) => "send_agent_message_response",
                KnownMessage::CancelAgentRequest(_) => "cancel_agent_request",
                KnownMessage::CancelAgentResponse(_) => "cancel_agent_response",
                KnownMessage::AgentRewindRequest(_) => "agent.rewind.request",
                KnownMessage::AgentRewindResponse(_) => "agent.rewind.response",
                KnownMessage::ArchiveAgentRequest(_) => "archive_agent_request",
                KnownMessage::AgentArchived(_) => "agent_archived",
                KnownMessage::DeleteAgentRequest(_) => "delete_agent_request",
                KnownMessage::AgentDeleted(_) => "agent_deleted",
                KnownMessage::SetAgentModeRequest(_) => "set_agent_mode_request",
                KnownMessage::SetAgentModeResponse(_) => "set_agent_mode_response",
                KnownMessage::SetAgentModelRequest(_) => "set_agent_model_request",
                KnownMessage::SetAgentModelResponse(_) => "set_agent_model_response",
                KnownMessage::SetAgentThinkingRequest(_) => "set_agent_thinking_request",
                KnownMessage::SetAgentThinkingResponse(_) => "set_agent_thinking_response",
                KnownMessage::SetAgentFeatureRequest(_) => "set_agent_feature_request",
                KnownMessage::SetAgentFeatureResponse(_) => "set_agent_feature_response",
                KnownMessage::AgentConfigApplyRequest(_) => "agent.config.apply.request",
                KnownMessage::AgentConfigApplyResponse(_) => "agent.config.apply.response",
                KnownMessage::AgentAttentionRequired(_) => "agent_attention_required",
                KnownMessage::FetchAgentRequest(_) => "fetch_agent_request",
                KnownMessage::FetchAgentResponse(_) => "fetch_agent_response",
                KnownMessage::SetTimelineSubscriptionRequest(_) => {
                    "agent.timeline.set_subscription.request"
                }
                KnownMessage::SetTimelineSubscriptionResponse(_) => {
                    "agent.timeline.set_subscription.response"
                }
                KnownMessage::FetchAgentTimelineRequest(_) => "fetch_agent_timeline_request",
                KnownMessage::FetchAgentTimelineResponse(_) => "fetch_agent_timeline_response",
                KnownMessage::FetchWorkspacesRequest(_) => "fetch_workspaces_request",
                KnownMessage::FetchWorkspacesResponse(_) => "fetch_workspaces_response",
                KnownMessage::ListTerminalsRequest(_) => "list_terminals_request",
                KnownMessage::SubscribeTerminalsRequest(_) => "subscribe_terminals_request",
                KnownMessage::UnsubscribeTerminalsRequest(_) => "unsubscribe_terminals_request",
                KnownMessage::TerminalsChanged(_) => "terminals_changed",
                KnownMessage::CreateTerminalRequest(_) => "create_terminal_request",
                KnownMessage::CreateTerminalResponse(_) => "create_terminal_response",
                KnownMessage::SubscribeTerminalRequest(_) => "subscribe_terminal_request",
                KnownMessage::SubscribeTerminalResponse(_) => "subscribe_terminal_response",
                KnownMessage::UnsubscribeTerminalRequest(_) => "unsubscribe_terminal_request",
                KnownMessage::TerminalInput(_) => "terminal_input",
                KnownMessage::KillTerminalRequest(_) => "kill_terminal_request",
                KnownMessage::KillTerminalResponse(_) => "kill_terminal_response",
                KnownMessage::CaptureTerminalRequest(_) => "capture_terminal_request",
                KnownMessage::CaptureTerminalResponse(_) => "capture_terminal_response",
                KnownMessage::TerminalRenameRequest(_) => "terminal.rename.request",
                KnownMessage::TerminalRenameResponse(_) => "terminal.rename.response",
                KnownMessage::TerminalStreamExit(_) => "terminal_stream_exit",
                KnownMessage::TerminalAttentionRequired(_) => "terminal_attention_required",
                KnownMessage::ListTerminalsResponse(_) => "list_terminals_response",
                KnownMessage::DaemonGetStatusRequest(_) => "daemon.get_status.request",
                KnownMessage::DaemonGetStatusResponse(_) => "daemon.get_status.response",
                KnownMessage::GetDaemonConfigRequest(_) => "get_daemon_config_request",
                KnownMessage::GetDaemonConfigResponse(_) => "get_daemon_config_response",
                KnownMessage::SetDaemonConfigRequest(_) => "set_daemon_config_request",
                KnownMessage::SetDaemonConfigResponse(_) => "set_daemon_config_response",
                KnownMessage::CheckoutStatusRequest(_) => "checkout_status_request",
                KnownMessage::CheckoutStatusResponse(_) => "checkout_status_response",
                KnownMessage::CheckoutDiffGetRequest(_) => "checkout.diff.get.request",
                KnownMessage::CheckoutDiffGetResponse(_) => "checkout.diff.get.response",
                KnownMessage::SubscribeCheckoutDiffRequest(_) => "subscribe_checkout_diff_request",
                KnownMessage::SubscribeCheckoutDiffResponse(_) => {
                    "subscribe_checkout_diff_response"
                }
                KnownMessage::UnsubscribeCheckoutDiffRequest(_) => {
                    "unsubscribe_checkout_diff_request"
                }
                KnownMessage::CheckoutDiffUpdate(_) => "checkout_diff_update",
                other => later_type(other),
            },
            Self::Unrecognized(value) => value
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("unknown"),
        }
    }

    /// Whether this is a modelled `type` whose body failed to match its model.
    #[must_use]
    pub fn is_malformed_known(&self) -> bool {
        matches!(self, Self::Unrecognized(_)) && KnownMessage::TYPES.contains(&self.message_type())
    }

    /// Whether this message expects an answer: it is named as a request (`*.request`,
    /// `*_request`, `*/request`) or carries a top-level `requestId`.
    ///
    /// Anything else is an event, and the daemon never answers an event.
    #[must_use]
    pub fn is_request(&self) -> bool {
        let message_type = self.message_type();
        self.request_id().is_some()
            || message_type.ends_with(".request")
            || message_type.ends_with("_request")
            || message_type.ends_with("/request")
    }

    /// The request id a request carries at its top level, if any.
    #[must_use]
    pub fn request_id(&self) -> Option<&str> {
        let value = match self {
            Self::Known(KnownMessage::ProjectListRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::Ping(ping)) => return Some(ping.request_id.as_str()),
            Self::Known(KnownMessage::FetchAgentsRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::GetProvidersSnapshotRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::CreateAgentRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::SendAgentMessageRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::CancelAgentRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::ArchiveAgentRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::AgentRewindRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::DeleteAgentRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::SetAgentModeRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::SetAgentModelRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::SetAgentThinkingRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::SetAgentFeatureRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::AgentConfigApplyRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::FetchAgentRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::SetTimelineSubscriptionRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::FetchAgentTimelineRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::FetchWorkspacesRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::ListTerminalsRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::SubscribeTerminalsRequest(request)) => {
                return request.request_id.as_deref()
            }
            Self::Known(KnownMessage::CreateTerminalRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::SubscribeTerminalRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::KillTerminalRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::CaptureTerminalRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::TerminalRenameRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::DaemonGetStatusRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::GetDaemonConfigRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::SetDaemonConfigRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::CheckoutStatusRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::CheckoutDiffGetRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(KnownMessage::SubscribeCheckoutDiffRequest(request)) => {
                return Some(request.request_id.as_str())
            }
            Self::Known(known) => return later_request_id(known),
            Self::Unrecognized(value) => value,
        };
        value.get("requestId").and_then(Value::as_str)
    }

    /// Parses a message from JSON.
    ///
    /// # Errors
    /// Fails when the value is not an object at all.
    pub fn from_value(value: Value) -> serde_json::Result<Self> {
        if value.is_object() {
            Ok(serde_json::from_value(value)?)
        } else {
            Err(serde::de::Error::custom(
                "session message must be a JSON object",
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lifecycle::{AgentArchivedPayload, AgentDeletedPayload};

    #[test]
    fn server_info_round_trips_with_the_status_tag() {
        let message = SessionMessage::server_info(ServerInfo::base("srv-1"));
        let json = serde_json::to_value(&message).unwrap();
        assert_eq!(json["type"], "status");
        assert_eq!(json["payload"]["status"], "server_info");
        assert_eq!(json["payload"]["serverId"], "srv-1");
        assert_eq!(
            json["payload"]["protocolVersion"],
            crate::WS_PROTOCOL_VERSION
        );
    }

    #[test]
    fn unknown_messages_survive_untouched() {
        let raw = serde_json::json!({ "type": "some.future.request", "requestId": "abc", "x": 1 });
        let message = SessionMessage::from_value(raw.clone()).unwrap();
        assert_eq!(message.message_type(), "some.future.request");
        assert_eq!(message.request_id(), Some("abc"));
        assert_eq!(serde_json::to_value(&message).unwrap(), raw);
    }

    #[test]
    fn project_list_request_is_recognized() {
        let message = SessionMessage::from_value(serde_json::json!({
            "type": "project.list.request",
            "requestId": "r1"
        }))
        .unwrap();
        assert!(matches!(
            message,
            SessionMessage::Known(KnownMessage::ProjectListRequest(_))
        ));
        assert_eq!(message.request_id(), Some("r1"));
    }

    #[test]
    fn provider_subagent_requests_carry_their_request_id() {
        let list = SessionMessage::from_value(serde_json::json!({
            "type": "agent.provider_subagents.list.request",
            "requestId": "ps-list",
            "parentAgentId": "agt_1"
        }))
        .unwrap();
        assert_eq!(list.request_id(), Some("ps-list"));

        let timeline = SessionMessage::from_value(serde_json::json!({
            "type": "agent.provider_subagents.timeline.get.request",
            "requestId": "ps-timeline",
            "parentAgentId": "agt_1",
            "subagentId": "child-1"
        }))
        .unwrap();
        assert_eq!(timeline.request_id(), Some("ps-timeline"));

        // A request whose body does not match its model still names the request that failed, so
        // the error answer reaches the caller instead of an empty id.
        let malformed = SessionMessage::from_value(serde_json::json!({
            "type": "agent.provider_subagents.list.request",
            "requestId": "ps-bad",
            "parentAgentId": 7
        }))
        .unwrap();
        assert!(malformed.is_malformed_known());
        assert_eq!(malformed.request_id(), Some("ps-bad"));
    }

    #[test]
    fn malformed_known_message_is_distinguished_from_unknown() {
        let malformed = SessionMessage::from_value(serde_json::json!({
            "type": "project.list.request",
            "requestId": "r1",
            "includeArchived": "yes"
        }))
        .unwrap();
        assert!(matches!(malformed, SessionMessage::Unrecognized(_)));
        assert!(malformed.is_malformed_known());

        let unknown =
            SessionMessage::from_value(serde_json::json!({ "type": "agent.list.request" }))
                .unwrap();
        assert!(!unknown.is_malformed_known());
    }

    #[test]
    fn requests_and_events_are_told_apart() {
        let request = |value| SessionMessage::from_value(value).unwrap().is_request();
        assert!(request(serde_json::json!({ "type": "agent.list.request" })));
        assert!(request(
            serde_json::json!({ "type": "open_project_request" })
        ));
        assert!(request(
            serde_json::json!({ "type": "schedule/create" , "requestId": "r" })
        ));
        assert!(!request(serde_json::json!({ "type": "pong" })));
        assert!(!request(serde_json::json!({ "type": "agent_update" })));
    }

    #[test]
    fn session_ping_and_pong_use_the_latency_shapes() {
        let probe = SessionMessage::from_value(serde_json::json!({
            "type": "ping",
            "requestId": "lat-1",
            "clientSentAt": 1_730_000_000_000_i64
        }))
        .unwrap();
        assert!(matches!(
            probe,
            SessionMessage::Known(KnownMessage::Ping(_))
        ));
        assert_eq!(probe.request_id(), Some("lat-1"));

        let timed_reply = SessionMessage::Known(KnownMessage::Pong(PongMessage {
            payload: PongPayload {
                request_id: "lat-1".to_string(),
                client_sent_at: None,
                server_received_at: 10,
                server_sent_at: 11,
            },
        }));
        assert_eq!(
            serde_json::to_value(&timed_reply).unwrap(),
            serde_json::json!({
                "type": "pong",
                "payload": {
                    "requestId": "lat-1",
                    "serverReceivedAt": 10,
                    "serverSentAt": 11
                }
            })
        );
    }

    #[test]
    fn fetch_agents_request_is_recognized_and_carries_its_request_id() {
        let message = SessionMessage::from_value(serde_json::json!({
            "type": "fetch_agents_request",
            "requestId": "agents-1",
            "sort": [{ "key": "updated_at", "direction": "desc" }],
            "page": { "limit": 200 },
            "subscribe": { "subscriptionId": "legacy:1" }
        }))
        .unwrap();
        assert!(matches!(
            message,
            SessionMessage::Known(KnownMessage::FetchAgentsRequest(_))
        ));
        assert_eq!(message.request_id(), Some("agents-1"));
    }

    #[test]
    fn fetch_workspaces_request_is_recognized_and_carries_its_request_id() {
        let message = SessionMessage::from_value(serde_json::json!({
            "type": "fetch_workspaces_request",
            "requestId": "ws-1",
            "sort": [{ "key": "name", "direction": "asc" }],
            "page": { "limit": 200 },
            "subscribe": { "subscriptionId": "legacy:1" }
        }))
        .unwrap();
        assert!(matches!(
            message,
            SessionMessage::Known(KnownMessage::FetchWorkspacesRequest(_))
        ));
        assert_eq!(message.request_id(), Some("ws-1"));
    }

    #[test]
    fn list_terminals_request_is_recognized_and_carries_its_request_id() {
        let message = SessionMessage::from_value(serde_json::json!({
            "type": "list_terminals_request",
            "cwd": "H:/project",
            "requestId": "term-1"
        }))
        .unwrap();
        assert!(matches!(
            message,
            SessionMessage::Known(KnownMessage::ListTerminalsRequest(_))
        ));
        assert_eq!(message.request_id(), Some("term-1"));
    }

    #[test]
    fn daemon_get_status_request_is_recognized_and_carries_its_request_id() {
        let message = SessionMessage::from_value(serde_json::json!({
            "type": "daemon.get_status.request",
            "requestId": "status-1",
            "includeProviders": false
        }))
        .unwrap();
        assert!(matches!(
            message,
            SessionMessage::Known(KnownMessage::DaemonGetStatusRequest(_))
        ));
        assert_eq!(message.request_id(), Some("status-1"));
    }

    #[test]
    fn get_daemon_config_request_is_recognized_and_carries_its_request_id() {
        let message = SessionMessage::from_value(serde_json::json!({
            "type": "get_daemon_config_request",
            "requestId": "cfg-1"
        }))
        .unwrap();
        assert!(matches!(
            message,
            SessionMessage::Known(KnownMessage::GetDaemonConfigRequest(_))
        ));
        assert_eq!(message.request_id(), Some("cfg-1"));
    }

    #[test]
    fn set_daemon_config_request_round_trips_and_is_answered() {
        let request = serde_json::json!({
            "type": "set_daemon_config_request",
            "requestId": "set-1",
            "config": {
                "mcp": { "injectIntoAgents": true },
                "providers": { "claude": { "paseoTools": { "enabled": false } } },
                "removeProviders": ["codex"]
            }
        });
        let message = known(&request);
        assert!(matches!(
            message,
            SessionMessage::Known(KnownMessage::SetDaemonConfigRequest(_))
        ));
        assert_eq!(message.message_type(), "set_daemon_config_request");
        assert!(message.is_request());
        assert_eq!(message.request_id(), Some("set-1"));
        assert_eq!(serde_json::to_value(&message).unwrap(), request);
        assert!(KnownMessage::TYPES.contains(&"set_daemon_config_request"));
    }

    #[test]
    fn set_daemon_config_response_is_modelled_and_carries_the_full_config() {
        let config = serde_json::json!({
            "relay": {
                "enabled": false,
                "requireProtectedSecurity": false,
                "endpoint": null,
                "publicEndpoint": null,
                "useTls": false,
                "publicUseTls": false
            },
            "mcp": { "enabled": true, "injectIntoAgents": true },
            "providers": {},
            "browserTools": { "enabled": false },
            "metadataGeneration": { "providers": [] },
            "autoArchiveAfterMerge": false,
            "enableTerminalAgentHooks": false,
            "appendSystemPrompt": ""
        });
        let response = serde_json::json!({
            "type": "set_daemon_config_response",
            "payload": { "requestId": "set-1", "config": config }
        });
        let message = known(&response);
        assert!(matches!(
            message,
            SessionMessage::Known(KnownMessage::SetDaemonConfigResponse(_))
        ));
        assert_eq!(message.message_type(), "set_daemon_config_response");
        assert!(!message.is_request());
        assert_eq!(message.request_id(), None);
        assert_eq!(serde_json::to_value(&message).unwrap(), response);
        assert!(KnownMessage::TYPES.contains(&"set_daemon_config_response"));
    }

    /// Parses `input`, asserting it is modelled rather than passed through untouched.
    fn known(input: &serde_json::Value) -> SessionMessage {
        let message = SessionMessage::from_value(input.clone()).unwrap();
        assert!(
            matches!(message, SessionMessage::Known(_)),
            "{} is not modelled",
            input["type"]
        );
        message
    }

    #[test]
    fn the_attention_message_round_trips_with_and_without_a_notification() {
        let with_notification = serde_json::json!({
            "type": "agent_attention_required",
            "payload": {
                "agentId": "agt_1",
                "reason": "permission",
                "timestamp": "2026-11-28T00:00:00Z",
                "shouldNotify": true,
                "notification": {
                    "title": "Agent needs permission",
                    "body": "Permission requested.",
                    "data": {
                        "serverId": "srv-1",
                        "workspaceId": "wks_1",
                        "agentId": "agt_1",
                        "reason": "permission"
                    }
                }
            }
        });
        let message = known(&with_notification);
        assert_eq!(message.message_type(), "agent_attention_required");
        assert_eq!(message.request_id(), None);
        assert!(!message.is_request());
        assert_eq!(serde_json::to_value(&message).unwrap(), with_notification);

        let bare = serde_json::json!({
            "type": "agent_attention_required",
            "payload": {
                "agentId": "agt_1",
                "reason": "finished",
                "timestamp": "2026-11-28T00:00:00Z",
                "shouldNotify": true
            }
        });
        let message = known(&bare);
        assert_eq!(serde_json::to_value(&message).unwrap(), bare);
    }

    #[test]
    fn the_thinking_messages_round_trip() {
        let request = serde_json::json!({
            "type": "set_agent_thinking_request",
            "requestId": "think-1",
            "agentId": "agt_1",
            "thinkingOptionId": "high"
        });
        let message = known(&request);
        assert!(message.is_request());
        assert_eq!(message.request_id(), Some("think-1"));
        assert_eq!(serde_json::to_value(&message).unwrap(), request);

        let cleared = serde_json::json!({
            "type": "set_agent_thinking_request",
            "requestId": "think-2",
            "agentId": "agt_1",
            "thinkingOptionId": null
        });
        let message = known(&cleared);
        assert_eq!(serde_json::to_value(&message).unwrap(), cleared);

        let response = serde_json::json!({
            "type": "set_agent_thinking_response",
            "payload": {
                "requestId": "think-1",
                "agentId": "agt_1",
                "accepted": true,
                "error": null,
                "notice": { "type": "warning", "message": "Thinking level applies next turn" }
            }
        });
        let message = known(&response);
        assert!(!message.is_request());
        assert_eq!(serde_json::to_value(&message).unwrap(), response);
    }

    #[test]
    fn the_feature_messages_round_trip() {
        let request = serde_json::json!({
            "type": "set_agent_feature_request",
            "requestId": "feat-1",
            "agentId": "agt_1",
            "featureId": "fast_mode",
            "value": true
        });
        let message = known(&request);
        assert!(message.is_request());
        assert_eq!(message.request_id(), Some("feat-1"));
        assert_eq!(serde_json::to_value(&message).unwrap(), request);

        let response = serde_json::json!({
            "type": "set_agent_feature_response",
            "payload": {
                "requestId": "feat-1",
                "agentId": "agt_1",
                "accepted": false,
                "error": "Feature 'fast_mode' is not supported by this daemon"
            }
        });
        let message = known(&response);
        assert!(!message.is_request());
        assert_eq!(serde_json::to_value(&message).unwrap(), response);
    }

    #[test]
    fn the_config_apply_messages_round_trip_and_keep_omitted_apart_from_null() {
        let request = serde_json::json!({
            "type": "agent.config.apply.request",
            "requestId": "apply-1",
            "agentId": "agt_1",
            "config": {
                "modelId": "claude-opus-5-5",
                "modeId": "plan",
                "thinkingOptionId": "max",
                "featureValues": {},
                "options": {}
            }
        });
        let message = known(&request);
        assert!(message.is_request());
        assert_eq!(message.request_id(), Some("apply-1"));
        assert_eq!(serde_json::to_value(&message).unwrap(), request);

        let cleared = serde_json::json!({
            "type": "agent.config.apply.request",
            "requestId": "apply-2",
            "agentId": "agt_1",
            "config": { "modelId": null, "thinkingOptionId": null }
        });
        let message = known(&cleared);
        assert_eq!(serde_json::to_value(&message).unwrap(), cleared);

        let response = serde_json::json!({
            "type": "agent.config.apply.response",
            "payload": {
                "requestId": "apply-1",
                "agentId": "agt_1",
                "accepted": true,
                "error": null
            }
        });
        let message = known(&response);
        assert!(!message.is_request());
        assert_eq!(serde_json::to_value(&message).unwrap(), response);
    }

    #[test]
    fn the_removal_messages_round_trip_with_their_discriminators() {
        let archive_request = serde_json::json!({
            "type": "archive_agent_request",
            "requestId": "arch-1",
            "agentId": "agt_1"
        });
        let message = known(&archive_request);
        assert_eq!(message.message_type(), "archive_agent_request");
        assert!(message.is_request());
        assert_eq!(message.request_id(), Some("arch-1"));
        assert_eq!(serde_json::to_value(&message).unwrap(), archive_request);

        let archived = serde_json::json!({
            "type": "agent_archived",
            "payload": {
                "agentId": "agt_1",
                "archivedAt": "2026-11-28T00:00:00Z",
                "requestId": "arch-1"
            }
        });
        let message = known(&archived);
        assert_eq!(message.message_type(), "agent_archived");
        assert!(!message.is_request());
        assert_eq!(message.request_id(), None);
        assert_eq!(serde_json::to_value(&message).unwrap(), archived);

        let delete_request = serde_json::json!({
            "type": "delete_agent_request",
            "requestId": "del-1",
            "agentId": "agt_1"
        });
        let message = known(&delete_request);
        assert_eq!(message.message_type(), "delete_agent_request");
        assert!(message.is_request());
        assert_eq!(message.request_id(), Some("del-1"));
        assert_eq!(serde_json::to_value(&message).unwrap(), delete_request);

        let deleted = serde_json::json!({
            "type": "agent_deleted",
            "payload": { "agentId": "agt_1", "requestId": "del-1" }
        });
        let message = known(&deleted);
        assert_eq!(message.message_type(), "agent_deleted");
        assert!(!message.is_request());
        assert_eq!(message.request_id(), None);
        assert_eq!(serde_json::to_value(&message).unwrap(), deleted);
    }

    #[test]
    fn the_removal_notices_pin_their_exact_payloads() {
        let archived = SessionMessage::Known(KnownMessage::AgentArchived(AgentArchivedMessage {
            payload: AgentArchivedPayload {
                agent_id: "agt_1".to_string(),
                archived_at: "2026-11-28T00:00:00Z".to_string(),
                request_id: "arch-1".to_string(),
            },
        }));
        assert_eq!(
            serde_json::to_value(&archived).unwrap(),
            serde_json::json!({
                "type": "agent_archived",
                "payload": {
                    "agentId": "agt_1",
                    "archivedAt": "2026-11-28T00:00:00Z",
                    "requestId": "arch-1"
                }
            })
        );

        let deleted = SessionMessage::Known(KnownMessage::AgentDeleted(AgentDeletedMessage {
            payload: AgentDeletedPayload {
                agent_id: "agt_1".to_string(),
                request_id: "del-1".to_string(),
            },
        }));
        assert_eq!(
            serde_json::to_value(&deleted).unwrap(),
            serde_json::json!({
                "type": "agent_deleted",
                "payload": { "agentId": "agt_1", "requestId": "del-1" }
            })
        );
    }

    #[test]
    fn the_checkout_status_messages_round_trip_with_their_discriminators() {
        let request = serde_json::json!({
            "type": "checkout_status_request",
            "cwd": "H:/ws",
            "requestId": "cs-1"
        });
        let message = known(&request);
        assert_eq!(message.message_type(), "checkout_status_request");
        assert!(message.is_request());
        assert_eq!(message.request_id(), Some("cs-1"));
        assert_eq!(serde_json::to_value(&message).unwrap(), request);

        let not_git = serde_json::json!({
            "type": "checkout_status_response",
            "payload": {
                "cwd": "H:/ws",
                "requestId": "cs-1",
                "error": null,
                "isGit": false,
                "isPaseoOwnedWorktree": false,
                "repoRoot": null,
                "currentBranch": null,
                "isDirty": null,
                "baseRef": null,
                "aheadBehind": null,
                "aheadOfOrigin": null,
                "behindOfOrigin": null,
                "hasRemote": false,
                "remoteUrl": null
            }
        });
        let message = known(&not_git);
        assert_eq!(message.message_type(), "checkout_status_response");
        assert!(!message.is_request());
        assert_eq!(message.request_id(), None);
        assert_eq!(serde_json::to_value(&message).unwrap(), not_git);
    }

    #[test]
    fn the_checkout_diff_messages_round_trip_with_their_discriminators() {
        let request = serde_json::json!({
            "type": "checkout.diff.get.request",
            "cwd": "H:/ws",
            "compare": { "mode": "uncommitted", "ignoreWhitespace": true },
            "requestId": "d-1"
        });
        let message = known(&request);
        assert_eq!(message.message_type(), "checkout.diff.get.request");
        assert!(message.is_request());
        assert_eq!(message.request_id(), Some("d-1"));
        assert_eq!(serde_json::to_value(&message).unwrap(), request);

        let response = serde_json::json!({
            "type": "checkout.diff.get.response",
            "payload": {
                "cwd": "H:/ws",
                "files": [],
                "error": { "code": "NOT_ALLOWED", "message": "not implemented yet" },
                "diffTooLarge": true,
                "requestId": "d-1"
            }
        });
        let message = known(&response);
        assert_eq!(message.message_type(), "checkout.diff.get.response");
        assert!(!message.is_request());
        assert_eq!(message.request_id(), None);
        assert_eq!(serde_json::to_value(&message).unwrap(), response);
    }

    #[test]
    fn the_new_message_types_are_in_the_catalog() {
        for message_type in [
            "archive_agent_request",
            "agent_archived",
            "delete_agent_request",
            "agent_deleted",
            "agent_attention_required",
            "set_agent_thinking_request",
            "set_agent_thinking_response",
            "set_agent_feature_request",
            "set_agent_feature_response",
            "agent.config.apply.request",
            "agent.config.apply.response",
            "checkout_status_request",
            "checkout_status_response",
            "checkout.diff.get.request",
            "checkout.diff.get.response",
            "checkout_commit_request",
            "checkout_commit_response",
            "checkout_merge_request",
            "checkout_merge_response",
            "checkout_merge_from_base_request",
            "checkout_merge_from_base_response",
            "checkout_pull_request",
            "checkout_pull_response",
            "checkout_push_request",
            "checkout_push_response",
            "checkout_switch_branch_request",
            "checkout_switch_branch_response",
            "checkout.discard_changes.request",
            "checkout.discard_changes.response",
        ] {
            assert!(
                KnownMessage::TYPES.contains(&message_type),
                "{message_type} is missing from TYPES"
            );
        }
    }

    /// Unwraps the message of one `{"type":"session","message":{...}}` frame.
    fn session_message(message: &serde_json::Value) -> SessionMessage {
        let text =
            serde_json::to_string(&serde_json::json!({ "type": "session", "message": message }))
                .unwrap();
        match crate::envelope::InboundFrame::from_json(&text).unwrap() {
            crate::envelope::InboundFrame::Session(frame) => frame.message,
            other => panic!("not a session frame: {other:?}"),
        }
    }

    #[test]
    fn the_git_write_requests_parse_from_the_session_envelope() {
        let commit = session_message(&serde_json::json!({
            "type": "checkout_commit_request",
            "cwd": "H:/ws",
            "requestId": "cw-1"
        }));
        assert!(matches!(
            commit,
            SessionMessage::Known(KnownMessage::CheckoutCommitRequest(_))
        ));
        assert_eq!(commit.request_id(), Some("cw-1"));

        let merge = session_message(&serde_json::json!({
            "type": "checkout_merge_request",
            "cwd": "H:/ws",
            "strategy": "squash",
            "requestId": "cw-2"
        }));
        assert!(matches!(
            merge,
            SessionMessage::Known(KnownMessage::CheckoutMergeRequest(_))
        ));
        assert_eq!(merge.request_id(), Some("cw-2"));

        let from_base = session_message(&serde_json::json!({
            "type": "checkout_merge_from_base_request",
            "cwd": "H:/ws",
            "requestId": "cw-3"
        }));
        assert!(matches!(
            from_base,
            SessionMessage::Known(KnownMessage::CheckoutMergeFromBaseRequest(_))
        ));
        assert_eq!(from_base.request_id(), Some("cw-3"));

        let pull = session_message(&serde_json::json!({
            "type": "checkout_pull_request",
            "cwd": "H:/ws",
            "requestId": "cw-4"
        }));
        assert!(matches!(
            pull,
            SessionMessage::Known(KnownMessage::CheckoutPullRequest(_))
        ));
        assert_eq!(pull.request_id(), Some("cw-4"));

        let push = session_message(&serde_json::json!({
            "type": "checkout_push_request",
            "cwd": "H:/ws",
            "requestId": "cw-5"
        }));
        assert!(matches!(
            push,
            SessionMessage::Known(KnownMessage::CheckoutPushRequest(_))
        ));
        assert_eq!(push.request_id(), Some("cw-5"));

        let switched = session_message(&serde_json::json!({
            "type": "checkout_switch_branch_request",
            "cwd": "H:/ws",
            "branch": "feat/x",
            "requestId": "cw-6"
        }));
        assert!(matches!(
            switched,
            SessionMessage::Known(KnownMessage::CheckoutSwitchBranchRequest(_))
        ));
        assert_eq!(switched.request_id(), Some("cw-6"));

        let discard = session_message(&serde_json::json!({
            "type": "checkout.discard_changes.request",
            "cwd": "H:/ws",
            "paths": ["a.txt"],
            "requestId": "cw-7"
        }));
        assert!(matches!(
            discard,
            SessionMessage::Known(KnownMessage::CheckoutDiscardChangesRequest(_))
        ));
        assert_eq!(discard.request_id(), Some("cw-7"));
    }

    #[test]
    fn non_object_is_rejected() {
        assert!(SessionMessage::from_value(serde_json::json!("nope")).is_err());
    }
}

#[cfg(test)]
mod pr_status_tests {
    use serde_json::json;

    use super::{KnownMessage, SessionMessage};

    fn request_message() -> serde_json::Value {
        json!({ "type": "checkout_pr_status_request", "cwd": "H:/ws", "requestId": "pr-1" })
    }

    fn response_message() -> serde_json::Value {
        json!({
            "type": "checkout_pr_status_response",
            "payload": {
                "cwd": "H:/ws",
                "status": null,
                "githubFeaturesEnabled": false,
                "authState": "no_remote",
                "error": null,
                "requestId": "pr-1"
            }
        })
    }

    #[test]
    fn the_pr_status_messages_are_in_the_catalog() {
        for message_type in ["checkout_pr_status_request", "checkout_pr_status_response"] {
            assert!(
                KnownMessage::TYPES.contains(&message_type),
                "{message_type} is missing from TYPES"
            );
        }
    }

    #[test]
    fn the_pr_status_request_is_modelled_and_carries_its_id() {
        let message = SessionMessage::from_value(request_message()).unwrap();
        assert!(matches!(
            message,
            SessionMessage::Known(KnownMessage::CheckoutPrStatusRequest(_))
        ));
        assert_eq!(message.message_type(), "checkout_pr_status_request");
        assert!(message.is_request());
        assert_eq!(message.request_id(), Some("pr-1"));
        assert_eq!(serde_json::to_value(&message).unwrap(), request_message());
    }

    #[test]
    fn the_pr_status_response_is_modelled_without_a_top_level_id() {
        let message = SessionMessage::from_value(response_message()).unwrap();
        assert!(matches!(
            message,
            SessionMessage::Known(KnownMessage::CheckoutPrStatusResponse(_))
        ));
        assert_eq!(message.message_type(), "checkout_pr_status_response");
        assert!(!message.is_request());
        assert_eq!(message.request_id(), None);
        assert_eq!(serde_json::to_value(&message).unwrap(), response_message());
    }
}

#[cfg(test)]
mod p52_family_tests {
    use serde_json::json;

    use super::{KnownMessage, SessionMessage};

    /// Parses `input`, asserting it is modelled rather than passed through untouched.
    fn known(input: &serde_json::Value) -> SessionMessage {
        let message = SessionMessage::from_value(input.clone()).unwrap();
        assert!(
            matches!(message, SessionMessage::Known(_)),
            "{} is not modelled",
            input["type"]
        );
        message
    }

    #[test]
    fn the_new_families_are_in_the_catalog() {
        for message_type in [
            "agent.rewind.request",
            "agent.rewind.response",
            "clear_agent_attention",
            "clear_agent_attention_response",
            "close_items_request",
            "close_items_response",
            "project.icon.set.request",
            "project.icon.set.response",
            "project.icon.get.request",
            "project.icon.get.response",
        ] {
            assert!(
                KnownMessage::TYPES.contains(&message_type),
                "{message_type} is missing from TYPES"
            );
        }
    }

    #[test]
    fn the_rewind_messages_round_trip_and_carry_their_id() {
        let request = json!({
            "type": "agent.rewind.request",
            "requestId": "rewind-1",
            "agentId": "agt_1",
            "messageId": "user-1",
            "mode": "conversation"
        });
        let message = known(&request);
        assert_eq!(message.message_type(), "agent.rewind.request");
        assert!(message.is_request());
        assert_eq!(message.request_id(), Some("rewind-1"));
        assert_eq!(serde_json::to_value(&message).unwrap(), request);

        let response = json!({
            "type": "agent.rewind.response",
            "payload": {
                "requestId": "rewind-1",
                "agentId": "agt_1",
                "ok": false,
                "error": "Rewind mode files is not supported"
            }
        });
        let message = known(&response);
        assert_eq!(message.message_type(), "agent.rewind.response");
        assert!(!message.is_request());
        assert_eq!(serde_json::to_value(&message).unwrap(), response);
    }

    #[test]
    fn the_clear_attention_messages_round_trip_and_carry_their_id() {
        let request = json!({
            "type": "clear_agent_attention",
            "agentId": ["agt_1", "agt_2"],
            "requestId": "clear-1"
        });
        let message = known(&request);
        assert_eq!(message.message_type(), "clear_agent_attention");
        assert!(message.is_request());
        assert_eq!(message.request_id(), Some("clear-1"));
        assert_eq!(serde_json::to_value(&message).unwrap(), request);

        let silent = json!({ "type": "clear_agent_attention", "agentId": "agt_1" });
        let message = known(&silent);
        assert_eq!(message.request_id(), None);
        assert_eq!(serde_json::to_value(&message).unwrap(), silent);

        let response = json!({
            "type": "clear_agent_attention_response",
            "payload": {
                "requestId": "clear-1",
                "agentId": ["agt_1", "agt_2"],
                "agents": []
            }
        });
        let message = known(&response);
        assert_eq!(message.message_type(), "clear_agent_attention_response");
        assert!(!message.is_request());
        assert_eq!(serde_json::to_value(&message).unwrap(), response);
    }

    #[test]
    fn the_close_items_messages_round_trip_and_carry_their_id() {
        let request = json!({
            "type": "close_items_request",
            "agentIds": ["agt_1"],
            "terminalIds": ["term_1"],
            "requestId": "close-1"
        });
        let message = known(&request);
        assert_eq!(message.message_type(), "close_items_request");
        assert!(message.is_request());
        assert_eq!(message.request_id(), Some("close-1"));
        assert_eq!(serde_json::to_value(&message).unwrap(), request);

        let response = json!({
            "type": "close_items_response",
            "payload": {
                "agents": [{ "agentId": "agt_1", "archivedAt": "2026-11-29T00:00:00Z" }],
                "terminals": [{ "terminalId": "term_1", "success": false }],
                "requestId": "close-1"
            }
        });
        let message = known(&response);
        assert_eq!(message.message_type(), "close_items_response");
        assert!(!message.is_request());
        assert_eq!(message.request_id(), None);
        assert_eq!(serde_json::to_value(&message).unwrap(), response);
    }

    #[test]
    fn the_icon_set_messages_round_trip_and_carry_their_ids() {
        let request = json!({
            "type": "project.icon.set.request",
            "projectId": "prj_1",
            "source": { "type": "upload", "data": "aGVsbG8=" },
            "requestId": "icon-1"
        });
        let message = known(&request);
        assert_eq!(message.message_type(), "project.icon.set.request");
        assert!(message.is_request());
        assert_eq!(message.request_id(), Some("icon-1"));
        assert_eq!(serde_json::to_value(&message).unwrap(), request);

        let response = json!({
            "type": "project.icon.set.response",
            "payload": {
                "requestId": "icon-1",
                "projectId": "prj_1",
                "accepted": false,
                "error": "Unsupported or invalid icon file"
            }
        });
        let message = known(&response);
        assert_eq!(message.message_type(), "project.icon.set.response");
        assert!(!message.is_request());
        assert_eq!(serde_json::to_value(&message).unwrap(), response);
    }

    #[test]
    fn the_icon_get_messages_round_trip_and_write_their_nulls() {
        let request = json!({
            "type": "project.icon.get.request",
            "projectId": "prj_1",
            "requestId": "icon-2"
        });
        let message = known(&request);
        assert_eq!(message.message_type(), "project.icon.get.request");
        assert!(message.is_request());
        assert_eq!(message.request_id(), Some("icon-2"));
        assert_eq!(serde_json::to_value(&message).unwrap(), request);

        let stored = json!({
            "type": "project.icon.get.response",
            "payload": {
                "projectId": "prj_1",
                "icon": { "data": "aGVsbG8=", "mimeType": "image/png" },
                "error": null,
                "requestId": "icon-2"
            }
        });
        let message = known(&stored);
        assert_eq!(message.message_type(), "project.icon.get.response");
        assert_eq!(serde_json::to_value(&message).unwrap(), stored);

        let absent = json!({
            "type": "project.icon.get.response",
            "payload": {
                "projectId": "prj_1",
                "icon": null,
                "error": null,
                "requestId": "icon-3"
            }
        });
        let message = known(&absent);
        let json = serde_json::to_value(&message).unwrap();
        assert_eq!(json["payload"]["icon"], json!(null));
        assert_eq!(json["payload"]["error"], json!(null));
        assert_eq!(json, absent);
    }
}

#[cfg(test)]
mod terminal_family_tests {
    use serde_json::json;

    use super::{KnownMessage, SessionMessage};

    fn known(input: &serde_json::Value) -> SessionMessage {
        let message = SessionMessage::from_value(input.clone()).unwrap();
        assert!(
            matches!(message, SessionMessage::Known(_)),
            "{} is not modelled",
            input["type"]
        );
        message
    }

    #[test]
    fn the_terminal_family_is_in_the_catalog() {
        for message_type in [
            "list_terminals_request",
            "list_terminals_response",
            "subscribe_terminals_request",
            "unsubscribe_terminals_request",
            "terminals_changed",
            "create_terminal_request",
            "create_terminal_response",
            "subscribe_terminal_request",
            "subscribe_terminal_response",
            "unsubscribe_terminal_request",
            "terminal_input",
            "kill_terminal_request",
            "kill_terminal_response",
            "capture_terminal_request",
            "capture_terminal_response",
            "terminal.rename.request",
            "terminal.rename.response",
            "terminal_stream_exit",
            "terminal_attention_required",
            "archive_workspace_request",
            "archive_workspace_response",
        ] {
            assert!(
                KnownMessage::TYPES.contains(&message_type),
                "{message_type} is missing from TYPES"
            );
        }
    }

    #[test]
    fn the_terminal_requests_round_trip_and_carry_their_id() {
        let create = json!({
            "type": "create_terminal_request",
            "requestId": "c-1",
            "cwd": "H:/project",
            "workspaceId": "wks_1",
            "size": { "rows": 24, "cols": 80 }
        });
        let message = known(&create);
        assert_eq!(message.message_type(), "create_terminal_request");
        assert!(message.is_request());
        assert_eq!(message.request_id(), Some("c-1"));
        assert_eq!(serde_json::to_value(&message).unwrap(), create);

        let attach = json!({
            "type": "subscribe_terminal_request",
            "terminalId": "term_1",
            "requestId": "s-1",
            "restore": { "mode": "full-snapshot" }
        });
        let message = known(&attach);
        assert_eq!(message.request_id(), Some("s-1"));
        assert_eq!(serde_json::to_value(&message).unwrap(), attach);

        let rename = json!({
            "type": "terminal.rename.request",
            "terminalId": "term_1",
            "title": "Build",
            "requestId": "r-1"
        });
        let message = known(&rename);
        assert_eq!(message.message_type(), "terminal.rename.request");
        assert_eq!(message.request_id(), Some("r-1"));
        assert_eq!(serde_json::to_value(&message).unwrap(), rename);
    }

    #[test]
    fn the_silent_terminal_requests_are_requests_without_an_id() {
        for silent in [
            json!({ "type": "unsubscribe_terminals_request", "cwd": "H:/project" }),
            json!({ "type": "unsubscribe_terminal_request", "terminalId": "term_1" }),
            json!({ "type": "terminal_input", "terminalId": "term_1",
                    "message": { "type": "input", "data": "ls\r" } }),
        ] {
            let message = known(&silent);
            assert_eq!(message.request_id(), None, "{}", silent["type"]);
            assert_eq!(serde_json::to_value(&message).unwrap(), silent);
        }
        assert!(
            known(&json!({ "type": "unsubscribe_terminal_request", "terminalId": "t" }))
                .is_request()
        );
        assert!(!known(&json!({ "type": "terminal_stream_exit",
                "payload": { "terminalId": "t" } }))
        .is_request());
    }

    #[test]
    fn the_terminal_responses_round_trip() {
        let changed = json!({
            "type": "terminals_changed",
            "payload": {
                "subscriptionId": "sub-9",
                "requestId": "t-1",
                "terminals": [{ "id": "term_1", "name": "Terminal 1", "cwd": "H:/project" }]
            }
        });
        let message = known(&changed);
        assert_eq!(message.message_type(), "terminals_changed");
        assert!(!message.is_request());
        assert_eq!(serde_json::to_value(&message).unwrap(), changed);

        let attached = json!({
            "type": "subscribe_terminal_response",
            "payload": {
                "terminalId": "term_1",
                "slot": 7,
                "subscriptionId": "sub-9",
                "error": null,
                "requestId": "s-1"
            }
        });
        let message = known(&attached);
        assert_eq!(message.message_type(), "subscribe_terminal_response");
        assert_eq!(serde_json::to_value(&message).unwrap(), attached);
    }
}
