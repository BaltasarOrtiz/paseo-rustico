//! Palette tests: the ANSI table, the xterm cube and theme overrides.

use super::{AnsiPalette, rgb8, xterm_256};

#[test]
fn rgb8_decodes_srgb_and_stays_opaque() {
    let black = rgb8(0, 0, 0);
    assert!(black.r.abs() < f32::EPSILON);
    assert!(black.r.abs() < 1e-9);
    assert!((black.a - 1.0).abs() < f32::EPSILON);
    let white = rgb8(255, 255, 255);
    assert!((white.r - 1.0).abs() < 1e-6);
    assert!((white.g - 1.0).abs() < 1e-6);
    assert!((white.b - 1.0).abs() < 1e-6);
}

#[test]
fn the_xterm_cube_and_greys_are_exact() {
    assert_eq!(xterm_256(16), rgb8(0, 0, 0));
    assert_eq!(xterm_256(196), rgb8(255, 0, 0));
    assert_eq!(xterm_256(231), rgb8(255, 255, 255));
    assert_eq!(xterm_256(232), rgb8(8, 8, 8));
    assert_eq!(xterm_256(255), rgb8(238, 238, 238));
    assert_eq!(xterm_256(21), rgb8(0, 0, 255));
    assert_ne!(xterm_256(196), xterm_256(21));
    assert_ne!(xterm_256(232), rgb8(0, 0, 0));
    assert_eq!(xterm_256(0), rune::Color::BLACK);
}

#[test]
fn palettes_are_complete_distinct_and_resolvable() {
    let dark = AnsiPalette::dark();
    let light = AnsiPalette::light();
    assert_ne!(dark, light);
    assert_ne!(dark.foreground, dark.background);
    assert_ne!(light.foreground, light.background);
    for (index, color) in dark.colors.iter().enumerate() {
        assert_ne!(
            *color, dark.background,
            "dark colour {index} collapses into the background"
        );
    }
    assert_eq!(
        dark.resolve(vt100::Color::Default, dark.foreground),
        dark.foreground
    );
    assert_eq!(
        dark.resolve(vt100::Color::Idx(3), dark.foreground),
        dark.colors[3]
    );
    assert_eq!(
        dark.resolve(vt100::Color::Idx(196), dark.foreground),
        rgb8(255, 0, 0)
    );
    assert_eq!(
        dark.resolve(vt100::Color::Rgb(1, 2, 3), dark.foreground),
        rgb8(1, 2, 3)
    );
}

#[test]
fn theme_defaults_override_foreground_and_background_only() {
    let palette = AnsiPalette::light().with_defaults(rgb8(9, 9, 9), rgb8(250, 250, 250));
    assert_eq!(palette.foreground, rgb8(9, 9, 9));
    assert_eq!(palette.background, rgb8(250, 250, 250));
    assert_eq!(palette.colors[2], AnsiPalette::light().colors[2]);
}
