//! Theme tokens: light/dark follow the OS appearance unless Settings overrides.

use gpui::{rgb, rgba, Rgba, WindowAppearance};
use sky_core::config::Appearance;

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    #[allow(dead_code)]
    pub dark: bool,
    pub surface: Rgba,
    pub surface_alt: Rgba,
    pub border: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    pub accent: Rgba,
    pub accent_text: Rgba,
    pub danger: Rgba,
    pub amber: Rgba,
    pub hover: Rgba,
    pub focus_ring: Rgba,
    pub overlay_pill: Rgba,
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
                surface: rgb(0x171C27),
                surface_alt: rgb(0x0F131B),
                border: rgba(0x2E3850CC),
                text: rgb(0xF1F5FF),
                muted: rgb(0x9AA7BD),
                accent: rgb(0x2F7BFF),
                accent_text: rgb(0xFFFFFF),
                danger: rgb(0xFF6B6B),
                amber: rgb(0xF5A524),
                hover: rgba(0xFFFFFF14),
                focus_ring: rgb(0x5B9BFF),
                overlay_pill: rgba(0x111827F2),
                overlay_text: rgb(0xFFFFFF),
            }
        } else {
            Self {
                dark,
                surface: rgb(0xFAFCFF),
                surface_alt: rgb(0xEEF3FA),
                border: rgba(0x1F2A4426),
                text: rgb(0x10141C),
                muted: rgb(0x5B667A),
                accent: rgb(0x155EE9),
                accent_text: rgb(0xFFFFFF),
                danger: rgb(0xD92D20),
                amber: rgb(0xB54708),
                hover: rgba(0x10141C0D),
                focus_ring: rgb(0x155EE9),
                overlay_pill: rgba(0x10141CF2),
                overlay_text: rgb(0xFFFFFF),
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
        // Accent differs between light and dark.
        assert_ne!(
            Theme::from_dark(true).accent,
            Theme::from_dark(false).accent
        );
    }
}
