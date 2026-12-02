//! Paseo native desktop UI binary entry point.

use paseo_ui::fonts;
use rune::{AppSpec, Cx, El, col, text};

#[derive(Default)]
struct BootState;

fn view(_state: &BootState, cx: &mut Cx<BootState>) -> El {
    let kit = rune_theme_opencode::kit(cx.system_dark());
    col()
        .key("paseo_boot_root")
        .fill(kit.c.bg_base)
        .w_full()
        .h_full()
        .center()
        .child(
            text("Paseo")
                .key("paseo_boot_title")
                .color(kit.c.text_strong),
        )
}

fn main() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();

    rune::run(AppSpec::<BootState> {
        fonts: fonts::FONTS,
        families: fonts::FAMILIES,
        ..AppSpec::new("Paseo", (1120.0, 720.0), BootState::default, view)
    });
}
