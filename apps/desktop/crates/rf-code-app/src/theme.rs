//! Design tokens (PIXEL G3: names from v0.1, values from v0.3). Every color, size and radius the
//! views use comes from here; no view writes a hex value. Dark only in G3 (light is G5).

use gpui::{Font, FontFallbacks, FontWeight, Pixels, Rgba, Styled, font, px, rgb, rgba};

// ── color (v0.3 §3.1, opaque) ───────────────────────────────────────────────────────────────

pub fn bg_sidebar() -> Rgba {
    rgb(0x141414)
}
pub fn bg_window() -> Rgba {
    rgb(0x191919)
}
pub fn bg_panel() -> Rgba {
    rgb(0x202020)
}
pub fn bg_raised() -> Rgba {
    rgb(0x2a2a2a)
}
pub fn border_subtle() -> Rgba {
    rgb(0x2c2c2c)
}
pub fn border_control() -> Rgba {
    rgb(0x787878)
}
pub fn text_primary() -> Rgba {
    rgb(0xececec)
}
pub fn text_secondary() -> Rgba {
    rgb(0xa8a8a8)
}
/// Only on `bg.window` and opaque `bg.sidebar` (v0.1 §2.1, v0.2: never on translucent areas).
pub fn text_tertiary() -> Rgba {
    rgb(0x828282)
}
pub fn accent() -> Rgba {
    rgb(0x2a5bf0)
}
/// Links, focus ring, progress.
pub fn accent_text() -> Rgba {
    rgb(0x6e9bff)
}
pub fn warn() -> Rgba {
    rgb(0xe8b866)
}
pub fn warn_bg() -> Rgba {
    rgb(0x2a2418)
}
/// Text on `warn.bg`.
pub fn warn_text() -> Rgba {
    rgb(0xf1e3c4)
}
pub fn danger() -> Rgba {
    rgb(0xff8a80)
}
pub fn success() -> Rgba {
    rgb(0x7fd19a)
}
/// Text on `accent` (Send).
pub fn on_accent() -> Rgba {
    rgb(0xffffff)
}
/// Text selection in the composer: `accent.text` at α0.33.
pub fn selection() -> Rgba {
    rgba(0x6e9bff55)
}
/// No color: the unfocused focus-ring slot, so focus never changes a control's size.
pub fn clear() -> Rgba {
    rgba(0x00000000)
}

// ── translucency (v0.3 §3.2) ────────────────────────────────────────────────────────────────

/// `tint.chrome`: #141414 at α0.90. The floor is 0.90 too: never lower (v0.3 §3.2).
pub fn tint_chrome() -> Rgba {
    rgba(0x141414e6)
}
/// `tint.inset` overlay: white α0.04 over `tint.chrome`.
pub fn tint_inset() -> Rgba {
    rgba(0xffffff0a)
}
/// `tint.inset` border: white α0.10, 1pt.
pub fn tint_inset_border() -> Rgba {
    rgba(0xffffff1a)
}
/// `border.chrome`: white α0.08.
pub fn border_chrome() -> Rgba {
    rgba(0xffffff14)
}

/// `tint.chrome` alpha, kept as a number for the floor test.
#[cfg(test)]
pub const TINT_CHROME_ALPHA: f32 = 0.90;

/// How the window chrome (titlebar, sidebar band, status bar) is drawn. Conversation, composer,
/// approval and code are always opaque (v0.2 option B).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chrome {
    Opaque,
    /// The window is `Blurred`; chrome areas are `tint.chrome` over the blur.
    Translucent,
}

impl Chrome {
    /// Titlebar, status bar and the band around the inset sidebar.
    pub fn bar(self) -> Rgba {
        match self {
            Chrome::Opaque => bg_sidebar(),
            Chrome::Translucent => tint_chrome(),
        }
    }
    /// Fill of the inset sidebar panel, drawn over [`Chrome::bar`].
    pub fn inset(self) -> Rgba {
        match self {
            Chrome::Opaque => bg_sidebar(),
            Chrome::Translucent => tint_inset(),
        }
    }
    /// 1pt border of the inset sidebar panel.
    pub fn inset_border(self) -> Rgba {
        match self {
            Chrome::Opaque => border_subtle(),
            Chrome::Translucent => tint_inset_border(),
        }
    }
    /// Line between chrome and the opaque conversation area.
    pub fn divider(self) -> Rgba {
        match self {
            Chrome::Opaque => border_subtle(),
            Chrome::Translucent => border_chrome(),
        }
    }
    /// Quiet text on chrome: `text.tertiary` only when opaque (never on translucent areas).
    pub fn quiet_text(self) -> Rgba {
        match self {
            Chrome::Opaque => text_tertiary(),
            Chrome::Translucent => text_secondary(),
        }
    }
}

// ── type (v0.1 §2.2) ────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Type {
    pub size: Pixels,
    pub line: Pixels,
    pub weight: FontWeight,
}

pub const TITLE: Type = Type { size: px(15.), line: px(20.), weight: FontWeight::SEMIBOLD };
pub const BODY: Type = Type { size: px(14.), line: px(21.), weight: FontWeight::NORMAL };
pub const LABEL: Type = Type { size: px(13.), line: px(18.), weight: FontWeight::MEDIUM };
pub const META: Type = Type { size: px(12.), line: px(16.), weight: FontWeight::NORMAL };
pub const SECTION: Type = Type { size: px(11.), line: px(14.), weight: FontWeight::SEMIBOLD };
pub const CODE: Type = Type { size: px(13.), line: px(20.), weight: FontWeight::NORMAL };

/// System UI font (SF Pro; Hangul falls back to Apple SD Gothic Neo).
pub const UI_FONT: &str = ".SystemUIFont";
/// Code font: SF Mono, Menlo when it is missing (v0.1 §2.2).
pub const CODE_FONT: &str = "SF Mono";
pub const CODE_FONT_FALLBACK: &str = "Menlo";

/// The code font with its fallback.
pub fn code_font() -> Font {
    Font { fallbacks: Some(FontFallbacks::from_fonts(vec![CODE_FONT_FALLBACK.to_string()])), ..font(CODE_FONT) }
}

impl Type {
    /// Size, line height and weight on any styled element.
    pub fn on<E: Styled>(self, element: E) -> E {
        element.text_size(self.size).line_height(self.line).font_weight(self.weight)
    }
}

// ── space, radius, size (v0.1 §2.3, v0.3) ───────────────────────────────────────────────────

pub const SP1: Pixels = px(4.);
pub const SP2: Pixels = px(8.);
pub const SP3: Pixels = px(12.);
pub const SP4: Pixels = px(16.);
#[allow(dead_code)] // Token from the design scale; no G3 layout uses it yet.
pub const SP6: Pixels = px(24.);

pub const R_CHIP: Pixels = px(6.);
pub const R_CONTROL: Pixels = px(8.);
/// Cards (approval, code block, error) and the composer: 12 (v0.3 §2-f).
pub const R_CARD: Pixels = px(12.);

/// Inset sidebar: 8pt from the window edge, 240 wide, radius 12 (v0.3 §2-a).
pub const SIDEBAR_INSET: Pixels = px(8.);
pub const SIDEBAR_WIDTH: Pixels = px(240.);
/// Settings window (G4-A), fixed size.
pub const SETTINGS_W: f32 = 520.;
pub const SETTINGS_H: f32 = 560.;
/// Space inside the inset panel so rows never need rounded clipping (v0.3 §2-a).
pub const SIDEBAR_PAD: Pixels = px(6.);
/// Session row: 32 with one line (v0.3 §2-c). The two-line 52pt row returns with the folder and
/// branch line in G4-B.
pub const SESSION_ROW_SHORT: Pixels = px(32.);
pub const SELECTED_BAR: Pixels = px(2.);
/// Window titlebar band (traffic lights live in it).
pub const TITLEBAR: Pixels = px(38.);
pub const STATUS_BAR: Pixels = px(24.);
/// Conversation text column (v0.1 §2.3).
pub const CONVERSATION_MAX: Pixels = px(760.);
pub const ICON: Pixels = px(16.);
pub const ICON_META: Pixels = px(12.);
/// Icon button hit area (hover: `bg.raised`, radius 6).
pub const ICON_BUTTON: Pixels = px(24.);
pub const SEND_BUTTON: Pixels = px(28.);
pub const FOCUS_RING: Pixels = px(2.);
/// Neutral and icon-only control height.
pub const CONTROL_H: Pixels = px(28.);
/// A user message bubble is at most this wide.
pub const BUBBLE_MAX: Pixels = px(560.);
/// Top-left of the close button, in window points: inside the inset panel's top row, vertically
/// centred on the titlebar band (14pt buttons, 38pt band).
pub const TRAFFIC_LIGHTS: (f32, f32) = (20., 12.);
/// Room the three traffic lights take, from the window's left edge.
pub const TRAFFIC_LIGHTS_W: Pixels = px(84.);

pub const WINDOW_MIN_W: f32 = 880.;
pub const WINDOW_MIN_H: f32 = 560.;
pub const WINDOW_W: f32 = 1280.;
pub const WINDOW_H: f32 = 800.;

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Rgba) -> f32 {
        let lin = |v: f32| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    }

    fn contrast(a: Rgba, b: Rgba) -> f32 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    /// The v0.3 §3.1 contrast table holds for the values in this file (WCAG 2.x).
    #[test]
    fn opaque_tokens_keep_the_v0_3_contrast() {
        for bg in [bg_sidebar(), bg_window(), bg_panel(), bg_raised()] {
            assert!(contrast(text_primary(), bg) >= 4.5);
            assert!(contrast(text_secondary(), bg) >= 4.5);
            assert!(contrast(accent_text(), bg) >= 4.5);
            assert!(contrast(danger(), bg) >= 4.5);
            assert!(contrast(border_control(), bg) >= 3.0, "controls ≥ 3:1");
        }
        for bg in [bg_sidebar(), bg_window()] {
            assert!(contrast(text_tertiary(), bg) >= 4.5, "tertiary only where it passes");
        }
        assert!(contrast(on_accent(), accent()) >= 4.5);
        assert!(contrast(warn_text(), warn_bg()) >= 4.5);
    }

    #[test]
    fn chrome_tint_is_at_its_floor() {
        const { assert!(TINT_CHROME_ALPHA >= 0.90) };
        assert!((tint_chrome().a - TINT_CHROME_ALPHA).abs() < 0.005);
        assert!(tint_chrome().a >= 0.90 - 0.003, "α 0xe6 = 0.902");
    }
}
