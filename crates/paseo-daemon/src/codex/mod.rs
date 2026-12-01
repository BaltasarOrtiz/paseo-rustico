//! The Codex provider: a protocol client for `codex app-server`.
//!
//! This module speaks the app-server protocol over a child's stdio. `transport` owns framing,
//! request ids, pending calls with timeouts, child-initiated request dispatch and an ordered
//! close; `session` keeps one long-lived child per agent and turns prompts into
//! `thread/start` + `turn/start`, mapping its notifications onto the timeline this daemon
//! already serves.

pub mod history;
pub mod image_output;
pub mod permissions;
pub mod policy;
pub mod rewind;
pub mod session;
pub mod subagent_cards;
pub mod transport;

pub use session::{
    acquire, preset_for_mode, thread_start_params, turn_start_params, AgentSession, CodexSession,
    ModePreset, SessionError, SharedSession, TurnResult, INTERRUPT_TIMEOUT, TURN_START_TIMEOUT,
};
pub use transport::{
    initialize_params, request_handler, spawn_app_server, CodexConnection, CodexNotification,
    CodexTransport, HandlerFuture, RequestHandler, TransportConfig, TransportError, CLIENT_NAME,
    CLIENT_TITLE, CLIENT_VERSION, CLOSED_MESSAGE, DEFAULT_LINE_LIMIT, DEFAULT_REQUEST_TIMEOUT,
    INITIALIZE_METHOD, INITIALIZE_TIMEOUT, SHUTDOWN_GRACE, STDERR_TAIL_LIMIT,
};
