//! Colours. Follows the Windows app theme (light/dark) and the taskbar theme for the tray icon.

use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::core::w;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn hex(rgb: u32) -> Color {
        Color {
            r: ((rgb >> 16) & 0xFF) as f32 / 255.0,
            g: ((rgb >> 8) & 0xFF) as f32 / 255.0,
            b: (rgb & 0xFF) as f32 / 255.0,
            a: 1.0,
        }
    }

    pub const fn alpha(self, a: f32) -> Color {
        Color { a: self.a * a, ..self }
    }

    /// Linear blend towards `o` by `t` (0 = self, 1 = o).
    pub fn mix(self, o: Color, t: f32) -> Color {
        Color {
            r: self.r + (o.r - self.r) * t,
            g: self.g + (o.g - self.g) * t,
            b: self.b + (o.b - self.b) * t,
            a: self.a + (o.a - self.a) * t,
        }
    }

    /// GDI `COLORREF` (0x00BBGGRR).
    pub fn colorref(self) -> u32 {
        let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
        c(self.r) | c(self.g) << 8 | c(self.b) << 16
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Palette {
    pub dark: bool,
    pub bg: Color,
    pub card: Color,
    pub card2: Color,
    pub stroke: Color,
    pub text: Color,
    pub text2: Color,
    pub text3: Color,
    pub hover: Color,
    pub press: Color,
    pub track: Color,
    pub accent: Color,
    pub on_accent: Color,
    pub green: Color,
    pub orange: Color,
    pub red: Color,
    pub off: Color,
    pub input: Color,
}

pub const DARK: Palette = Palette {
    dark: true,
    bg: Color::hex(0x1C1C1C),
    card: Color::hex(0x282828),
    card2: Color::hex(0x323232),
    stroke: Color::hex(0x3A3A3A),
    text: Color::hex(0xF4F4F4),
    text2: Color::hex(0xC2C2C2),
    text3: Color::hex(0x8C8C8C),
    hover: Color { r: 1.0, g: 1.0, b: 1.0, a: 0.06 },
    press: Color { r: 1.0, g: 1.0, b: 1.0, a: 0.035 },
    track: Color::hex(0x3B3B3B),
    accent: Color::hex(0xFFD23F),
    on_accent: Color::hex(0x1A1A1A),
    green: Color::hex(0x35D07F),
    orange: Color::hex(0xFF9F0A),
    red: Color::hex(0xFF5A4E),
    off: Color::hex(0xFF5A4E),
    input: Color::hex(0x1F1F1F),
};

pub const LIGHT: Palette = Palette {
    dark: false,
    bg: Color::hex(0xF3F3F3),
    card: Color::hex(0xFFFFFF),
    card2: Color::hex(0xF7F7F7),
    stroke: Color::hex(0xE3E3E3),
    text: Color::hex(0x1A1A1A),
    text2: Color::hex(0x5A5A5A),
    text3: Color::hex(0x8A8A8A),
    hover: Color { r: 0.0, g: 0.0, b: 0.0, a: 0.045 },
    press: Color { r: 0.0, g: 0.0, b: 0.0, a: 0.025 },
    track: Color::hex(0xE6E6E6),
    accent: Color::hex(0xFFC83D),
    on_accent: Color::hex(0x1A1A1A),
    green: Color::hex(0x1E9E5A),
    orange: Color::hex(0xE07800),
    red: Color::hex(0xE0362C),
    off: Color::hex(0xF0483E),
    input: Color::hex(0xFFFFFF),
};

fn personalize(value: windows::core::PCWSTR) -> Option<bool> {
    let mut data = 0u32;
    let mut size = 4u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            value,
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut _),
            Some(&mut size),
        )
    };
    r.is_ok().then_some(data != 0)
}

/// Palette for app windows (Settings → Personalisation → Colours → app mode).
pub fn app_palette() -> &'static Palette {
    if personalize(w!("AppsUseLightTheme")).unwrap_or(false) { &LIGHT } else { &DARK }
}

/// Whether the taskbar is light (affects the tray icon's neutral colours).
pub fn taskbar_light() -> bool {
    personalize(w!("SystemUsesLightTheme")).unwrap_or(false)
}
