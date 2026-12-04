use paseo_proto::explorer::{ContentEncoding, ExplorerFile, ExplorerMode};
use paseo_proto::files::{FileKind, FileVersion};

use super::{
    BINARY_MESSAGE, FileState, FileView, MAX_HIGHLIGHT_BYTES, MAX_HIGHLIGHT_CHARS, MISSING_MESSAGE,
};
use crate::data::client::ClientCommand;
use crate::data::explorer::{ExplorerAnswer, ExplorerOutcome};
use crate::data::files::FileSubscribed;

fn text_answer(request_id: &str, content: &str) -> ExplorerAnswer {
    ExplorerAnswer {
        request_id: request_id.to_string(),
        cwd: "H:/w".to_string(),
        path: "a.txt".to_string(),
        mode: ExplorerMode::File,
        outcome: Ok(ExplorerOutcome::File(ExplorerFile {
            path: "a.txt".to_string(),
            kind: FileKind::Text,
            encoding: ContentEncoding::Utf8,
            content: Some(content.to_string()),
            mime_type: Some("text/plain".to_string()),
            size: content.len() as u64,
            modified_at: "2026-12-02T00:00:00Z".to_string(),
            revision: Some("1:1".to_string()),
        })),
    }
}

fn ready(revision: &str) -> FileVersion {
    FileVersion::Ready {
        cwd: "H:/w".to_string(),
        path: "a.txt".to_string(),
        size: 5,
        modified_at: "2026-12-02T00:00:00Z".to_string(),
        revision: revision.to_string(),
        kind: paseo_proto::files::FileKind::Text,
        mime_type: "text/plain".to_string(),
    }
}

fn opened() -> (FileState, String) {
    let mut state = FileState::default();
    let commands = state.open("H:/w", "a.txt", Some(4));
    let ClientCommand::ReadFile { request_id, .. } = &commands[0] else {
        panic!("the first command must be the read");
    };
    (state, request_id.clone())
}

#[test]
fn opening_reads_the_file_and_watches_its_version() {
    let mut state = FileState::default();
    let commands = state.open("H:/w", "a.txt", Some(4));
    assert_eq!(commands.len(), 2);
    let ClientCommand::ReadFile {
        request_id,
        cwd,
        path,
        max_bytes,
    } = &commands[0]
    else {
        panic!("the first command must be the read");
    };
    assert_eq!(cwd, "H:/w");
    assert_eq!(path, "a.txt");
    assert_eq!(*max_bytes, Some(4));
    assert!(request_id.starts_with("file-read-"));
    assert!(matches!(commands[1], ClientCommand::SubscribeFile { .. }));
    assert!(matches!(state.view(), FileView::Loading { .. }));
}

#[test]
fn a_small_text_file_is_highlighted() {
    let (mut state, request_id) = opened();
    state.apply_explorer(text_answer(&request_id, "fn main() {}"));
    let FileView::Text {
        content,
        highlighted,
        ..
    } = state.view()
    else {
        panic!("expected text");
    };
    assert_eq!(content, "fn main() {}");
    assert!(highlighted);
}

#[test]
fn a_file_over_the_byte_budget_is_plain() {
    let (mut state, request_id) = opened();
    let content = "a".repeat(usize::try_from(MAX_HIGHLIGHT_BYTES).expect("fits") + 1);
    state.apply_explorer(text_answer(&request_id, &content));
    let FileView::Text { highlighted, .. } = state.view() else {
        panic!("expected text");
    };
    assert!(!highlighted);
}

#[test]
fn a_file_over_the_character_budget_is_plain() {
    let (mut state, request_id) = opened();
    let content = "é".repeat(MAX_HIGHLIGHT_CHARS + 1);
    assert!((content.len() as u64) < MAX_HIGHLIGHT_BYTES);
    state.apply_explorer(text_answer(&request_id, &content));
    let FileView::Text { highlighted, .. } = state.view() else {
        panic!("expected text");
    };
    assert!(!highlighted);
}

#[test]
fn a_binary_file_reports_the_unavailable_message() {
    let (mut state, request_id) = opened();
    state.apply_explorer(ExplorerAnswer {
        request_id,
        cwd: "H:/w".to_string(),
        path: "a.bin".to_string(),
        mode: ExplorerMode::File,
        outcome: Ok(ExplorerOutcome::File(ExplorerFile {
            path: "a.bin".to_string(),
            kind: FileKind::Binary,
            encoding: ContentEncoding::None,
            content: None,
            mime_type: None,
            size: 2,
            modified_at: "2026-12-02T00:00:00Z".to_string(),
            revision: None,
        })),
    });
    assert_eq!(
        state.view(),
        &FileView::Unavailable {
            path: "a.bin".to_string(),
            message: BINARY_MESSAGE.to_string()
        }
    );
}

#[test]
fn an_image_is_decoded_from_base64() {
    let (mut state, request_id) = opened();
    state.apply_explorer(ExplorerAnswer {
        request_id,
        cwd: "H:/w".to_string(),
        path: "a.png".to_string(),
        mode: ExplorerMode::File,
        outcome: Ok(ExplorerOutcome::File(ExplorerFile {
            path: "a.png".to_string(),
            kind: FileKind::Image,
            encoding: ContentEncoding::Base64,
            content: Some("aGk=".to_string()),
            mime_type: Some("image/png".to_string()),
            size: 2,
            modified_at: "2026-12-02T00:00:00Z".to_string(),
            revision: None,
        })),
    });
    let FileView::Image { bytes, mime, .. } = state.view() else {
        panic!("expected an image");
    };
    assert_eq!(bytes, b"hi");
    assert_eq!(mime, "image/png");
}

#[test]
fn a_refused_read_keeps_the_daemon_message() {
    let (mut state, request_id) = opened();
    state.apply_explorer(ExplorerAnswer {
        request_id,
        cwd: "H:/w".to_string(),
        path: "huge.bin".to_string(),
        mode: ExplorerMode::File,
        outcome: Err("File is too large to display".to_string()),
    });
    assert_eq!(
        state.view(),
        &FileView::Unavailable {
            path: "huge.bin".to_string(),
            message: "File is too large to display".to_string()
        }
    );
}

#[test]
fn a_revision_change_requests_the_file_again() {
    let (mut state, _) = opened();
    state.apply_subscribed(FileSubscribed {
        subscription_id: "file-sub-1".to_string(),
        version: ready("1:1"),
    });
    assert!(
        state.apply_changed("file-sub-1", &ready("1:1")).is_empty(),
        "the rendered revision does not read again"
    );
    let commands = state.apply_changed("file-sub-1", &ready("2:2"));
    assert_eq!(commands.len(), 1);
    assert!(matches!(commands[0], ClientCommand::ReadFile { .. }));

    let commands = state.apply_changed("other-sub", &ready("3:3"));
    assert!(commands.is_empty(), "another stream is not this file");
}

#[test]
fn closing_releases_the_stream() {
    let (mut state, _) = opened();
    state.apply_subscribed(FileSubscribed {
        subscription_id: "file-sub-1".to_string(),
        version: ready("1:1"),
    });
    let commands = state.close();
    assert_eq!(commands.len(), 1);
    let ClientCommand::UnsubscribeFile { subscription_id } = &commands[0] else {
        panic!("closing must release the stream");
    };
    assert_eq!(subscription_id, "file-sub-1");
    assert_eq!(state.view(), &FileView::Empty);
}

#[test]
fn an_error_version_keeps_the_daemon_message() {
    let (mut state, _) = opened();
    state.apply_subscribed(FileSubscribed {
        subscription_id: "file-sub-1".to_string(),
        version: ready("1:1"),
    });
    state.apply_changed(
        "file-sub-1",
        &FileVersion::Error {
            cwd: "H:/w".to_string(),
            path: "a.txt".to_string(),
            error: "Requested path is not a file".to_string(),
        },
    );
    assert_eq!(
        state.view(),
        &FileView::Unavailable {
            path: "a.txt".to_string(),
            message: "Requested path is not a file".to_string()
        }
    );
}

#[test]
fn a_connection_loss_drops_the_stream_and_keeps_the_text_readable() {
    let (mut state, request_id) = opened();
    state.apply_explorer(text_answer(&request_id, "fn main() {}"));
    state.apply_subscribed(FileSubscribed {
        subscription_id: "file-sub-1".to_string(),
        version: ready("1:1"),
    });

    state.invalidate();
    assert!(state.reconnect_needed());
    let FileView::Text { content, .. } = state.view() else {
        panic!("the file stays readable");
    };
    assert_eq!(content, "fn main() {}");

    assert!(
        state.apply_changed("file-sub-1", &ready("2:2")).is_empty(),
        "a late version change of the lost stream does not read again"
    );
    state.apply_subscribed(FileSubscribed {
        subscription_id: "file-sub-1".to_string(),
        version: ready("2:2"),
    });
    assert!(
        state.apply_changed("file-sub-1", &ready("3:3")).is_empty(),
        "a late subscription of the lost socket is not adopted"
    );
    state.apply_explorer(text_answer(&request_id, "stale"));
    let FileView::Text { content, .. } = state.view() else {
        panic!("the file stays readable");
    };
    assert_eq!(content, "fn main() {}", "a late read is dropped");

    let commands = state.reissue();
    assert!(!state.reconnect_needed());
    assert_eq!(commands.len(), 2);
    let ClientCommand::ReadFile {
        request_id: fresh_id,
        cwd,
        path,
        max_bytes,
    } = &commands[0]
    else {
        panic!("the reissue reads the open file");
    };
    assert_eq!(cwd, "H:/w");
    assert_eq!(path, "a.txt");
    assert_eq!(*max_bytes, None);
    assert_ne!(*fresh_id, request_id);
    let ClientCommand::SubscribeFile {
        cwd: sub_cwd,
        path: sub_path,
    } = &commands[1]
    else {
        panic!("the reissue watches the open file");
    };
    assert_eq!(sub_cwd, "H:/w");
    assert_eq!(sub_path, "a.txt");

    state.apply_subscribed(FileSubscribed {
        subscription_id: "file-sub-2".to_string(),
        version: ready("2:2"),
    });
    let commands = state.apply_changed("file-sub-2", &ready("3:3"));
    assert_eq!(commands.len(), 1, "the new socket's stream reads again");
    assert!(state.reissue().is_empty(), "nothing is asked twice");
}

#[test]
fn a_close_still_releases_the_stream_and_forgets_the_file() {
    let (mut state, request_id) = opened();
    state.apply_explorer(text_answer(&request_id, "fn main() {}"));
    state.apply_subscribed(FileSubscribed {
        subscription_id: "file-sub-1".to_string(),
        version: ready("1:1"),
    });
    let commands = state.close();
    assert_eq!(commands.len(), 1);
    assert_eq!(state.view(), &FileView::Empty);
}

#[test]
fn a_missing_initial_version_does_not_stay_loading() {
    let (mut state, _) = opened();
    state.apply_subscribed(FileSubscribed {
        subscription_id: "file-sub-1".to_string(),
        version: FileVersion::Missing {
            cwd: "H:/w".to_string(),
            path: "a.txt".to_string(),
        },
    });
    assert_eq!(
        state.view(),
        &FileView::Unavailable {
            path: "a.txt".to_string(),
            message: MISSING_MESSAGE.to_string()
        }
    );
}
