use gpui::{Hsla, hsla, rgb};

/// macOS Sonoma/Sequoia glassmorphic vibrancy + Windows 11 Acrylic/Mica tokens.
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct ThemeTokens {
    pub is_dark: bool,
    pub canvas: Hsla,
    pub sidebar: Hsla,
    pub surface: Hsla,
    pub surface_raised: Hsla,
    pub border: Hsla,
    pub border_strong: Hsla,
    pub text: Hsla,
    pub text_muted: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_soft: Hsla,
    pub success: Hsla,
    pub success_soft: Hsla,
    pub warning: Hsla,
    pub warning_soft: Hsla,
    pub danger: Hsla,
    pub danger_soft: Hsla,
}

impl ThemeTokens {
    #[must_use]
    pub fn dark() -> Self {
        Self {
            is_dark: true,
            canvas: hsla(0.59, 0.16, 0.08, 0.36),
            sidebar: hsla(0.59, 0.16, 0.10, 0.26),
            surface: hsla(0.59, 0.14, 0.14, 0.46),
            surface_raised: hsla(0.59, 0.12, 0.21, 0.62),
            border: hsla(0.0, 0.0, 1.0, 0.18),
            border_strong: hsla(0.0, 0.0, 1.0, 0.30),
            text: rgb(0xF8FAFC).into(),
            text_muted: rgb(0xCBD5E1).into(),
            accent: rgb(0x0F766E).into(),
            accent_hover: rgb(0x0D9488).into(),
            accent_soft: hsla(0.48, 0.76, 0.38, 0.24),
            success: rgb(0x34D399).into(),
            success_soft: hsla(0.44, 0.65, 0.45, 0.20),
            warning: rgb(0xFBBF24).into(),
            warning_soft: hsla(0.11, 0.85, 0.52, 0.20),
            danger: rgb(0xF87171).into(),
            danger_soft: hsla(0.0, 0.80, 0.58, 0.20),
        }
    }

    #[must_use]
    pub fn light() -> Self {
        Self {
            is_dark: false,
            canvas: hsla(0.58, 0.20, 0.96, 0.42),
            sidebar: hsla(0.58, 0.18, 0.93, 0.32),
            surface: hsla(0.0, 0.0, 1.0, 0.56),
            surface_raised: hsla(0.0, 0.0, 1.0, 0.72),
            border: hsla(0.59, 0.16, 0.15, 0.14),
            border_strong: hsla(0.59, 0.16, 0.15, 0.24),
            text: rgb(0x0F172A).into(),
            text_muted: rgb(0x334155).into(),
            accent: rgb(0x0F766E).into(),
            accent_hover: rgb(0x0D9488).into(),
            accent_soft: hsla(0.48, 0.78, 0.30, 0.15),
            success: rgb(0x059669).into(),
            success_soft: hsla(0.44, 0.68, 0.35, 0.14),
            warning: rgb(0xD97706).into(),
            warning_soft: hsla(0.09, 0.82, 0.45, 0.14),
            danger: rgb(0xDC2626).into(),
            danger_soft: hsla(0.0, 0.74, 0.48, 0.14),
        }
    }
}
