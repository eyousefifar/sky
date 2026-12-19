//! Theme tokens: light/dark follow the OS appearance unless Settings overrides.
//!
//! Palette identity (matches docs/assets/readme/{dark,light}.svg):
//! warm ink/paper grounds, amber primary accent, tidal-teal secondary.

use gpui::{rgb, rgba, Rgba, WindowAppearance};
use sky_core::config::Appearance;

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    #[allow(dead_code)]
    pub dark: bool,
    /// Primary card/capsule surface (one tone step above the window ground).
    pub surface: Rgba,
    /// Window/settings ground.
    pub surface_alt: Rgba,
    /// Raised control/input/hover surface.
    pub surface_raised: Rgba,
    pub border: Rgba,
    pub border_strong: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    pub subtle: Rgba,
    /// Primary accent: amber/solar.
    pub accent: Rgba,
    pub accent_text: Rgba,
    pub accent_soft: Rgba,
    /// Text selection background.
    pub selection: Rgba,
    /// Secondary accent: tidal teal (listening/focus/overlay).
    pub accent_2: Rgba,
    pub accent_2_text: Rgba,
    pub accent_2_soft: Rgba,
    pub danger: Rgba,
    pub danger_text: Rgba,
    pub danger_soft: Rgba,
    /// Distinct warning/approval tone.
    pub amber: Rgba,
    pub hover: Rgba,
    pub focus_ring: Rgba,
    pub overlay_pill: Rgba,
    pub overlay_border: Rgba,
    pub overlay_text: Rgba,
}

impl Theme {
    pub fn resolve(setting: Appearance, window_appearance: WindowAppearance) -> Self {
        let dark = match setting {
            Appearance::Light => false,
            Appearance::Dark => true,
            Appearance::System => matches!(
                window_appearance,
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
        };
        Self::from_dark(dark)
    }

    pub fn from_dark(dark: bool) -> Self {
        if dark {
            Self {
                dark,
                surface: rgb(0x111822),
                surface_alt: rgb(0x0A0E13),
                surface_raised: rgb(0x18222F),
                border: rgb(0x22303F),
                border_strong: rgb(0x33465B),
                text: rgb(0xEEF3F8),
                muted: rgb(0x8A99AA),
                subtle: rgb(0x5A6877),
                accent: rgb(0xF2A65A),
                accent_text: rgb(0x111820),
                accent_soft: rgba(0xF2A65A24),
                selection: rgba(0xF2A65A40),
                accent_2: rgb(0x5CD1C2),
                accent_2_text: rgb(0x071412),
                accent_2_soft: rgba(0x5CD1C21F),
                danger: rgb(0xFF6B6B),
                danger_text: rgb(0x220909),
                danger_soft: rgba(0xFF6B6B1F),
                amber: rgb(0xE5B96F),
                hover: rgba(0xFFFFFF0F),
                focus_ring: rgb(0x5CD1C2),
                overlay_pill: rgba(0x0D131AF2),
                overlay_border: rgba(0x5CD1C2CC),
                overlay_text: rgb(0xF5F8FC),
            }
        } else {
            Self {
                dark,
                surface: rgb(0xFBF9F3),
                surface_alt: rgb(0xF5F1E8),
                surface_raised: rgb(0xF0EADF),
                border: rgb(0xD3CBBC),
                border_strong: rgb(0xB9AE9B),
                text: rgb(0x111820),
                muted: rgb(0x55616E),
                subtle: rgb(0x8B8F8A),
                accent: rgb(0xB4531F),
                accent_text: rgb(0xFFF8EF),
                accent_soft: rgba(0xB4531F1A),
                selection: rgba(0xB4531F33),
                accent_2: rgb(0x0F7C72),
                accent_2_text: rgb(0xF3FBF9),
                accent_2_soft: rgba(0x0F7C721A),
                danger: rgb(0xB42318),
                danger_text: rgb(0xFFF8EF),
                danger_soft: rgba(0xB423181A),
                amber: rgb(0x9A5B10),
                hover: rgba(0x1118200A),
                focus_ring: rgb(0x0F7C72),
                overlay_pill: rgba(0x111820F2),
                overlay_border: rgba(0xB4531FCC),
                overlay_text: rgb(0xFFF8EF),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_override_and_system_follow_window() {
        let dark_sys = Theme::resolve(Appearance::System, WindowAppearance::Dark);
        assert!(dark_sys.dark);
        let light_sys = Theme::resolve(Appearance::System, WindowAppearance::Light);
        assert!(!light_sys.dark);
        assert!(Theme::resolve(Appearance::Dark, WindowAppearance::Light).dark);
        assert!(!Theme::resolve(Appearance::Light, WindowAppearance::Dark).dark);
        // Accent and ground differ between light and dark.
        assert_ne!(
            Theme::from_dark(true).accent,
            Theme::from_dark(false).accent
        );
        assert_ne!(
            Theme::from_dark(true).surface_alt,
            Theme::from_dark(false).surface_alt
        );
        // Accent text is high-contrast dark ink on amber in dark mode.
        let dark = Theme::from_dark(true);
        assert_ne!(dark.accent_text, dark.text);
    }
}
