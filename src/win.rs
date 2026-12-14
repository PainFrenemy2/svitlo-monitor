//! Window plumbing shared by the panel and the settings window: a software Direct2D target,
//! DPI, mouse tracking and hit zones.

use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
use windows::Win32::Graphics::Direct2D::ID2D1HwndRenderTarget;
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, IDC_ARROW, IDC_HAND, LoadCursorW, SetCursor};

use crate::gfx::{Canvas, Gfx, Rect};
use crate::theme::Palette;
use crate::ui::Ui;

pub fn lparam_xy(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

pub struct Surface<H: Copy + PartialEq> {
    pub hwnd: HWND,
    rt: Option<ID2D1HwndRenderTarget>,
    pub dpi: u32,
    pub hover: Option<H>,
    pub pressed: Option<H>,
    pub mouse: Option<(f32, f32)>,
    pub zones: Vec<(Rect, H)>,
    tracking: bool,
}

impl<H: Copy + PartialEq> Surface<H> {
    pub fn new(hwnd: HWND) -> Self {
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        Surface { hwnd, rt: None, dpi, hover: None, pressed: None, mouse: None, zones: Vec::new(), tracking: false }
    }

    pub fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    pub fn dip(&self, px: i32) -> f32 {
        px as f32 / self.scale()
    }

    fn client_px(&self) -> (u32, u32) {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        ((rc.right - rc.left).max(1) as u32, (rc.bottom - rc.top).max(1) as u32)
    }

    /// Handles WM_PAINT: draws with `draw` and remembers the hit zones it registered.
    pub fn paint(&mut self, g: &Gfx, p: &Palette, draw: impl FnOnce(&mut Ui<H>)) {
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(self.hwnd, &mut ps);
            if self.rt.is_none() {
                let (w, h) = self.client_px();
                self.rt = g.window_target(self.hwnd, w, h, self.dpi as f32).ok();
            }
            if let Some(rt) = self.rt.clone()
                && let Ok(c) = Canvas::new(&rt, g)
            {
                rt.BeginDraw();
                let mut ui = Ui::new(Some(&c), g, p);
                ui.hover = self.hover;
                ui.pressed = self.pressed;
                ui.mouse = self.mouse;
                draw(&mut ui);
                self.zones = std::mem::take(&mut ui.zones);
                if let Err(e) = rt.EndDraw(None, None)
                    && e.code() == D2DERR_RECREATE_TARGET
                {
                    self.rt = None;
                }
            }
            let _ = EndPaint(self.hwnd, &ps);
        }
    }

    pub fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// WM_SIZE
    pub fn resized(&mut self) {
        let (w, h) = self.client_px();
        if let Some(rt) = &self.rt {
            unsafe {
                if rt.Resize(&D2D_SIZE_U { width: w, height: h }).is_err() {
                    self.rt = None;
                }
            }
        }
    }

    /// WM_DPICHANGED
    pub fn set_dpi(&mut self, dpi: u32) {
        self.dpi = dpi.max(96);
        if let Some(rt) = &self.rt {
            unsafe { rt.SetDpi(self.dpi as f32, self.dpi as f32) };
        }
    }

    fn find(&self, x: f32, y: f32) -> Option<H> {
        self.zones.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, h)| *h)
    }

    /// WM_MOUSEMOVE; returns whether a repaint is needed.
    pub fn mouse_move(&mut self, lp: LPARAM, repaint_on_move: bool) -> bool {
        let (x, y) = lparam_xy(lp);
        let pos = (self.dip(x), self.dip(y));
        let moved = self.mouse != Some(pos);
        self.mouse = Some(pos);
        if !self.tracking {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: self.hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
            }
            self.tracking = true;
        }
        let hover = self.find(pos.0, pos.1);
        let changed = hover != self.hover;
        self.hover = hover;
        changed || (repaint_on_move && moved)
    }

    /// WM_MOUSELEAVE
    pub fn mouse_leave(&mut self) {
        self.tracking = false;
        self.mouse = None;
        self.hover = None;
        self.invalidate();
    }

    pub fn button_down(&mut self, lp: LPARAM) {
        let (x, y) = lparam_xy(lp);
        self.pressed = self.find(self.dip(x), self.dip(y));
        if self.pressed.is_some() {
            unsafe { SetCapture(self.hwnd) };
            self.invalidate();
        }
    }

    /// Returns the clicked zone (pressed and released on the same one).
    pub fn button_up(&mut self, lp: LPARAM) -> Option<H> {
        let (x, y) = lparam_xy(lp);
        let target = self.find(self.dip(x), self.dip(y));
        let pressed = self.pressed.take();
        unsafe {
            let _ = ReleaseCapture();
        }
        self.invalidate();
        if pressed.is_some() && pressed == target { target } else { None }
    }

    /// WM_SETCURSOR: hand over clickable things.
    pub fn set_cursor(&self) {
        unsafe {
            let id = if self.hover.is_some() { IDC_HAND } else { IDC_ARROW };
            if let Ok(c) = LoadCursorW(None, id) {
                SetCursor(Some(c));
            }
        }
    }
}
