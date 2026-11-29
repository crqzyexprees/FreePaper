//! App themes ("looks"). Each one is a full palette + fonts + background texture,
//! pushed into the Slint `Theme` global. Names are generic art styles; nothing here
//! uses any franchise's logos, characters or artwork.

use slint::{Color, SharedString};

use crate::Look;

/// Texture indices understood by `ui/app.slint`.
const PAPER: i32 = 0;
const METAL: i32 = 1;
const STARS: i32 = 2;
const GRUNGE: i32 = 3;
const GRID: i32 = 4;

pub struct ThemeDef {
    pub id: &'static str,
    pub name: &'static str,
    /// The light/dark counterpart, for themes that have both forms.
    pub pair: Option<&'static str>,
    pub look: fn() -> Look,
}

/// Used when nothing was chosen on first launch; `simple_for` picks light or dark.
pub const DEFAULT: &str = "simple";
/// What installs from before the theme chooser were using.
pub const LEGACY_DEFAULT: &str = "rustic";

/// Simple, in the form matching the system's light/dark setting.
pub fn simple_for(system_dark: bool) -> &'static str {
    if system_dark { "simple-dark" } else { "simple" }
}

pub const THEMES: &[ThemeDef] = &[
    ThemeDef { id: "simple", name: "Simple", pair: Some("simple-dark"), look: simple },
    ThemeDef { id: "simple-dark", name: "Simple Dark", pair: Some("simple"), look: simple_dark },
    ThemeDef { id: "rustic", name: "Rustic Paper", pair: Some("rustic-night"), look: rustic },
    ThemeDef { id: "rustic-night", name: "Rustic Night", pair: Some("rustic"), look: rustic_night },
    ThemeDef { id: "steel", name: "Steel Titan — mecha", pair: None, look: steel },
    ThemeDef { id: "amber-void", name: "Amber Void — deep space", pair: None, look: amber_void },
    ThemeDef { id: "gothic", name: "Crimson Gothic — demon hunter", pair: None, look: gothic },
    ThemeDef { id: "neon", name: "Neon Night — cyberpunk", pair: None, look: neon },
    ThemeDef { id: "wilds", name: "Machine Wilds — primal frontier", pair: None, look: wilds },
];

pub fn index_of(id: &str) -> usize {
    THEMES.iter().position(|t| t.id == id).unwrap_or(0)
}

pub fn get(id: &str) -> &'static ThemeDef {
    &THEMES[index_of(id)]
}

/// 0xRRGGBB, or 0xRRGGBBAA when `with_alpha`.
fn c(rgb: u32) -> Color {
    Color::from_rgb_u8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}
fn ca(rgba: u32) -> Color {
    Color::from_argb_u8(rgba as u8, (rgba >> 24) as u8, (rgba >> 16) as u8, (rgba >> 8) as u8)
}
fn font(name: &str) -> SharedString {
    name.into()
}

/// Plain and quiet: no texture, system-like greys, one blue accent.
fn simple() -> Look {
    Look {
        dark: false,
        bg: c(0xF3F4F6),
        surface: c(0xFFFFFF),
        surface_hi: c(0xFFFFFF),
        line: c(0xD5D9DF),
        text: c(0x1D2129),
        text_soft: c(0x535B68),
        muted: c(0x8A919C),
        primary: c(0x2563EB),
        primary_hi: c(0x3B78F5),
        on_primary: c(0xFFFFFF),
        accent: c(0x2563EB),
        accent_hi: c(0x3B78F5),
        on_accent: c(0xFFFFFF),
        ok: c(0x15803D),
        backdrop: ca(0x0B0D10F2),
        shadow: ca(0x00000022),
        placeholder: c(0xE1E4E9),
        switch_off: c(0xC3C8D0),
        disabled: c(0xE5E7EB),
        scrim: ca(0x0B0D1080),
        heading_font: font("Noto Sans"),
        body_font: font("Noto Sans"),
        texture: PAPER,
        texture_opacity: 0.0,
        radius: 8.0,
    }
}

fn simple_dark() -> Look {
    Look {
        dark: true,
        bg: c(0x17191D),
        surface: c(0x22252B),
        surface_hi: c(0x2B2F36),
        line: c(0x3A3F48),
        text: c(0xE8EAED),
        text_soft: c(0xAEB4BE),
        muted: c(0x7C8490),
        primary: c(0x4F8CFF),
        primary_hi: c(0x6BA0FF),
        on_primary: c(0x0B1220),
        accent: c(0x4F8CFF),
        accent_hi: c(0x6BA0FF),
        on_accent: c(0x0B1220),
        ok: c(0x5FCB85),
        backdrop: ca(0x08090BF2),
        shadow: ca(0x00000066),
        placeholder: c(0x2B2F36),
        switch_off: c(0x3A3F48),
        disabled: c(0x2A2D33),
        scrim: ca(0x05060899),
        heading_font: font("Noto Sans"),
        body_font: font("Noto Sans"),
        texture: PAPER,
        texture_opacity: 0.0,
        radius: 8.0,
    }
}

fn rustic() -> Look {
    Look {
        dark: false,
        bg: c(0xD9BE96),
        surface: c(0xF5EBD7),
        surface_hi: c(0xFBF5EA),
        line: c(0xCDB48E),
        text: c(0x3B2A1A),
        text_soft: c(0x6E563B),
        muted: c(0x8F7B62),
        primary: c(0x3F5132),
        primary_hi: c(0x506842),
        on_primary: c(0xFBF5EA),
        accent: c(0xC9642E),
        accent_hi: c(0xDB7A42),
        on_accent: c(0xFBF5EA),
        ok: c(0x4E6B3A),
        backdrop: ca(0x1F1A14F2),
        shadow: ca(0x3B2A1A40),
        placeholder: c(0xD5BF9A),
        switch_off: c(0xCBB592),
        disabled: c(0xDCCBAD),
        scrim: ca(0x2A21188C),
        heading_font: font("Noto Serif"),
        body_font: font("Noto Sans"),
        texture: PAPER,
        texture_opacity: 0.75,
        radius: 7.0,
    }
}

/// Umber/chocolate background, sand text, burnt-orange accent.
fn rustic_night() -> Look {
    Look {
        dark: true,
        bg: c(0x2A1F17),
        surface: c(0x3A2C21),
        surface_hi: c(0x45352A),
        line: c(0x5C4836),
        text: c(0xF1E4CC),
        text_soft: c(0xCDB898),
        muted: c(0x9A8468),
        primary: c(0x667F4E),
        primary_hi: c(0x78945D),
        on_primary: c(0xFBF5EA),
        accent: c(0xD9733A),
        accent_hi: c(0xE8894F),
        on_accent: c(0xFFF6EC),
        ok: c(0x9DBA78),
        backdrop: ca(0x120D09F2),
        shadow: ca(0x00000070),
        placeholder: c(0x4A3A2C),
        switch_off: c(0x5C4836),
        disabled: c(0x3F3127),
        scrim: ca(0x0E0906A0),
        heading_font: font("Noto Serif"),
        body_font: font("Noto Sans"),
        texture: PAPER,
        texture_opacity: 0.07,
        radius: 7.0,
    }
}

/// Gunmetal and brushed steel, signal red with electric blue.
fn steel() -> Look {
    Look {
        dark: true,
        bg: c(0x1C1F24),
        surface: c(0x2A2F36),
        surface_hi: c(0x343A43),
        line: c(0x4A525C),
        text: c(0xE6E9ED),
        text_soft: c(0xA9B1BA),
        muted: c(0x7D8691),
        primary: c(0xC8262E),
        primary_hi: c(0xE0353D),
        on_primary: c(0xFFFFFF),
        accent: c(0x2F8FE0),
        accent_hi: c(0x4AA3F0),
        on_accent: c(0xFFFFFF),
        ok: c(0x5FBF7A),
        backdrop: ca(0x0E1013F2),
        shadow: ca(0x00000066),
        placeholder: c(0x3A414A),
        switch_off: c(0x4A525C),
        disabled: c(0x3A3F46),
        scrim: ca(0x0A0C0F99),
        heading_font: font("Liberation Sans Narrow"),
        body_font: font("Noto Sans"),
        texture: METAL,
        texture_opacity: 0.10,
        radius: 2.0,
    }
}

/// Black-navy space, warm amber glow, teal instrument light.
fn amber_void() -> Look {
    Look {
        dark: true,
        bg: c(0x0B0F1A),
        surface: c(0x141B2B),
        surface_hi: c(0x1C2538),
        line: c(0x2B3650),
        text: c(0xEDE6D6),
        text_soft: c(0xA7B0C3),
        muted: c(0x6F7A92),
        primary: c(0xE3A43A),
        primary_hi: c(0xF0B955),
        on_primary: c(0x1A1206),
        accent: c(0x3FC1C9),
        accent_hi: c(0x5ED3DA),
        on_accent: c(0x06181A),
        ok: c(0x7FD18B),
        backdrop: ca(0x05070DF2),
        shadow: ca(0x00000080),
        placeholder: c(0x1E2740),
        switch_off: c(0x2B3650),
        disabled: c(0x1F2638),
        scrim: ca(0x02040899),
        heading_font: font("Noto Sans Mono"),
        body_font: font("Noto Sans"),
        texture: STARS,
        texture_opacity: 0.85,
        radius: 10.0,
    }
}

/// Near-black, blood crimson, antique gold, gothic serif.
fn gothic() -> Look {
    Look {
        dark: true,
        bg: c(0x0D0A0B),
        surface: c(0x1A1315),
        surface_hi: c(0x241A1D),
        line: c(0x3D2A2F),
        text: c(0xE9E2DC),
        text_soft: c(0xB3A6A0),
        muted: c(0x7E6F6A),
        primary: c(0x9E1B26),
        primary_hi: c(0xB92531),
        on_primary: c(0xF5EDE8),
        accent: c(0xC9A45C),
        accent_hi: c(0xDAB872),
        on_accent: c(0x1A1206),
        ok: c(0x8FB36A),
        backdrop: ca(0x060405F2),
        shadow: ca(0x000000AA),
        placeholder: c(0x2A1E21),
        switch_off: c(0x3D2A2F),
        disabled: c(0x261C1F),
        scrim: ca(0x050304A6),
        heading_font: font("C059"),
        body_font: font("Noto Sans"),
        texture: GRUNGE,
        texture_opacity: 0.12,
        radius: 3.0,
    }
}

/// Night-city violet, neon yellow, hot magenta, cyan offset shadows, square corners.
fn neon() -> Look {
    Look {
        dark: true,
        bg: c(0x0A0716),
        surface: c(0x140F26),
        surface_hi: c(0x1C1533),
        line: c(0x3A2A66),
        text: c(0xE8F7FF),
        text_soft: c(0x9FB4D6),
        muted: c(0x6B6F9A),
        primary: c(0xFCEE0A),
        primary_hi: c(0xFFF56B),
        on_primary: c(0x0A0716),
        accent: c(0xFF2A6D),
        accent_hi: c(0xFF5A8F),
        on_accent: c(0xFFFFFF),
        ok: c(0x05D9E8),
        backdrop: ca(0x05030CF2),
        shadow: ca(0x05D9E855),
        placeholder: c(0x1C1533),
        switch_off: c(0x3A2A66),
        disabled: c(0x241B40),
        scrim: ca(0x05030CA6),
        heading_font: font("Noto Sans Mono"),
        body_font: font("Noto Sans"),
        texture: GRID,
        texture_opacity: 1.0,
        radius: 0.0,
    }
}

/// Dusk teal, bone and ochre, warm orange with a machine-cyan glow.
fn wilds() -> Look {
    Look {
        dark: true,
        bg: c(0x1E2B2C),
        surface: c(0x2A3A3A),
        surface_hi: c(0x33474A),
        line: c(0x4C6463),
        text: c(0xF1E6D2),
        text_soft: c(0xC3B59A),
        muted: c(0x8E8774),
        primary: c(0xD9662B),
        primary_hi: c(0xEA7A3E),
        on_primary: c(0xFFF5E6),
        accent: c(0x39C6D6),
        accent_hi: c(0x5ED6E3),
        on_accent: c(0x062022),
        ok: c(0x9CC46B),
        backdrop: ca(0x0E1516F2),
        shadow: ca(0x00000066),
        placeholder: c(0x33474A),
        switch_off: c(0x4C6463),
        disabled: c(0x2F3D3E),
        scrim: ca(0x0A1112A0),
        heading_font: font("Caladea"),
        body_font: font("Noto Sans"),
        texture: GRUNGE,
        texture_opacity: 0.10,
        radius: 6.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_unique_and_pairs_exist() {
        let ids: std::collections::HashSet<_> = THEMES.iter().map(|t| t.id).collect();
        assert_eq!(ids.len(), THEMES.len());
        for t in THEMES {
            if let Some(pair) = t.pair {
                assert_eq!(get(pair).pair, Some(t.id), "{} and {} must pair with each other", t.id, pair);
                assert_ne!((t.look)().dark, (get(pair).look)().dark);
            }
        }
        assert_eq!(get("nope").id, DEFAULT);
        assert!((get(simple_for(true)).look)().dark && !(get(simple_for(false)).look)().dark);
        assert!(ids.contains(LEGACY_DEFAULT));
    }

    #[test]
    fn colour_parsing() {
        assert_eq!(c(0x102030), Color::from_rgb_u8(0x10, 0x20, 0x30));
        assert_eq!(ca(0x10203040), Color::from_argb_u8(0x40, 0x10, 0x20, 0x30));
    }

    #[test]
    fn dark_themes_have_light_text() {
        for t in THEMES {
            let l = (t.look)();
            let lum = |c: Color| c.red() as u32 + c.green() as u32 + c.blue() as u32;
            assert_eq!(l.dark, lum(l.text) > lum(l.bg), "{}", t.id);
        }
    }
}
