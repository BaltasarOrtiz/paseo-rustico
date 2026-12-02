//! ANSI palette for the embedded terminal.
//!
//! The opencode theme deliberately ships no ANSI colours, so the sixteen base
//! colours and the xterm 256-colour cube are defined here; the default
//! foreground and background come from the active theme.

use rune::Color;

/// sRGB levels of the 6x6x6 colour cube used by the xterm 256-colour palette.
const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];

const DARK_ANSI: [(u8, u8, u8); 16] = [
    (0x28, 0x2c, 0x34),
    (0xe0, 0x6c, 0x75),
    (0x98, 0xc3, 0x79),
    (0xe5, 0xc0, 0x7b),
    (0x61, 0xaf, 0xef),
    (0xc6, 0x78, 0xdd),
    (0x56, 0xb6, 0xc2),
    (0xab, 0xb2, 0xbf),
    (0x5c, 0x63, 0x70),
    (0xe0, 0x6c, 0x75),
    (0x98, 0xc3, 0x79),
    (0xe5, 0xc0, 0x7b),
    (0x61, 0xaf, 0xef),
    (0xc6, 0x78, 0xdd),
    (0x56, 0xb6, 0xc2),
    (0xff, 0xff, 0xff),
];

const LIGHT_ANSI: [(u8, u8, u8); 16] = [
    (0x38, 0x3a, 0x42),
    (0xe4, 0x56, 0x49),
    (0x50, 0xa1, 0x4f),
    (0xc1, 0x84, 0x01),
    (0x40, 0x78, 0xf2),
    (0xa6, 0x26, 0xa4),
    (0x01, 0x84, 0xbc),
    (0xa0, 0xa1, 0xa7),
    (0x4f, 0x52, 0x5e),
    (0xe0, 0x6c, 0x75),
    (0x98, 0xc3, 0x79),
    (0xe5, 0xc0, 0x7b),
    (0x61, 0xaf, 0xef),
    (0xc6, 0x78, 0xdd),
    (0x56, 0xb6, 0xc2),
    (0x09, 0x0a, 0x0f),
];

/// The sixteen ANSI colours plus the default foreground and background.
#[derive(Debug, Clone, PartialEq)]
pub struct AnsiPalette {
    /// ANSI colours 0-7 followed by their bright variants 8-15.
    pub colors: [Color; 16],
    /// Colour of text without an explicit foreground.
    pub foreground: Color,
    /// Colour behind text without an explicit background.
    pub background: Color,
}

/// Builds a colour from 8-bit sRGB channels.
#[must_use]
pub fn rgb8(red: u8, green: u8, blue: u8) -> Color {
    Color {
        r: srgb_to_linear(red),
        g: srgb_to_linear(green),
        b: srgb_to_linear(blue),
        a: 1.0,
    }
}

fn srgb_to_linear(channel: u8) -> f32 {
    let value = f32::from(channel) / 255.0;
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn from_table(table: &[(u8, u8, u8); 16]) -> [Color; 16] {
    table.map(|(red, green, blue)| rgb8(red, green, blue))
}

impl AnsiPalette {
    /// Palette used when the shell renders dark.
    #[must_use]
    pub fn dark() -> Self {
        Self {
            colors: from_table(&DARK_ANSI),
            foreground: rgb8(0xab, 0xb2, 0xbf),
            background: rgb8(0x1e, 0x21, 0x27),
        }
    }

    /// Palette used when the shell renders light.
    #[must_use]
    pub fn light() -> Self {
        Self {
            colors: from_table(&LIGHT_ANSI),
            foreground: rgb8(0x38, 0x3a, 0x42),
            background: rgb8(0xfa, 0xfa, 0xfa),
        }
    }

    /// Replaces the default foreground and background with theme colours.
    #[must_use]
    pub fn with_defaults(self, foreground: Color, background: Color) -> Self {
        Self {
            foreground,
            background,
            ..self
        }
    }

    /// Resolves one parser colour, falling back to `default` for `Color::Default`.
    #[must_use]
    pub fn resolve(&self, color: vt100::Color, default: Color) -> Color {
        match color {
            vt100::Color::Default => default,
            vt100::Color::Idx(index) if index < 16 => self.colors[usize::from(index)],
            vt100::Color::Idx(index) => xterm_256(index),
            vt100::Color::Rgb(red, green, blue) => rgb8(red, green, blue),
        }
    }
}

/// One of the cube colours or greys of the xterm 256-colour palette.
///
/// Indices below 16 are palette entries; callers resolve those through
/// [`AnsiPalette::resolve`] and this function reports black for them.
#[must_use]
pub fn xterm_256(index: u8) -> Color {
    if index < 16 {
        return Color::BLACK;
    }
    if index < 232 {
        let offset = u16::from(index) - 16;
        let red = CUBE[usize::from((offset / 36) % 6)];
        let green = CUBE[usize::from((offset / 6) % 6)];
        let blue = CUBE[usize::from(offset % 6)];
        return rgb8(red, green, blue);
    }
    let level = 8 + 10 * (index - 232);
    rgb8(level, level, level)
}

#[cfg(test)]
mod tests;
