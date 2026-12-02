//! Bundled typography for `AppSpec::fonts`: Inter (UI) + `OpenMono` (code, diffs, monospace).

/// Inter (variable, sans) from `rune-theme-opencode` paired with `OpenMono` Regular and Bold
/// (`anomalyco/openmono` `v1.001`, SIL OFL 1.1) for `rune::AppSpec::fonts`.
pub const FONTS: &[&[u8]] = &[
    rune_theme_opencode::FONTS[0],
    include_bytes!("../assets/fonts/OpenMono-Regular.ttf"),
    include_bytes!("../assets/fonts/OpenMono-Bold.ttf"),
];

/// `(sans, mono)` CSS family names passed to `rune::AppSpec::families`.
pub const FAMILIES: (&str, &str) = ("Inter", "OpenMono");

/// SIL Open Font License 1.1 notice for bundled `OpenMono` font files.
pub const OPENMONO_OFL: &str = include_str!("../assets/fonts/OpenMono-OFL.txt");

#[cfg(test)]
mod tests {
    use super::*;
    use rune::text::TextSystem;

    #[test]
    fn families_pair_inter_with_openmono() {
        assert_eq!(FAMILIES, ("Inter", "OpenMono"));
    }

    #[test]
    fn bundled_fonts_include_inter_and_openmono_regular_and_bold_ttfs() {
        assert_eq!(
            FONTS.len(),
            3,
            "expected InterVariable + OpenMono Regular & Bold"
        );
        for (idx, bytes) in FONTS.iter().enumerate() {
            assert!(bytes.len() > 100_000, "font #{idx} unexpectedly small");
            assert_eq!(
                &bytes[..4],
                b"\x00\x01\x00\x00",
                "font #{idx} must start with TrueType sfnt header"
            );
        }
    }

    #[test]
    fn openmono_ofl_license_preserves_required_copyrights() {
        assert!(OPENMONO_OFL.contains("SIL OPEN FONT LICENSE Version 1.1"));
        assert!(OPENMONO_OFL.contains("Renzhi Li"));
        assert!(OPENMONO_OFL.contains("Ahmed Hatem"));
        assert!(OPENMONO_OFL.contains("Anomaly"));
    }

    #[test]
    fn text_system_initializes_without_embedded_fonts() {
        assert!(
            !FONTS.is_empty(),
            "AppSpec::fonts must supply fonts when embedded-fonts is disabled"
        );
        let _ts = TextSystem::new(FONTS, FAMILIES);
    }
}
