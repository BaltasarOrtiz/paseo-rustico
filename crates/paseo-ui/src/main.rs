//! Paseo native desktop UI binary entry point.

use paseo_ui::ui;

fn main() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();

    rune::run(ui::app_spec());
}
