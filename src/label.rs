//! State in words on the taskbar, right before the notification area: "Світло до 18:30 /
//! ще 1 год 42 хв". Turns orange before an outage and red during one, so it is noticed
//! without opening anything. With several queues every queue gets its own short line.
//!
//! The text lives in a small layered child window of Explorer's taskbar. Being part of the
//! taskbar, it hides with it for full-screen games and slides with an auto-hiding taskbar;
//! per-pixel alpha lets the taskbar's own material show through.

use std::sync::mpsc::{Sender, channel};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HGDIOBJ, MONITOR_DEFAULTTONEAREST,
    MonitorFromWindow, ReleaseDC, ScreenToClient, SelectObject,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, HWINEVENTHOOK, IUIAutomation, SetWinEventHook, TreeScope_Descendants, UIA_AutomationIdPropertyId,
    UIA_BoundingRectanglePropertyId, UnhookWinEvent,
};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};
use windows_numerics::Matrix3x2;

use crate::app::{App, WM_LABEL_CLOCK, WM_LABEL_LAYOUT, try_app};
use crate::config::LabelOn;
use crate::fmt;
use crate::gfx::{Align, Canvas, Font, Gfx, Rect};
use crate::kyiv::{Date, Now};
use crate::schedule::{Plan, Power, QUEUES, status};
use crate::sys;
use crate::theme::Color;
use crate::tray::{IconState, draw_icon};

pub const CLASS: PCWSTR = w!("SvitloMonitorLabel");

/// An outage this close turns the label red and makes it blink with the tray icon.
pub const ALERT_SECS: i64 = 5 * 60;
/// Lines that fit next to each other (two columns of two); the rest are counted.
pub const MAX_LINES: usize = 4;

// ====================================================================== what it says

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    /// Power on and no outage within the warning time.
    Calm,
    /// An outage starts within the warning time.
    Soon,
    /// An outage starts within five minutes.
    Alert,
    /// No power now.
    Off,
    /// No queue, no data yet.
    Muted,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Line {
    pub queue: Option<usize>,
    pub tone: Tone,
    /// One queue: the first line ("Світло до 18:30") ...
    pub title: String,
    /// ... and the second ("ще 1 год 42 хв").
    pub detail: String,
    /// Several queues: a short phrase after the queue number ("світло до 18:30").
    pub short: String,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Content {
    pub lines: Vec<Line>,
    /// Watched queues that did not fit.
    pub more: usize,
}

impl Content {
    fn has_alert(&self) -> bool {
        self.lines.iter().any(|l| l.tone == Tone::Alert)
    }
}

/// Clock time of an absolute minute: "18:30", "завтра 08:30", "16 грудня 08:30".
fn at(min: i64, today: Date) -> String {
    let day = min.div_euclid(1440);
    let m = min.rem_euclid(1440) as u32;
    let base = today.days();
    if day == base + 1 && m == 0 {
        return "24:00".into();
    }
    match day - base {
        0 => fmt::hm(m),
        1 => format!("завтра {}", fmt::hm(m)),
        _ => format!("{} {}", fmt::day_month(Date::from_days(day)), fmt::hm(m)),
    }
}

/// The state of one queue in words.
pub fn describe(plan: &Plan, q: usize, now: &Now, warn_min: u32) -> Line {
    let st = status(plan, q, now);
    let now_s = now.abs_sec();
    let today = now.date;
    let left = |min: i64| fmt::countdown(min * 60 - now_s);
    let (tone, title, detail, short) = match st.power {
        Power::On => match st.next_off {
            Some((start, _)) => {
                let secs = start * 60 - now_s;
                let until = at(start, today);
                if secs <= warn_min as i64 * 60 {
                    let tone = if secs <= ALERT_SECS { Tone::Alert } else { Tone::Soon };
                    let left = left(start);
                    (tone, format!("Світло до {until}"), format!("вимкнення через {left}"), format!("світло ще {left}"))
                } else {
                    (
                        Tone::Calm,
                        format!("Світло до {until}"),
                        format!("ще {}", left(start)),
                        format!("світло до {until}"),
                    )
                }
            }
            None => (Tone::Calm, "Світло є".into(), "вимкнень у графіку немає".into(), "світло є".into()),
        },
        Power::Off => match (st.until, st.until_known) {
            (Some(u), true) => {
                let until = at(u, today);
                (
                    Tone::Off,
                    format!("Без світла до {until}"),
                    format!("ще {}", left(u)),
                    format!("без світла до {until}"),
                )
            }
            (u, _) => {
                let end = u.unwrap_or((today.days() + 1) * 1440);
                (Tone::Off, "Без світла".into(), format!("щонайменше до {}", at(end, today)), "без світла".into())
            }
        },
        Power::Unknown => (Tone::Muted, "Світло".into(), "графік ще не вийшов".into(), "графіка ще немає".into()),
    };
    Line { queue: Some(q), tone, title, detail, short }
}

fn muted(detail: &str) -> Line {
    Line { queue: None, tone: Tone::Muted, title: "Світло".into(), detail: detail.into(), short: detail.into() }
}

/// What the label shows for the watched queues.
pub fn content(plan: &Plan, queues: &[usize], now: &Now, warn_min: u32, loading: bool) -> Content {
    let lines = if queues.is_empty() {
        vec![muted("оберіть свою чергу")]
    } else if plan.days.is_empty() {
        vec![muted(if loading { "завантаження графіка…" } else { "немає даних" })]
    } else {
        queues.iter().map(|&q| describe(plan, q, now, warn_min)).collect()
    };
    let mut c = Content { lines, more: 0 };
    if c.lines.len() > MAX_LINES {
        c.more = c.lines.len() - (MAX_LINES - 1);
        c.lines.truncate(MAX_LINES - 1);
    }
    c
}

/// "ще 2 черги", "ще 5 черг".
fn more_text(n: usize) -> String {
    let word = match (n % 10, n % 100) {
        (1, r) if r != 11 => "чергу",
        (2..=4, r) if !(12..=14).contains(&r) => "черги",
        _ => "черг",
    };
    format!("ще {n} {word}")
}

// ====================================================================== drawing

/// Colours that read on the taskbar (dark or light), independent of the app theme.
struct Ink {
    text: Color,
    text2: Color,
    muted: Color,
    orange: Color,
    red: Color,
    hover: Color,
}

fn ink(light: bool) -> Ink {
    if light {
        let k = Color::hex(0x1B1B1B);
        Ink {
            text: k,
            text2: k.alpha(0.70),
            muted: k.alpha(0.52),
            orange: Color::hex(0xB45309),
            red: Color::hex(0xC42B1C),
            hover: Color::hex(0).alpha(0.06),
        }
    } else {
        let k = Color::hex(0xFFFFFF);
        Ink {
            text: k,
            text2: k.alpha(0.78),
            muted: k.alpha(0.56),
            orange: Color::hex(0xFFB547),
            red: Color::hex(0xFF7B70),
            hover: k.alpha(0.08),
        }
    }
}

/// Background wash for states that need attention; `blink` alternates the last minutes.
fn wash(tone: Tone, light: bool, blink: bool) -> Option<Color> {
    let orange = Color::hex(0xFF9F0A).alpha(if light { 0.24 } else { 0.28 });
    let red = Color::hex(0xFF453A).alpha(if light { 0.20 } else { 0.30 });
    match tone {
        Tone::Soon => Some(orange),
        Tone::Alert => Some(if blink { red.alpha(1.25) } else { orange }),
        Tone::Off => Some(red.alpha(0.8)),
        Tone::Calm | Tone::Muted => None,
    }
}

fn detail_color(tone: Tone, i: &Ink, blink: bool) -> Color {
    match tone {
        Tone::Soon => i.orange,
        Tone::Alert if blink => i.red,
        Tone::Alert => i.orange,
        Tone::Muted => i.muted,
        Tone::Calm | Tone::Off => i.text2,
    }
}

/// The app's tile in the colour of the state, `s` DIPs at (`x`, `y`).
fn glyph(c: &Canvas, tone: Tone, x: f32, y: f32, s: f32, light: bool, blink: bool) {
    unsafe { c.rt.SetTransform(&Matrix3x2::translation(x, y)) };
    match tone {
        Tone::Calm => draw_icon(c, IconState::On, s, light),
        Tone::Muted => draw_icon(c, IconState::Idle, s, light),
        Tone::Off => draw_icon(c, IconState::Off, s, light),
        Tone::Soon | Tone::Alert => {
            let red = tone == Tone::Alert && blink;
            let tile = Rect::new(0.0, 0.0, s, s).inset(s * 0.03, s * 0.03);
            c.round(tile, s * 0.24, if red { Color::hex(0xE5342A) } else { Color::hex(0xFFA51F) });
            let bs = s * 0.92;
            if let Ok(g) = c.g.bolt((s - bs) / 2.0, (s - bs) / 2.0, bs) {
                use windows::core::Interface;
                let fill = if red { Color::hex(0xFFFFFF) } else { Color::hex(0x1A1A1A) };
                c.geometry(&g.cast().unwrap(), fill);
            }
        }
    }
    c.reset_transform();
}

const T1: Font = Font::text(12.0).semibold();
const T2: Font = Font::text(12.0);
const BIG_GLYPH: f32 = 20.0;
const SMALL_GLYPH: f32 = 14.0;
const ROW: f32 = 19.0;

/// Lays out and (with a canvas) draws the label at (`ox`, `oy`) for a taskbar `h` DIPs
/// tall. Returns the width it needs.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    c: Option<&Canvas>,
    g: &Gfx,
    content: &Content,
    ox: f32,
    oy: f32,
    h: f32,
    light: bool,
    hover: bool,
    blink: bool,
) -> f32 {
    let i = ink(light);
    let two_rows = h >= 38.0;
    let text = |s: &str, r: Rect, f: Font, col: Color| {
        if let Some(c) = c {
            c.text(s, Rect::new(ox + r.x, oy + r.y, r.w, r.h), f, col, Align::Start, Align::Center);
        }
    };
    let round = |r: Rect, radius: f32, col: Color| {
        if let Some(c) = c {
            c.round(Rect::new(ox + r.x, oy + r.y, r.w, r.h), radius, col);
        }
    };
    let pill_h = (h - 8.0).clamp(20.0, 40.0);
    let pill_y = (h - pill_h) / 2.0;

    // One queue (or a message): a tile and two lines, like the clock next to it.
    if content.lines.len() == 1 && content.more == 0 {
        let l = &content.lines[0];
        let (w1, _) = g.measure(&l.title, T1);
        let (w2, _) = g.measure(&l.detail, T2);
        let tx = 8.0 + BIG_GLYPH + 8.0;
        let tw = if two_rows { w1.max(w2) } else { w1 + 10.0 + w2 };
        let w = (tx + tw + 10.0).ceil();
        let pill = Rect::new(1.0, pill_y, w - 2.0, pill_h);
        if let Some(col) = wash(l.tone, light, blink) {
            round(pill, 6.0, col);
        }
        if hover {
            round(pill, 6.0, i.hover);
        }
        if let Some(c) = c {
            glyph(c, l.tone, ox + 8.0, oy + (h - BIG_GLYPH) / 2.0, BIG_GLYPH, light, blink);
        }
        let dc = detail_color(l.tone, &i, blink);
        if two_rows {
            text(&l.title, Rect::new(tx, h / 2.0 - 16.5, tw + 2.0, 16.0), T1, i.text);
            text(&l.detail, Rect::new(tx, h / 2.0 + 0.5, tw + 2.0, 16.0), T2, dc);
        } else {
            text(&l.title, Rect::new(tx, 0.0, w1 + 2.0, h), T1, i.text);
            text(&l.detail, Rect::new(tx + w1 + 10.0, 0.0, w2 + 2.0, h), T2, dc);
        }
        return w;
    }

    // Several queues: one short line each, two lines per column.
    enum Item<'a> {
        Queue(&'a Line),
        More(String),
    }
    let mut items: Vec<Item> = content.lines.iter().map(Item::Queue).collect();
    if content.more > 0 {
        items.push(Item::More(more_text(content.more)));
    }
    let rows = if two_rows { 2 } else { 1 };
    let tops: Vec<f32> = if two_rows { vec![h / 2.0 - ROW - 1.0, h / 2.0 + 1.0] } else { vec![(h - ROW) / 2.0] };
    let item_w = |it: &Item| -> (f32, f32) {
        match it {
            Item::Queue(l) => {
                let name = l.queue.map_or("", |q| QUEUES[q]);
                let (wq, _) = g.measure(name, T1);
                let (ws, _) = g.measure(&l.short, T2);
                (wq, 5.0 + SMALL_GLYPH + 5.0 + wq + 5.0 + ws + 7.0)
            }
            Item::More(s) => (0.0, 7.0 + g.measure(s, T2).0 + 7.0),
        }
    };
    let cols: Vec<&[Item]> = items.chunks(rows).collect();
    let mut x = 3.0;
    let mut widths = Vec::with_capacity(cols.len());
    for col in &cols {
        let cw = col.iter().map(|it| item_w(it).1).fold(0.0, f32::max).ceil();
        widths.push((x, cw));
        x += cw + 4.0;
    }
    let w = (x - 4.0 + 3.0).ceil();
    if hover {
        round(Rect::new(1.0, pill_y, w - 2.0, pill_h), 6.0, i.hover);
    }
    for (col, &(cx, cw)) in cols.iter().zip(&widths) {
        for (r, it) in col.iter().enumerate() {
            let top = tops[r];
            match it {
                Item::Queue(l) => {
                    if let Some(col) = wash(l.tone, light, blink) {
                        round(Rect::new(cx, top, cw, ROW), 5.0, col);
                    }
                    if let Some(c) = c {
                        let gy = oy + top + (ROW - SMALL_GLYPH) / 2.0;
                        glyph(c, l.tone, ox + cx + 5.0, gy, SMALL_GLYPH, light, blink);
                    }
                    let (wq, _) = item_w(it);
                    let qx = cx + 5.0 + SMALL_GLYPH + 5.0;
                    let name = l.queue.map_or("", |q| QUEUES[q]);
                    text(name, Rect::new(qx, top, wq + 2.0, ROW), T1, i.text);
                    let sx = qx + wq + 5.0;
                    let sc = match l.tone {
                        Tone::Calm | Tone::Off => i.text,
                        t => detail_color(t, &i, blink),
                    };
                    text(&l.short, Rect::new(sx, top, cx + cw - sx, ROW), T2, sc);
                }
                Item::More(s) => text(s, Rect::new(cx + 7.0, top, cw - 7.0, ROW), T2, i.muted),
            }
        }
    }
    w
}

// ====================================================================== taskbars

/// A taskbar the text can go on.
#[derive(Clone, Debug)]
pub struct Taskbar {
    pub hwnd: HWND,
    /// GDI device name of its monitor, e.g. `\\.\DISPLAY2`.
    pub device: String,
    /// The main taskbar, the one with the tray.
    pub main: bool,
}

/// Visible taskbars, the main one first.
pub fn taskbars() -> Vec<Taskbar> {
    let mut out = Vec::new();
    let mut add = |hwnd: HWND, main: bool| {
        if unsafe { IsWindowVisible(hwnd) }.as_bool() {
            let mon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
            out.push(Taskbar { hwnd, device: sys::device_name(mon), main });
        }
    };
    unsafe {
        if let Ok(h) = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) {
            add(h, true);
        }
        let mut after = None;
        while let Ok(h) = FindWindowExW(None, after, w!("Shell_SecondaryTrayWnd"), PCWSTR::null()) {
            add(h, false);
            after = Some(h);
        }
    }
    out
}

/// Taskbars that show the text under the setting `on`. A chosen monitor that is gone (or
/// has no taskbar) falls back to the main taskbar, so the text does not silently vanish.
pub fn targets<'a>(on: &LabelOn, bars: &'a [Taskbar]) -> Vec<&'a Taskbar> {
    let main = || bars.iter().filter(|b| b.main).collect::<Vec<_>>();
    match on {
        LabelOn::Off => Vec::new(),
        LabelOn::Main => main(),
        LabelOn::All => bars.iter().collect(),
        LabelOn::Monitor(device) => {
            let chosen: Vec<_> = bars.iter().filter(|b| b.device.eq_ignore_ascii_case(device)).collect();
            if chosen.is_empty() { main() } else { chosen }
        }
    }
}

// ====================================================================== window

/// Where on its taskbar the text goes.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Anchor {
    /// The main taskbar: just left of the notification area, a window of its own whose
    /// edge follows the tray icons.
    Tray(HWND),
    /// Another monitor's taskbar: just left of its clock. Windows 11 draws that clock
    /// inside the taskbar, so UI Automation tells where it starts, in pixels from the
    /// taskbar's right edge; `None` until known.
    Clock(Option<i32>),
}

pub struct Label {
    pub hwnd: HWND,
    pub taskbar: HWND,
    anchor: Anchor,
    hooks: Vec<HWINEVENTHOOK>,
    hover: bool,
    tracking: bool,
    /// Destroyed from outside: Explorer restarted.
    dead: bool,
    content: Option<Content>,
    blink: bool,
    /// What is on screen: content, hover, blink, light taskbar, DPI, height.
    drawn: Option<(Content, bool, bool, bool, u32, i32)>,
    size: (i32, i32),
    /// Where the label was last put, in taskbar client coordinates.
    placed: Option<RECT>,
    /// A re-layout is already posted.
    pending: bool,
    /// Moves in the current ten seconds: a guard against fighting Explorer over the z-order.
    burst: (u64, u32),
    /// The last question about the clock: when (ms) and the taskbar's size then.
    asked: Option<(u64, (i32, i32))>,
}

impl Drop for Label {
    fn drop(&mut self) {
        unsafe {
            for h in self.hooks.drain(..) {
                let _ = UnhookWinEvent(h);
            }
            if IsWindow(Some(self.hwnd)).as_bool() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

/// Explorer moved or re-stacked something on a taskbar: the labels follow on the next turn
/// of the message loop (several events in a row cost one update).
unsafe extern "system" fn on_taskbar_event(
    _: HWINEVENTHOOK,
    _: u32,
    hwnd: HWND,
    id_object: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    if id_object != OBJID_WINDOW.0 {
        return;
    }
    let Some(app) = try_app() else { return };
    let mut post = false;
    for l in app.labels.iter_mut().filter(|l| l.taskbar == hwnd || l.anchor == Anchor::Tray(hwnd)) {
        post |= !l.pending;
        l.pending = true;
    }
    if post {
        unsafe {
            let _ = PostMessageW(Some(app.host), WM_LABEL_LAYOUT, WPARAM(0), LPARAM(0));
        }
    }
}

fn rect_of(hwnd: HWND) -> RECT {
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(hwnd, &mut r);
    }
    r
}

impl Label {
    pub fn create(instance: HINSTANCE, bar: &Taskbar) -> Option<Label> {
        let anchor = if bar.main {
            Anchor::Tray(unsafe { FindWindowExW(Some(bar.hwnd), None, w!("TrayNotifyWnd"), PCWSTR::null()) }.ok()?)
        } else {
            Anchor::Clock(None)
        };
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_NOACTIVATE,
                CLASS,
                w!("Світло"),
                WS_CHILD | WS_CLIPSIBLINGS,
                0,
                0,
                1,
                1,
                Some(bar.hwnd),
                None,
                Some(instance),
                None,
            )
            .ok()?;
            let mut pid = 0;
            let tid = GetWindowThreadProcessId(bar.hwnd, Some(&mut pid));
            let hooks = [EVENT_OBJECT_REORDER, EVENT_OBJECT_LOCATIONCHANGE]
                .iter()
                .map(|&e| {
                    SetWinEventHook(
                        e,
                        e,
                        None,
                        Some(on_taskbar_event),
                        pid,
                        tid,
                        WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                    )
                })
                .filter(|h| !h.is_invalid())
                .collect();
            Some(Label {
                hwnd,
                taskbar: bar.hwnd,
                anchor,
                hooks,
                hover: false,
                tracking: false,
                dead: false,
                content: None,
                blink: false,
                drawn: None,
                size: (0, 0),
                placed: None,
                pending: false,
                burst: (0, 0),
                asked: None,
            })
        }
    }

    /// The window is still there, on a live taskbar.
    pub fn alive(&self) -> bool {
        let live = |h: HWND| unsafe { IsWindow(Some(h)).as_bool() };
        !self.dead
            && live(self.hwnd)
            && live(self.taskbar)
            && match self.anchor {
                Anchor::Tray(notify) => live(notify),
                Anchor::Clock(_) => true,
            }
    }

    pub fn on_clock(&self) -> bool {
        matches!(self.anchor, Anchor::Clock(_))
    }

    fn bar_size(&self) -> (i32, i32) {
        let r = rect_of(self.taskbar);
        (r.right - r.left, r.bottom - r.top)
    }

    /// Time to ask where the clock is: at first, when the taskbar changed size, and once a
    /// minute anyway (the clock can get wider).
    pub fn needs_clock(&self, tick: u64) -> bool {
        self.on_clock()
            && match self.asked {
                None => true,
                Some((t, size)) => size != self.bar_size() || tick.saturating_sub(t) >= 60_000,
            }
    }

    pub fn mark_asked(&mut self, tick: u64) {
        self.asked = Some((tick, self.bar_size()));
    }

    /// The clock starts `gap` pixels left of the taskbar's right edge; zero or less: not
    /// found (Windows 10, a hidden clock), so room is left for a clock of the usual size.
    pub fn set_clock(&mut self, gap: i32) {
        if self.on_clock() {
            let k = unsafe { GetDpiForWindow(self.taskbar) }.max(96) as f32 / 96.0;
            self.anchor = Anchor::Clock(Some(if gap > 0 { gap } else { (100.0 * k).round() as i32 }));
        }
    }

    pub fn set(&mut self, g: &Gfx, content: Content, blink: bool) {
        self.content = Some(content);
        self.blink = blink;
        self.refresh(g);
    }

    /// Redraws if anything visible changed and keeps the label next to the tray or clock.
    pub fn refresh(&mut self, g: &Gfx) {
        let Some(content) = self.content.clone() else { return };
        let tr = rect_of(self.taskbar);
        let (tw, th) = (tr.right - tr.left, tr.bottom - tr.top);
        let edge = match self.anchor {
            Anchor::Tray(notify) => Some(rect_of(notify)).filter(|r| r.right > r.left).map(|r| r.left),
            Anchor::Clock(gap) => gap.map(|g| tr.right - g),
        };
        let Some(edge) = edge.filter(|_| tw > th) else {
            // A vertical taskbar has no room for text; the clock may not be found yet.
            if self.placed.take().is_some() {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
            }
            return;
        };
        let dpi = unsafe { GetDpiForWindow(self.taskbar) }.max(96);
        let k = dpi as f32 / 96.0;
        let light = crate::theme::taskbar_light();
        let blink = self.blink && content.has_alert();
        let key = (content.clone(), self.hover, blink, light, dpi, th);
        if self.drawn.as_ref() != Some(&key) {
            if self.render(g, &content, th, dpi, light, blink).is_err() {
                return;
            }
            self.drawn = Some(key);
        }
        let (w, h) = self.size;
        let gap = (2.0 * k).round() as i32;
        let mut pt = POINT { x: edge - gap - w, y: tr.top + (th - h) / 2 };
        unsafe {
            let _ = ScreenToClient(self.taskbar, &mut pt);
        }
        let want = RECT { left: pt.x, top: pt.y, right: pt.x + w, bottom: pt.y + h };
        // Explorer draws the whole taskbar in one child window; the label must stay above it.
        let on_top = unsafe { GetWindow(self.hwnd, GW_HWNDPREV) }.is_err();
        if self.placed == Some(want) && on_top {
            return;
        }
        let now = unsafe { GetTickCount64() };
        if now.saturating_sub(self.burst.0) > 10_000 {
            self.burst = (now, 0);
        }
        self.burst.1 += 1;
        if self.burst.1 > 30 {
            // Something keeps moving it back: try again with the next tick, not in a loop.
            return;
        }
        let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOOWNERZORDER;
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOP), pt.x, pt.y, w, h, flags);
        }
        self.placed = Some(want);
    }

    fn render(&mut self, g: &Gfx, content: &Content, h_px: i32, dpi: u32, light: bool, blink: bool) -> Result<()> {
        let k = dpi as f32 / 96.0;
        let h = h_px as f32 / k;
        let w_dip = draw(None, g, content, 0.0, 0.0, h, light, self.hover, blink);
        let w_px = (w_dip * k).ceil().max(1.0) as i32;
        let off = g.offscreen(w_px as u32, h_px as u32, dpi as f32)?;
        {
            let c = Canvas::new(&off.rt, g)?;
            unsafe { off.rt.BeginDraw() };
            // Almost transparent instead of fully: fully transparent pixels let clicks through.
            c.clear(Color { r: 0.0, g: 0.0, b: 0.0, a: 1.0 / 255.0 });
            draw(Some(&c), g, content, 0.0, 0.0, h, light, self.hover, blink);
            unsafe { off.rt.EndDraw(None, None)? };
        }
        let px = off.pixels()?;
        unsafe { self.present(&px, w_px, h_px)? };
        self.size = (w_px, h_px);
        Ok(())
    }

    unsafe fn present(&self, px: &[u8], w: i32, h: i32) -> Result<()> {
        unsafe {
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let result = match CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(dib) => {
                    std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u8, (w * h * 4) as usize);
                    let old = SelectObject(mem, HGDIOBJ(dib.0));
                    let size = SIZE { cx: w, cy: h };
                    let src = POINT::default();
                    let blend = BLENDFUNCTION {
                        BlendOp: AC_SRC_OVER as u8,
                        BlendFlags: 0,
                        SourceConstantAlpha: 255,
                        AlphaFormat: AC_SRC_ALPHA as u8,
                    };
                    let r = UpdateLayeredWindow(
                        self.hwnd,
                        Some(screen),
                        None,
                        Some(&size),
                        Some(mem),
                        Some(&src),
                        COLORREF(0),
                        Some(&blend),
                        ULW_ALPHA,
                    );
                    SelectObject(mem, old);
                    let _ = DeleteObject(HGDIOBJ(dib.0));
                    r
                }
                Err(e) => Err(e),
            };
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            result
        }
    }

    /// Screen point above the middle of the label: where the panel is anchored.
    fn panel_anchor(&self) -> POINT {
        let r = rect_of(self.hwnd);
        POINT { x: (r.left + r.right) / 2, y: r.top }
    }
}

// ====================================================================== the clock elsewhere

/// Finds the clock on the taskbars of other monitors, on a thread of its own: UI
/// Automation must not be called from a thread that owns windows of the UI it reads, and
/// the labels are part of the taskbar. The thread lives while such labels exist.
pub struct ClockFinder {
    tx: Sender<isize>,
}

impl ClockFinder {
    pub fn start(host: HWND) -> Option<ClockFinder> {
        let (tx, rx) = channel::<isize>();
        let host = host.0 as isize;
        std::thread::Builder::new()
            .name("taskbar-clock".into())
            .stack_size(256 * 1024)
            .spawn(move || unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                if let Ok(uia) = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) {
                    while let Ok(bar) = rx.recv() {
                        let gap = clock_gap(&uia, HWND(bar as _)).unwrap_or(0);
                        let _ = PostMessageW(
                            Some(HWND(host as _)),
                            WM_LABEL_CLOCK,
                            WPARAM(bar as usize),
                            LPARAM(gap as isize),
                        );
                    }
                }
                CoUninitialize();
            })
            .ok()?;
        Some(ClockFinder { tx })
    }

    pub fn ask(&self, taskbar: HWND) {
        let _ = self.tx.send(taskbar.0 as isize);
    }
}

/// Pixels from the taskbar's right edge to the left of its clock. On Windows 11 the clock
/// and the notification bell next to it are buttons with the automation id
/// `SystemTrayIcon`; one round trip fetches them with their positions.
unsafe fn clock_gap(uia: &IUIAutomation, bar: HWND) -> Option<i32> {
    unsafe {
        let r = rect_of(bar);
        let root = uia.ElementFromHandle(bar).ok()?;
        let cond = uia.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from("SystemTrayIcon")).ok()?;
        let cache = uia.CreateCacheRequest().ok()?;
        cache.AddProperty(UIA_BoundingRectanglePropertyId).ok()?;
        let found = root.FindAllBuildCache(TreeScope_Descendants, &cond, &cache).ok()?;
        let left = (0..found.Length().ok()?)
            .filter_map(|i| found.GetElement(i).ok()?.CachedBoundingRectangle().ok())
            .filter(|b| b.right > b.left && b.left > r.left && b.right <= r.right)
            .map(|b| b.left)
            .min()?;
        Some(r.right - left)
    }
}

// ====================================================================== app glue

impl App {
    /// Shows, refreshes or removes the taskbar text, following the settings.
    pub fn update_label(&mut self, now: &Now) {
        let bars = taskbars();
        let want = targets(&self.cfg.taskbar_label, &bars);
        // Labels on taskbars that are gone or no longer chosen go. They are taken out of the
        // list before being dropped: destroying a window sends messages that look for them.
        let (keep, gone): (Vec<Label>, Vec<Label>) = std::mem::take(&mut self.labels)
            .into_iter()
            .partition(|l| l.alive() && want.iter().any(|b| b.hwnd == l.taskbar));
        self.labels = keep;
        drop(gone);
        for bar in want {
            if !self.labels.iter().any(|l| l.taskbar == bar.hwnd)
                && let Some(l) = Label::create(self.instance, bar)
            {
                self.labels.push(l);
            }
        }
        if !self.labels.iter().any(Label::on_clock) {
            self.clock = None;
        } else if self.clock.is_none() {
            self.clock = ClockFinder::start(self.host);
        }
        let content = content(&self.plan, &self.cfg.queues, now, self.cfg.warn_min, self.sync.busy);
        let blink = now.unix % 2 == 1;
        for l in &mut self.labels {
            l.set(&self.gfx, content.clone(), blink);
        }
        self.ask_clocks();
    }

    /// Asks where the clock is on the taskbars that need it.
    fn ask_clocks(&mut self) {
        let Some(finder) = self.clock.as_ref() else { return };
        let tick = unsafe { GetTickCount64() };
        for l in self.labels.iter_mut().filter(|l| l.needs_clock(tick)) {
            finder.ask(l.taskbar);
            l.mark_asked(tick);
        }
    }

    /// Removes the taskbar text everywhere (taken out first, see `update_label`).
    pub fn drop_labels(&mut self) {
        drop(std::mem::take(&mut self.labels));
        self.clock = None;
    }

    /// A taskbar was rearranged (icons added, DPI, size): the labels move along.
    pub fn label_layout(&mut self) {
        let mut lost = false;
        for l in &mut self.labels {
            l.pending = false;
            if l.alive() {
                l.refresh(&self.gfx);
            } else {
                lost = true;
            }
        }
        self.ask_clocks();
        if lost {
            self.update_tray();
        }
    }

    /// UI Automation found the clock of a taskbar `gap` pixels from its right edge.
    pub fn label_clock(&mut self, taskbar: HWND, gap: i32) {
        if let Some(l) = self.labels.iter_mut().find(|l| l.taskbar == taskbar) {
            l.set_clock(gap);
            l.refresh(&self.gfx);
        }
    }

    pub fn label_msg(&mut self, hwnd: HWND, msg: u32, _wp: WPARAM, _lp: LPARAM) -> Option<LRESULT> {
        let i = self.labels.iter().position(|l| l.hwnd == hwnd)?;
        match msg {
            WM_MOUSEMOVE => {
                let l = &mut self.labels[i];
                if !l.tracking {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        let _ = TrackMouseEvent(&mut tme);
                    }
                    l.tracking = true;
                }
                if !l.hover {
                    l.hover = true;
                    l.refresh(&self.gfx);
                }
            }
            WM_MOUSELEAVE => {
                let l = &mut self.labels[i];
                l.tracking = false;
                l.hover = false;
                l.refresh(&self.gfx);
            }
            // Clicks must not activate the taskbar, or the panel would close at once.
            WM_MOUSEACTIVATE => return Some(LRESULT(MA_NOACTIVATE as isize)),
            WM_LBUTTONUP => {
                let pt = self.labels[i].panel_anchor();
                self.toggle_flyout(Some(pt));
            }
            WM_RBUTTONUP => {
                let mut pt = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut pt);
                }
                self.context_menu(pt);
            }
            WM_NCDESTROY => {
                self.labels[i].dead = true;
                return None;
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

pub unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if let Some(app) = try_app()
            && let Some(r) = app.label_msg(hwnd, msg, wp, lp)
        {
            return r;
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedule::DayPlan;

    fn plan(d: Date) -> Plan {
        // Queue 3.1 (index 4): 11:30–15:00 and 18:30–22:00 today, 08:30–12:00 tomorrow.
        let mut today = vec![0u64; 12];
        today[4] = (23..=29).chain(37..=43).fold(0, |m, s| m | 1 << s);
        let mut tomorrow = vec![0u64; 12];
        tomorrow[4] = (17..=23).fold(0, |m, s| m | 1 << s);
        Plan {
            days: vec![DayPlan { date: d, off: today }, DayPlan { date: d.add_days(1), off: tomorrow }],
            ..Default::default()
        }
    }

    #[test]
    fn says_what_happens_next() {
        let d = Date::new(2026, 12, 14);
        let p = plan(d);
        let l = describe(&p, 4, &Now::at(d, 16, 48), 30);
        assert_eq!((l.tone, l.title.as_str(), l.detail.as_str()), (Tone::Calm, "Світло до 18:30", "ще 1 год 42 хв"));
        assert_eq!(l.short, "світло до 18:30");

        let l = describe(&p, 4, &Now::at(d, 18, 7), 30);
        assert_eq!(
            (l.tone, l.detail.as_str(), l.short.as_str()),
            (Tone::Soon, "вимкнення через 23 хв", "світло ще 23 хв")
        );

        let l = describe(&p, 4, &Now::at(d, 18, 27), 30);
        assert_eq!((l.tone, l.detail.as_str()), (Tone::Alert, "вимкнення через 3:00"));

        let l = describe(&p, 4, &Now::at(d, 19, 42), 30);
        assert_eq!((l.tone, l.title.as_str(), l.detail.as_str()), (Tone::Off, "Без світла до 22:00", "ще 2 год 18 хв"));

        // After the last outage of the day the next one is tomorrow.
        let l = describe(&p, 4, &Now::at(d, 23, 15), 30);
        assert_eq!((l.title.as_str(), l.detail.as_str()), ("Світло до завтра 08:30", "ще 9 год 15 хв"));

        let l = describe(&p, 0, &Now::at(d, 23, 15), 30);
        assert_eq!((l.title.as_str(), l.detail.as_str()), ("Світло є", "вимкнень у графіку немає"));
    }

    #[test]
    fn counts_what_does_not_fit() {
        let d = Date::new(2026, 12, 14);
        let c = content(&plan(d), &[4, 0, 1, 2, 3, 5], &Now::at(d, 12, 0), 30, false);
        assert_eq!((c.lines.len(), c.more), (3, 3));
        assert_eq!(more_text(3), "ще 3 черги");
        assert_eq!(more_text(5), "ще 5 черг");
        assert_eq!(content(&Plan::default(), &[], &Now::at(d, 12, 0), 30, true).lines[0].detail, "оберіть свою чергу");
    }

    #[test]
    fn text_goes_to_the_chosen_taskbars() {
        let bar = |h: usize, device: &str, main: bool| Taskbar { hwnd: HWND(h as _), device: device.into(), main };
        let bars = [bar(1, r"\\.\DISPLAY1", true), bar(2, r"\\.\DISPLAY2", false)];
        let hwnds = |on: LabelOn| targets(&on, &bars).iter().map(|b| b.hwnd.0 as usize).collect::<Vec<_>>();
        assert_eq!(hwnds(LabelOn::Main), [1]);
        assert_eq!(hwnds(LabelOn::Monitor(r"\\.\display2".into())), [2]);
        assert_eq!(hwnds(LabelOn::All), [1, 2]);
        assert!(hwnds(LabelOn::Off).is_empty());
        // A monitor that is gone falls back to the main taskbar.
        assert_eq!(hwnds(LabelOn::Monitor(r"\\.\DISPLAY3".into())), [1]);
    }

    /// Reads the real taskbars of this PC through UI Automation; opens no windows.
    #[test]
    #[ignore]
    fn finds_the_clock_on_other_taskbars() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).unwrap();
            for bar in taskbars().iter().filter(|b| !b.main) {
                let t = std::time::Instant::now();
                let gap = clock_gap(&uia, bar.hwnd);
                let r = rect_of(bar.hwnd);
                println!(
                    "{} {:?}: clock {:?} px from the right edge {} ({:?})",
                    bar.device,
                    r,
                    gap,
                    r.right,
                    t.elapsed()
                );
                assert!(gap.is_some_and(|g| g > 20 && g < 400));
            }
        }
    }
}
