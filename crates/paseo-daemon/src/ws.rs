//! The protocol socket.
//!
//! Lifecycle of one physical socket:
//!
//! 1. exactly one `hello` within 15 s, or `4001`;
//! 2. protocol version and credentials validated, or `hello.rejected` then `4002`/`4003`;
//! 3. `status.server_info` sent;
//! 4. request/response and event traffic until the socket closes or liveness fails.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use paseo_proto::envelope::{InboundFrame, OutboundFrame, SessionFrame};
use paseo_proto::hello::{Hello, HelloRejected, RejectReason};
use paseo_proto::limits::{CloseCode, HELLO_TIMEOUT_MS, LIVENESS_MAX_MISSES, LIVENESS_PING_MS};
use paseo_proto::project::ProjectListResponse;
use paseo_proto::rpc::{codes, RpcError};
use paseo_proto::session::{KnownMessage, SessionMessage};
use paseo_proto::WS_PROTOCOL_VERSION;

use crate::state::DaemonState;

/// How the handshake ended when it did not succeed.
enum HandshakeFailure {
    /// Close without a protocol answer.
    Close(CloseCode, &'static str),
}

impl HandshakeFailure {
    const fn malformed() -> Self {
        Self::Close(CloseCode::InvalidHello, "invalid hello")
    }
}

/// Serves one socket to completion.
pub async fn handle(mut socket: WebSocket, state: Arc<DaemonState>) {
    let outcome = tokio::time::timeout(
        Duration::from_millis(HELLO_TIMEOUT_MS),
        wait_for_hello(&mut socket),
    )
    .await;

    let hello = match outcome {
        Err(_elapsed) => {
            close(&mut socket, CloseCode::HelloTimeout, "hello timeout").await;
            return;
        }
        Ok(Err(HandshakeFailure::Close(code, reason))) => {
            close(&mut socket, code, reason).await;
            return;
        }
        Ok(Ok(hello)) => hello,
    };

    if hello.protocol_version < WS_PROTOCOL_VERSION {
        let rejected = HelloRejected::new(RejectReason::IncompatibleProtocol);
        let _ = send(&mut socket, &OutboundFrame::HelloRejected(rejected)).await;
        close(
            &mut socket,
            CloseCode::IncompatibleProtocol,
            "incompatible protocol",
        )
        .await;
        return;
    }

    if let Err(reason) = authenticate(&state, &hello) {
        let rejected = HelloRejected::new(reason);
        let _ = send(&mut socket, &OutboundFrame::HelloRejected(rejected)).await;
        close(
            &mut socket,
            CloseCode::InvalidHello,
            "authentication failed",
        )
        .await;
        return;
    }

    tracing::info!(
        client_id = %hello.client_id,
        client_type = ?hello.client_type,
        protocol_version = hello.protocol_version,
        "socket accepted"
    );

    let info = state.server_info().await;
    if !send(&mut socket, &SessionMessage::server_info(info).into()).await {
        return;
    }

    serve_messages(&mut socket, state).await;
}

fn authenticate(state: &DaemonState, hello: &Hello) -> Result<(), RejectReason> {
    let Some(expected) = state.password.as_deref() else {
        return Ok(());
    };
    match hello.auth.as_ref() {
        None => Err(RejectReason::PasswordRequired),
        Some(paseo_proto::hello::Auth::Password { password }) if password == expected => Ok(()),
        Some(_) => Err(RejectReason::IncorrectPassword),
    }
}

async fn wait_for_hello(socket: &mut WebSocket) -> Result<Hello, HandshakeFailure> {
    loop {
        let message = match socket.recv().await {
            Some(Ok(message)) => message,
            Some(Err(error)) => {
                tracing::debug!(%error, "socket failed during the handshake");
                return Err(HandshakeFailure::Close(
                    CloseCode::InvalidHello,
                    "read failed",
                ));
            }
            None => return Err(HandshakeFailure::Close(CloseCode::Normal, "closed")),
        };

        match message {
            Message::Text(text) => match InboundFrame::from_json(text.as_str()) {
                Ok(InboundFrame::Hello(hello)) => return Ok(*hello),
                // A transport ping before the hello is tolerated and ignored.
                Ok(InboundFrame::Ping) => {}
                Ok(_) => return Err(HandshakeFailure::malformed()),
                Err(error) => {
                    tracing::debug!(%error, "unparsable first frame");
                    return Err(HandshakeFailure::malformed());
                }
            },
            Message::Ping(_) | Message::Pong(_) => {}
            Message::Binary(_) => return Err(HandshakeFailure::malformed()),
            Message::Close(_) => return Err(HandshakeFailure::Close(CloseCode::Normal, "closed")),
        }
    }
}

async fn serve_messages(socket: &mut WebSocket, state: Arc<DaemonState>) {
    let mut ticker = tokio::time::interval(Duration::from_millis(LIVENESS_PING_MS));
    let mut awaiting_pong = false;
    let mut misses: u32 = 0;

    loop {
        tokio::select! {
            _ = ticker.tick() => {
                if awaiting_pong {
                    misses += 1;
                    if misses >= LIVENESS_MAX_MISSES {
                        tracing::info!("liveness failed; closing the socket");
                        break;
                    }
                }
                awaiting_pong = true;
                let ping = OutboundFrame::Session(SessionFrame {
                    message: SessionMessage::Unrecognized(serde_json::json!({ "type": "ping" })),
                });
                if !send(socket, &ping).await {
                    break;
                }
            }
            incoming = socket.recv() => {
                let Some(Ok(message)) = incoming else { break };
                awaiting_pong = false;
                misses = 0;

                match message {
                    Message::Text(text) => {
                        if handle_text(socket, &state, text.as_str()).await.is_err() {
                            break;
                        }
                    }
                    Message::Binary(_) => {
                        // No binary family is implemented yet; ignore rather than fail the
                        // socket, because a client may open a terminal stream before one exists.
                        tracing::debug!("ignoring binary frame: no binary family implemented yet");
                    }
                    Message::Ping(_) | Message::Pong(_) => {}
                    Message::Close(_) => break,
                }
            }
        }
    }

    close(socket, CloseCode::Normal, "closing").await;
}

async fn handle_text(
    socket: &mut WebSocket,
    state: &Arc<DaemonState>,
    text: &str,
) -> Result<(), ()> {
    let frame = match InboundFrame::from_json(text) {
        Ok(frame) => frame,
        Err(error) => {
            tracing::debug!(%error, "unparsable frame");
            return Err(());
        }
    };

    match frame {
        InboundFrame::Ping => send(socket, &OutboundFrame::Pong)
            .await
            .then_some(())
            .ok_or(()),
        InboundFrame::RecordingState(_) | InboundFrame::TunnelHello(_) => Ok(()),
        InboundFrame::Hello(_) => {
            // A second hello is a protocol violation.
            tracing::debug!("ignoring a repeated hello");
            Ok(())
        }
        InboundFrame::Session(frame) => {
            if let Some(response) = dispatch(state, &frame.message).await {
                if !send(socket, &response.into()).await {
                    return Err(());
                }
            }
            Ok(())
        }
    }
}

async fn dispatch(state: &Arc<DaemonState>, message: &SessionMessage) -> Option<SessionMessage> {
    match message {
        SessionMessage::Known(KnownMessage::ProjectListRequest(request)) => {
            let mut projects = state.projects.read().await.clone();
            projects.sort_by_cached_key(|project| project.name.to_lowercase());
            Some(SessionMessage::Known(KnownMessage::ProjectListResponse(
                ProjectListResponse::new(request.request_id.clone(), projects),
            )))
        }
        // The legacy session-level ping is answered in kind.
        SessionMessage::Unrecognized(value)
            if value.get("type").and_then(|v| v.as_str()) == Some("ping") =>
        {
            Some(SessionMessage::Unrecognized(
                serde_json::json!({ "type": "pong" }),
            ))
        }
        other => {
            let message_type = other.message_type().to_string();
            let request_id = other.request_id().unwrap_or_default().to_string();
            tracing::debug!(%message_type, "unimplemented message type");
            Some(SessionMessage::rpc_error(
                RpcError::new(
                    request_id,
                    codes::UNSUPPORTED_REQUEST,
                    format!("{message_type} is not implemented yet"),
                )
                .with_request_type(message_type),
            ))
        }
    }
}

async fn send(socket: &mut WebSocket, frame: &OutboundFrame) -> bool {
    let text = match frame.to_json() {
        Ok(text) => text,
        Err(error) => {
            tracing::error!(%error, "a frame could not be serialized");
            return false;
        }
    };
    socket.send(Message::Text(text.into())).await.is_ok()
}

async fn close(socket: &mut WebSocket, code: CloseCode, reason: &'static str) {
    let frame = CloseFrame {
        code: code as u16,
        reason: reason.into(),
    };
    let _ = socket.send(Message::Close(Some(frame))).await;
}
