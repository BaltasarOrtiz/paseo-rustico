//! Pure tests for the file viewer pane's text.
//!
//! Every string a reader sees comes from a helper in the parent module, so the labels, the
//! budget notice and the header path can be asserted with no window, no runtime and no shell.

use super::{
    BUDGET_LABEL, EMPTY_LABEL, IMAGE_UNAVAILABLE_LABEL, LOADING_LABEL, body_key, body_text,
    budget_notice, header_key, header_path, pane_key, status_detail, status_label, supports_mime,
};
use crate::files::state::FileView;

const PATH: &str = "src/ui/file_view.rs";
const CONTENT: &str = "fn main() {}";

fn text_view(highlighted: bool) -> FileView {
    FileView::Text {
        path: String::from(PATH),
        content: String::from(CONTENT),
        highlighted,
    }
}

fn image_view(mime: &str) -> FileView {
    FileView::Image {
        path: String::from("assets/logo.png"),
        mime: String::from(mime),
        bytes: vec![0x89, 0x50, 0x4e, 0x47],
    }
}

fn loading_view() -> FileView {
    FileView::Loading {
        path: String::from(PATH),
    }
}

fn unavailable_view() -> FileView {
    FileView::Unavailable {
        path: String::from(PATH),
        message: String::from("File is too large to display"),
    }
}

#[test]
fn empty_view_says_no_file_is_selected() {
    let view = FileView::Empty;
    assert_eq!(status_label(&view), Some(EMPTY_LABEL));
    assert_eq!(EMPTY_LABEL, "No file selected");
    assert_eq!(header_path(&view), EMPTY_LABEL);
    assert_eq!(status_detail(&view), None);
    assert_eq!(body_text(&view), None);
    assert_eq!(budget_notice(&view), None);
}

#[test]
fn loading_view_shows_its_path_as_a_subtitle() {
    let view = loading_view();
    assert_eq!(status_label(&view), Some(LOADING_LABEL));
    assert_eq!(LOADING_LABEL, "Loading files...");
    assert_eq!(status_detail(&view), Some(PATH));
    assert_eq!(header_path(&view), PATH);
    assert_eq!(body_text(&view), None);
}

#[test]
fn text_view_has_a_body_and_no_status() {
    let view = text_view(true);
    assert_eq!(status_label(&view), None);
    assert_eq!(status_detail(&view), None);
    assert_eq!(body_text(&view), Some(CONTENT));
    assert_eq!(header_path(&view), PATH);
}

#[test]
fn highlighted_text_carries_no_budget_notice() {
    assert_eq!(budget_notice(&text_view(true)), None);
}

#[test]
fn plain_text_says_it_exceeds_the_highlighting_budget() {
    let view = text_view(false);
    assert_eq!(budget_notice(&view), Some(BUDGET_LABEL));
    assert_eq!(
        BUDGET_LABEL,
        "Plain text: file exceeds the highlighting budget"
    );
    assert_eq!(body_text(&view), Some(CONTENT), "plain text still draws");
    assert_eq!(status_label(&view), None);
}

#[test]
fn decodable_image_is_drawn_without_a_status() {
    let view = image_view("image/png");
    assert_eq!(status_label(&view), None);
    assert_eq!(status_detail(&view), None);
    assert_eq!(body_text(&view), None);
    assert_eq!(header_path(&view), "assets/logo.png");
}

#[test]
fn undecodable_image_reports_its_mime_and_the_limitation() {
    let view = image_view("image/tiff");
    assert_eq!(status_label(&view), Some(IMAGE_UNAVAILABLE_LABEL));
    assert_eq!(IMAGE_UNAVAILABLE_LABEL, "Binary preview unavailable");
    assert_eq!(status_detail(&view), Some("image/tiff"));
}

#[test]
fn unavailable_view_shows_its_message_verbatim() {
    let view = unavailable_view();
    assert_eq!(status_label(&view), Some("File is too large to display"));
    assert_eq!(status_detail(&view), None);
    assert_eq!(header_path(&view), PATH);
    assert_eq!(body_text(&view), None);
}

#[test]
fn mime_support_covers_what_rune_decodes_and_nothing_else() {
    for mime in [
        "image/png",
        "image/apng",
        "image/jpeg",
        "image/gif",
        "image/webp",
        "image/bmp",
        "image/x-icon",
        "image/svg+xml",
    ] {
        assert!(supports_mime(mime), "{mime} decodes natively");
    }
    assert!(
        supports_mime("IMAGE/PNG; charset=binary"),
        "essence is compared case-insensitively and ignores parameters"
    );
    for mime in ["image/tiff", "image/avif", "application/octet-stream", ""] {
        assert!(!supports_mime(mime), "{mime} does not decode natively");
    }
}

#[test]
fn pane_keys_are_distinct_and_namespaced() {
    assert_eq!(pane_key(), "paseo_file_view");
    assert_eq!(header_key(), "paseo_file_view_header");
    assert_eq!(body_key(), "paseo_file_view_body");
    assert_ne!(pane_key(), header_key());
    assert_ne!(header_key(), body_key());
    assert_ne!(pane_key(), body_key());
}
