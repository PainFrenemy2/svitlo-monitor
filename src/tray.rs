//! Notification-area icon: drawn at runtime for the current state, plus Windows toasts.

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject, HGDIOBJ,
};
use windows::Win32::UI::HiDpi::GetSystemMetricsForDpi;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, HICON, ICONINFO, SM_CXICON, SM_CXSMICON, WM_APP,
};
use windows::core::{BOOL, Interface, Result};

use crate::gfx::{Align, Canvas, Font, Gfx, Rect};
use crate::theme::Color;

pub const WM_TRAY: u32 = WM_APP + 1;
const ID: u32 = 1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IconState {
    /// No queue chosen or no schedule yet.
    Idle,
    /// Power is on and no outage is near.
    On,
    /// An outage starts in `min` minutes; `alert` = the red phase of the last-minutes blink.
    Soon { min: u32, alert: bool },
    /// Scheduled outage now.
    Off,
}

pub struct Tray {
    hwnd: HWND,
    icon: Option<HICON>,
    drawn: Option<(IconState, i32, bool)>,
    tip: String,
    added: bool,
}

fn put(dst: &mut [u16], s: &str) {
    let mut n = 0;
    for c in s.encode_utf16() {
        if n + 1 >= dst.len() {
            break;
        }
        dst[n] = c;
        n += 1;
    }
    dst[n] = 0;
}

impl Tray {
    pub fn new(hwnd: HWND) -> Tray {
        Tray { hwnd, icon: None, drawn: None, tip: String::new(), added: false }
    }

    fn data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.hwnd, uID: ID, ..Default::default() }
    }

    /// Updates icon and tooltip; re-adds the icon after Explorer restarts.
    pub fn show(&mut self, g: &Gfx, state: IconState, tip: &str, dpi: u32) {
        let size = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, dpi) }.max(16);
        let light = crate::theme::taskbar_light();
        let key = (state, size, light);
        let mut changed = false;
        if (self.drawn != Some(key) || self.icon.is_none())
            && let Ok(icon) = render_icon(g, state, size as u32, light)
        {
            if let Some(old) = self.icon.replace(icon) {
                unsafe {
                    let _ = DestroyIcon(old);
                }
            }
            self.drawn = Some(key);
            changed = true;
        }
        if tip != self.tip {
            self.tip = tip.to_string();
            changed = true;
        }
        if !changed && self.added {
            return;
        }
        let mut nid = self.data();
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = self.icon.unwrap_or_default();
        put(&mut nid.szTip, &self.tip);
        unsafe {
            if !self.added || !Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool() {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                    nid.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                    let _ = Shell_NotifyIconW(NIM_SETVERSION, &nid);
                    self.added = true;
                }
            }
        }
    }

    /// Explorer restarted: the icon must be added again.
    pub fn reset(&mut self) {
        self.added = false;
    }

    /// A Windows notification (toast) from the tray icon.
    pub fn toast(&self, g: &Gfx, title: &str, body: &str, state: IconState, dpi: u32) {
        let size = unsafe { GetSystemMetricsForDpi(SM_CXICON, dpi) }.max(32);
        let big = render_icon(g, state, size as u32, false).ok();
        let mut nid = self.data();
        nid.uFlags = NIF_INFO;
        put(&mut nid.szInfoTitle, title);
        put(&mut nid.szInfo, body);
        nid.dwInfoFlags = NIIF_RESPECT_QUIET_TIME;
        if let Some(icon) = big {
            nid.dwInfoFlags |= NIIF_USER | NIIF_LARGE_ICON;
            nid.hBalloonIcon = icon;
        }
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
            if let Some(icon) = big {
                let _ = DestroyIcon(icon);
            }
        }
    }

    pub fn remove(&mut self) {
        let nid = self.data();
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            if let Some(icon) = self.icon.take() {
                let _ = DestroyIcon(icon);
            }
        }
        self.added = false;
    }
}

/// Draws the icon for `state` into a `size`×`size` canvas.
pub fn draw_icon(c: &Canvas, state: IconState, size: f32, light_taskbar: bool) {
    let s = size;
    let tile = Rect::new(0.0, 0.0, s, s).inset(s * 0.03, s * 0.03);
    let radius = s * 0.24;
    match state {
        IconState::On | IconState::Idle => {
            let (top, bottom) = if state == IconState::On {
                (Color::hex(0x2C3344), Color::hex(0x10131C))
            } else {
                (Color::hex(0x5A5F69), Color::hex(0x3C4048))
            };
            c.round_gradient(tile, radius, top, bottom);
            if !light_taskbar {
                c.round_stroke(tile, radius, Color::hex(0xFFFFFF).alpha(0.16), (s / 16.0).max(1.0));
            }
            let bs = s * 0.98;
            if let Ok(g) = c.g.bolt((s - bs) / 2.0, (s - bs) / 2.0, bs) {
                let g = g.cast().unwrap();
                if state == IconState::On {
                    c.geometry_gradient(&g, tile, Color::hex(0xFFE866), Color::hex(0xFFB000));
                } else {
                    c.geometry(&g, Color::hex(0xC9CCD2));
                }
            }
        }
        IconState::Soon { min, alert } => {
            let (bg, fg) = if alert {
                (Color::hex(0xE5342A), Color::hex(0xFFFFFF))
            } else {
                (Color::hex(0xFFA51F), Color::hex(0x1A1A1A))
            };
            c.round(tile, radius, bg);
            let text = min.to_string();
            let fs = if text.len() >= 2 { s * 0.66 } else { s * 0.78 };
            // Nudge up a little: digits sit on the baseline, without descenders.
            let r = Rect::new(0.0, -s * 0.03, s, s);
            c.text(&text, r, Font::display(fs, 700), fg, Align::Center, Align::Center);
        }
        IconState::Off => {
            c.round(tile, radius, Color::hex(0xE5342A));
            let bs = s * 0.88;
            if let Ok(g) = c.g.bolt((s - bs) / 2.0, (s - bs) / 2.0, bs) {
                c.geometry(&g.cast().unwrap(), Color::hex(0xFFFFFF));
            }
            // Strike-through with a gap so it reads as "no power" even at 16 px.
            let w = (s / 16.0).max(1.0);
            let (x0, y0, x1, y1) = (s * 0.18, s * 0.18, s * 0.82, s * 0.82);
            c.line(x0, y0, x1, y1, Color::hex(0xE5342A), w * 3.4);
            c.line(x0, y0, x1, y1, Color::hex(0xFFFFFF), w * 1.5);
        }
    }
}

pub fn render_icon(g: &Gfx, state: IconState, size: u32, light_taskbar: bool) -> Result<HICON> {
    let off = g.offscreen(size, size, 96.0)?;
    {
        let c = Canvas::new(&off.rt, g)?;
        unsafe { off.rt.BeginDraw() };
        c.clear(Color::hex(0).alpha(0.0));
        draw_icon(&c, state, size as f32, light_taskbar);
        unsafe { off.rt.EndDraw(None, None)? };
    }
    let px = off.pixels()?;
    to_hicon(&px, size as i32)
}

/// Premultiplied BGRA → an alpha icon (icons use straight alpha).
fn to_hicon(px: &[u8], size: i32) -> Result<HICON> {
    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let color = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let dst = std::slice::from_raw_parts_mut(bits as *mut u8, (size * size * 4) as usize);
        for (d, s) in dst.as_chunks_mut::<4>().0.iter_mut().zip(px.as_chunks::<4>().0) {
            let un = |c: u8| crate::gfx::unpremultiply(c, s[3]);
            *d = [un(s[0]), un(s[1]), un(s[2]), s[3]];
        }
        let mask = CreateBitmap(size, size, 1, 1, None);
        let info = ICONINFO { fIcon: BOOL(1), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&info);
        let _ = DeleteObject(HGDIOBJ(color.0));
        let _ = DeleteObject(HGDIOBJ(mask.0));
        icon
    }
}
