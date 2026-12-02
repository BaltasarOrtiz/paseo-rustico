//! File viewer pane: the open file, highlighted when it fits the budget.
//!
//! Ledger T9. The pane draws `FileState::view` and reports the states the daemon or the client
//! produced; it never reads a file itself.
//!
//! Images are decoded by Rune's own decoders (`rune::ImageCache`), which run off the event thread
//! and wake the window through the drawn `Pixels` when a decode lands. A mime Rune's native
//! decoders do not read (TIFF, AVIF in this build, an unknown type) is never handed to them: the
//! pane draws the mime and [`IMAGE_UNAVAILABLE_LABEL`] instead, and a decode that fails after
//! being started falls back to the same two lines.

use std::cell::RefCell;
use std::sync::Arc;

use rune::{Color, El, Image, ImageCache, Span, SurfaceFit, col, el, hairline, row, text};
use rune_kit::syntax::{self, SyntaxTheme};
use rune_kit::{Button, Kit};

use super::shell::ShellState;
use super::theme;
use crate::files::state::FileView;

/// Drawn when no file is open.
pub const EMPTY_LABEL: &str = "No file selected";
/// Drawn while a read is in flight.
pub const LOADING_LABEL: &str = "Loading files...";
/// Drawn under body text the highlighter skipped for its size.
pub const BUDGET_LABEL: &str = "Plain text: file exceeds the highlighting budget";
/// Drawn in place of an image this build cannot decode.
pub const IMAGE_UNAVAILABLE_LABEL: &str = "Binary preview unavailable";
/// The header's close control.
const CLOSE_LABEL: &str = "Close";

/// Key of the whole pane.
pub const fn pane_key() -> &'static str {
    "paseo_file_view"
}

/// Key of the pane header row.
pub const fn header_key() -> &'static str {
    "paseo_file_view_header"
}

/// Key of the pane body.
pub const fn body_key() -> &'static str {
    "paseo_file_view_body"
}

const TITLE_KEY: &str = "paseo_file_view_title";
const STATUS_KEY: &str = "paseo_file_view_status";
const DETAIL_KEY: &str = "paseo_file_view_detail";
const BUDGET_KEY: &str = "paseo_file_view_budget";
const CODE_KEY: &str = "paseo_file_view_code";
const IMAGE_KEY: &str = "paseo_file_view_image";
const CLOSE_KEY: &str = "paseo_file_view_close";

/// The point size images are decoded down to, and never up from.
const IMAGE_FIT_POINTS: f32 = 720.0;
/// Bytes sampled at each end of a file to tell a re-read image from the one already decoded.
const IMAGE_SAMPLE: usize = 512;

thread_local! {
    /// The pane's decoder: one per thread, content-addressed inside, so a file shown again on the
    /// next frame hands back the same decode instead of decoding once per frame.
    static IMAGES: ImageCache = ImageCache::new(Arc::new(|| {}));
    /// The last image decoded, with the fingerprint it was decoded from.
    static SHOWN: RefCell<Option<ShownImage>> = const { RefCell::new(None) };
}

/// The image the pane decoded, and the content it came from.
struct ShownImage {
    path: String,
    len: usize,
    stamp: u64,
    image: Image,
}

/// The path the header shows: the file's own path, verbatim, or the empty-state label.
pub fn header_path(view: &FileView) -> &str {
    match view {
        FileView::Empty => EMPTY_LABEL,
        FileView::Loading { path }
        | FileView::Text { path, .. }
        | FileView::Image { path, .. }
        | FileView::Unavailable { path, .. } => path,
    }
}

/// The line that stands where the body would be, when the view carries none.
pub fn status_label(view: &FileView) -> Option<&str> {
    match view {
        FileView::Empty => Some(EMPTY_LABEL),
        FileView::Loading { .. } => Some(LOADING_LABEL),
        FileView::Image { mime, .. } if !supports_mime(mime) => Some(IMAGE_UNAVAILABLE_LABEL),
        FileView::Text { .. } | FileView::Image { .. } => None,
        FileView::Unavailable { message, .. } => Some(message),
    }
}

/// The line under the status label: a loading path, or the mime an image could not be drawn at.
pub fn status_detail(view: &FileView) -> Option<&str> {
    match view {
        FileView::Loading { path } => Some(path),
        FileView::Image { mime, .. } if !supports_mime(mime) => Some(mime),
        FileView::Empty
        | FileView::Image { .. }
        | FileView::Text { .. }
        | FileView::Unavailable { .. } => None,
    }
}

/// The file's text, for a text view.
pub fn body_text(view: &FileView) -> Option<&str> {
    match view {
        FileView::Text { content, .. } => Some(content),
        FileView::Empty
        | FileView::Loading { .. }
        | FileView::Image { .. }
        | FileView::Unavailable { .. } => None,
    }
}

/// The plain-text notice, when highlighting was skipped for the budget.
pub fn budget_notice(view: &FileView) -> Option<&'static str> {
    match view {
        FileView::Text {
            highlighted: false, ..
        } => Some(BUDGET_LABEL),
        FileView::Empty
        | FileView::Loading { .. }
        | FileView::Text { .. }
        | FileView::Image { .. }
        | FileView::Unavailable { .. } => None,
    }
}

/// Whether Rune decodes `mime` natively.
///
/// Rune links its raster codecs on native targets (PNG and APNG, JPEG, GIF, WebP, BMP and ICO)
/// and rasterizes SVG behind the `svg` feature this crate enables; AVIF is off unless its feature
/// is turned on. Anything else is reported rather than silently drawn blank.
pub fn supports_mime(mime: &str) -> bool {
    let essence = mime.split(';').next().unwrap_or_default().trim();
    [
        "image/png",
        "image/apng",
        "image/jpeg",
        "image/jpg",
        "image/gif",
        "image/webp",
        "image/bmp",
        "image/x-ms-bmp",
        "image/vnd.microsoft.icon",
        "image/x-icon",
        "image/svg+xml",
    ]
    .iter()
    .any(|known| essence.eq_ignore_ascii_case(known))
}

/// Draws the open file, or the state that says why there is none.
#[must_use]
pub fn file_view_pane(state: &ShellState, kit: &Kit, dark: bool) -> El {
    let view = state.app.files.view();
    col()
        .key(pane_key())
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(kit.c.page)
        .child(header(view, kit))
        .child(hairline(kit.c.border_muted))
        .child(body(view, kit, dark))
}

/// The header: the path, and the control that releases the file's version stream.
fn header(view: &FileView, kit: &Kit) -> El {
    row()
        .key(header_key())
        .w_full()
        .items_center()
        .gap(8.0)
        .px(12.0)
        .py(6.0)
        .child(
            text(header_path(view))
                .key(TITLE_KEY)
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .nowrap(),
        )
        .child(el().grow(1.0))
        .child(
            Button::new(CLOSE_LABEL)
                .on_press(|state: &mut ShellState| {
                    let commands = state.app.files.close();
                    for command in commands {
                        state.dispatch(command);
                    }
                })
                .build(kit)
                .key(CLOSE_KEY),
        )
}

/// The pane body for the current view.
fn body(view: &FileView, kit: &Kit, dark: bool) -> El {
    match view {
        FileView::Text { .. } => text_body(view, kit),
        FileView::Image { mime, .. } if supports_mime(mime) => image_body(view, kit, dark),
        FileView::Empty
        | FileView::Loading { .. }
        | FileView::Image { .. }
        | FileView::Unavailable { .. } => status_body(view, kit),
    }
    .key(body_key())
}

/// The file's text in a monospace scroll, with the plain-text notice above it when it was not
/// highlighted.
fn text_body(view: &FileView, kit: &Kit) -> El {
    let Some(content) = body_text(view) else {
        return status_body(view, kit);
    };
    let mut column = col().w_full().grow(1.0).min_h(0.0);
    if let Some(notice) = budget_notice(view) {
        column = column.child(
            text(notice)
                .key(BUDGET_KEY)
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .px(12.0)
                .py(6.0),
        );
    }
    column.child(scroll_code(
        header_path(view),
        content,
        budget_notice(view).is_none(),
        kit,
    ))
}

/// The text in a two-axis scroll: no wrapping, so the pane scrolls long lines instead of folding
/// them, and each line shaped on its own so an unchanged file is not reshaped per frame.
fn scroll_code(path: &str, content: &str, highlighted: bool, kit: &Kit) -> El {
    col()
        .key(CODE_KEY)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .items_start()
        .scroll_xy()
        .child(
            text(content)
                .font(theme::mono(kit))
                .color(kit.c.text_base)
                .nowrap()
                .by_line()
                .spans(highlighted_spans(path, content, highlighted, kit))
                .padding(12.0),
        )
}

/// The syntax spans for the text, or none when the highlighter was skipped for the budget.
fn highlighted_spans(path: &str, content: &str, highlighted: bool, kit: &Kit) -> Vec<Span> {
    if !highlighted {
        return Vec::new();
    }
    let highlights = syntax::highlight(syntax::lang_for_path(path), content);
    SyntaxTheme::from_kit(kit).spans(&highlights, 0)
}

/// The state block: the label, and the detail that explains it.
fn status_body(view: &FileView, kit: &Kit) -> El {
    let Some(label) = status_label(view) else {
        return notice_block(EMPTY_LABEL, None, kit.c.text_faint, kit);
    };
    notice_block(label, status_detail(view), status_color(view, kit), kit)
}

/// One label and its optional detail, with the detail in faint monospace.
fn notice_block(label: &str, detail: Option<&str>, color: Color, kit: &Kit) -> El {
    let mut block = col()
        .w_full()
        .gap(4.0)
        .padding(16.0)
        .child(text(label).key(STATUS_KEY).font(kit.ty.small).color(color));
    if let Some(detail) = detail {
        block = block.child(
            text(detail)
                .key(DETAIL_KEY)
                .font(theme::mono(kit))
                .color(kit.c.text_faint)
                .nowrap(),
        );
    }
    block
}

/// The colour a status label draws in: muted for a refusal, faint for an absence.
fn status_color(view: &FileView, kit: &Kit) -> Color {
    match view {
        FileView::Unavailable { .. } | FileView::Image { .. } => kit.c.text_muted,
        FileView::Empty | FileView::Loading { .. } | FileView::Text { .. } => kit.c.text_faint,
    }
}

/// The image, letterboxed in the body; a failed decode falls back to the mime and the notice.
fn image_body(view: &FileView, kit: &Kit, dark: bool) -> El {
    let FileView::Image { path, mime, bytes } = view else {
        return status_body(view, kit);
    };
    let image = decoded_image(path, mime, bytes);
    if image.error().is_some() {
        return notice_block(IMAGE_UNAVAILABLE_LABEL, Some(mime), kit.c.text_muted, kit);
    }
    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .items_center()
        .justify_center()
        .fill(image_backdrop(kit, dark))
        .padding(12.0)
        .child(
            el().key(IMAGE_KEY)
                .w_full()
                .h_full()
                .role("image")
                .label(path.clone())
                .pixels_fit(image.pixels(), SurfaceFit::Fit),
        )
}

/// The letterbox behind an image, so a transparent one does not read as page background.
fn image_backdrop(kit: &Kit, dark: bool) -> Color {
    if dark {
        kit.c.surface_raised
    } else {
        kit.c.page
    }
}

/// The decoded image for `bytes`, reusing the last decode while the content is the same.
fn decoded_image(path: &str, mime: &str, bytes: &[u8]) -> Image {
    let stamp = stamp_of(bytes);
    let cached = SHOWN.with(|shown| {
        shown.borrow().as_ref().and_then(|shown| {
            (shown.path == path && shown.len == bytes.len() && shown.stamp == stamp)
                .then(|| shown.image.clone())
        })
    });
    if let Some(image) = cached {
        return image;
    }
    let image = load_image(mime, bytes);
    SHOWN.with(|shown| {
        *shown.borrow_mut() = Some(ShownImage {
            path: path.to_string(),
            len: bytes.len(),
            stamp,
            image: image.clone(),
        });
    });
    image
}

/// Starts one decode: SVG rasterizes at the fit size, everything else decodes down to it.
fn load_image(mime: &str, bytes: &[u8]) -> Image {
    let bytes = bytes.to_vec();
    IMAGES.with(|cache| {
        if mime
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .eq_ignore_ascii_case("image/svg+xml")
        {
            cache.svg(bytes, IMAGE_FIT_POINTS, 1.0)
        } else {
            cache.load_scaled(bytes, IMAGE_FIT_POINTS, 1.0)
        }
    })
}

/// A cheap content fingerprint: the length and the bytes at both ends, where an image's own
/// header and trailer sit, so a re-read of the same file is told from a different one without
/// hashing every frame.
fn stamp_of(bytes: &[u8]) -> u64 {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    let head = &bytes[..bytes.len().min(IMAGE_SAMPLE)];
    let tail = &bytes[bytes.len().saturating_sub(IMAGE_SAMPLE)..];
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in len.to_le_bytes().iter().chain(head).chain(tail) {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests;
