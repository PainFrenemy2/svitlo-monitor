use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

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
    CUIAutomation, HWINEVENTHOOK, IUIAutomation, IUIAutomationElement, SetWinEventHook, TreeScope_Descendants,
    UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UnhookWinEvent,
};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

use crate::app::{App, WM_LABEL_CLOCK, WM_LABEL_LAYOUT, try_app};
use crate::config::LabelOn;
use crate::fmt;
use crate::gfx::{Align, Canvas, Font, Gfx, Rect};
use crate::kyiv::Now;
use crate::outage::Outage;
use crate::schedule::{Plan, Power, QUEUES, status};
use crate::sys;
use crate::theme::Color;

pub const CLASS: PCWSTR = w!("SvitloMonitorLabel");

pub const ALERT_SECS: i64 = 5 * 60;
pub const MAX_LINES: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Calm,
    Soon,
    Alert,
    Off,
    Muted,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Line {
    pub queue: Option<usize>,
    pub tone: Tone,
    pub title: String,
    pub detail: String,
    pub short: String,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Content {
    pub lines: Vec<Line>,
    pub more: usize,
}

impl Content {
    fn has_alert(&self) -> bool {
        self.lines.iter().any(|l| l.tone == Tone::Alert)
    }
}

pub fn describe(plan: &Plan, q: usize, now: &Now, warn_min: u32) -> Line {
    let st = status(plan, q, now);
    let now_s = now.abs_sec();
    let today = now.date;
    let left = |min: i64| fmt::countdown(min * 60 - now_s);
    let (tone, title, detail, short) = match st.power {
        Power::On => match st.next_off {
            Some((start, _)) => {
                let secs = start * 60 - now_s;
                let until = fmt::until(start, today);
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
            None => {
                let spared = plan.exempt(today, q);
                let detail = if spared {
                    "графік не для вашої адреси"
                } else {
                    "вимкнень у графіку немає"
                };
                (Tone::Calm, "Світло є".into(), detail.into(), "світло є".into())
            }
        },
        Power::Off => match (st.until, st.until_known) {
            (Some(u), true) => {
                let until = fmt::until(u, today);
                (
                    Tone::Off,
                    format!("Без світла до {until}"),
                    format!("ще {}", left(u)),
                    format!("без світла до {until}"),
                )
            }
            (u, _) => {
                let end = u.unwrap_or((today.days() + 1) * 1440);
                (
                    Tone::Off,
                    "Без світла".into(),
                    format!("щонайменше до {}", fmt::until(end, today)),
                    "без світла".into(),
                )
            }
        },
        Power::Unknown => (Tone::Muted, "Світло".into(), "графік ще не вийшов".into(), "графіка ще немає".into()),
    };
    Line { queue: Some(q), tone, title, detail, short }
}

fn outage_line(o: &Outage, now: &Now) -> Line {
    let detail = match (o.affected(3), o.promised(now)) {
        (Some(places), Some(u)) => format!("до {} · {places}", fmt::until(u, now.date)),
        (Some(places), None) => places,
        (None, _) => o.returns(now),
    };
    Line {
        queue: o.queue.filter(|_| o.sure()),
        tone: if o.sure() { Tone::Off } else { Tone::Soon },
        title: o.title(),
        detail,
        short: o.short(now),
    }
}

pub fn queue_line(plan: &Plan, q: usize, queues: &[usize], now: &Now, warn_min: u32) -> Line {
    match plan.outage.as_ref().filter(|o| o.covers(q, queues)) {
        Some(o) => Line { queue: Some(q), ..outage_line(o, now) },
        None => describe(plan, q, now, warn_min),
    }
}

pub fn content(plan: &Plan, queues: &[usize], now: &Now, warn_min: u32) -> Content {
    let mut lines: Vec<Line> = Vec::new();
    if let Some(o) = plan.outage.as_ref().filter(|o| !queues.iter().any(|&q| o.covers(q, queues))) {
        lines.push(outage_line(o, now));
    }
    for &q in queues {
        let st = status(plan, q, now);
        let covered = plan.outage.as_ref().is_some_and(|o| o.covers(q, queues));
        if covered || st.power == Power::Off || st.next_off.is_some() {
            lines.push(queue_line(plan, q, queues, now, warn_min));
        }
    }
    if lines.is_empty() && queues.is_empty() {
        let hint = "оберіть свою чергу".to_string();
        lines.push(Line {
            queue: None, tone: Tone::Muted, title: "Світло".into(), short: hint.clone(), detail: hint
        });
    }
    let mut c = Content { lines, more: 0 };
    if c.lines.len() > MAX_LINES {
        c.more = c.lines.len() - (MAX_LINES - 1);
        c.lines.truncate(MAX_LINES - 1);
    }
    c
}

fn more_text(n: usize) -> String {
    format!("ще {}", fmt::count(n, "чергу", "черги", "черг"))
}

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

fn plate(tone: Tone, light: bool, blink: bool) -> Color {
    let orange = Color::hex(0xFF9F0A).alpha(if light { 0.24 } else { 0.28 });
    let red = Color::hex(0xFF453A).alpha(if light { 0.20 } else { 0.30 });
    match tone {
        Tone::Soon => orange,
        Tone::Alert if blink => red.alpha(1.25),
        Tone::Alert => orange,
        Tone::Off => red.alpha(0.8),
        Tone::Calm | Tone::Muted if light => Color::hex(0xFFFFFF).alpha(0.6),
        Tone::Calm | Tone::Muted => Color::hex(0xFFFFFF).alpha(0.06),
    }
}

fn window_light(tone: Tone, blink: bool) -> Option<Color> {
    match tone {
        Tone::Calm => Some(Color::hex(0xFFC83D)),
        Tone::Soon => Some(Color::hex(0xFFA51F)),
        Tone::Alert => (!blink).then_some(Color::hex(0xFFA51F)),
        Tone::Off | Tone::Muted => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn plate_at(c: &Canvas, r: Rect, radius: f32, tone: Tone, light: bool, blink: bool, glow: (f32, f32, f32)) {
    c.round(r, radius, plate(tone, light, blink));
    if matches!(tone, Tone::Calm | Tone::Muted) {
        let rim = if light { Color::hex(0).alpha(0.08) } else { Color::hex(0xFFFFFF).alpha(0.07) };
        c.round_stroke(r.inset(0.5, 0.5), radius - 0.5, rim, 1.0);
    }
    if let Some(lamp) = window_light(tone, blink) {
        let (x, y, reach) = glow;
        c.round_glow(r, radius, x, y, reach, lamp.alpha(if light { 0.42 } else { 0.30 }));
    }
}

fn house(c: &Canvas, tone: Tone, x: f32, y: f32, s: f32, i: &Ink, blink: bool) {
    use windows::core::Interface;
    let Ok((g, win)) = c.g.house(x, y, s) else { return };
    if let Ok(g) = g.cast() {
        c.geometry(&g, if tone == Tone::Muted { i.muted } else { i.text });
    }
    let night = Color::hex(0x26324A).alpha(if tone == Tone::Muted { 0.6 } else { 1.0 });
    let pad = s / 24.0 * 1.1;
    c.fill(win.inset(pad, pad), window_light(tone, blink).unwrap_or(night));
}

fn lamp_at(x: f32, y: f32, s: f32) -> (f32, f32) {
    (x + s / 2.0, y + s * 0.65)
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

const T1: Font = Font::text(12.0).semibold();
const T2: Font = Font::text(12.0);
const BIG_HOUSE: f32 = 22.0;
const SMALL_HOUSE: f32 = 15.0;
const ROW: f32 = 19.0;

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
    let at = |r: Rect| Rect::new(ox + r.x, oy + r.y, r.w, r.h);
    let text = |s: &str, r: Rect, f: Font, col: Color| {
        if let Some(c) = c {
            c.text(s, at(r), f, col, Align::Start, Align::Center);
        }
    };
    let pill_h = (h - 8.0).clamp(20.0, 40.0);
    let pill_y = (h - pill_h) / 2.0;

    if content.lines.len() == 1 && content.more == 0 {
        let l = &content.lines[0];
        let (w1, _) = g.measure(&l.title, T1);
        let (w2, _) = g.measure(&l.detail, T2);
        let (hx, hy) = (9.0, ((h - BIG_HOUSE) / 2.0).round());
        let tx = hx + BIG_HOUSE + 8.0;
        let tw = if two_rows { w1.max(w2) } else { w1 + 10.0 + w2 };
        let w = (tx + tw + 11.0).ceil();
        if let Some(c) = c {
            let pill = at(Rect::new(1.0, pill_y, w - 2.0, pill_h));
            let (lx, ly) = lamp_at(ox + hx, oy + hy, BIG_HOUSE);
            plate_at(c, pill, 8.0, l.tone, light, blink, (lx, ly, 46.0));
            if hover {
                c.round(pill, 8.0, i.hover);
            }
            house(c, l.tone, ox + hx, oy + hy, BIG_HOUSE, &i, blink);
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
                let wq = l.queue.map_or(0.0, |q| g.measure(QUEUES[q], T1).0 + 5.0);
                let (ws, _) = g.measure(&l.short, T2);
                (wq, 5.0 + SMALL_HOUSE + 5.0 + wq + ws + 7.0)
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
    if hover && let Some(c) = c {
        c.round(at(Rect::new(1.0, pill_y, w - 2.0, pill_h)), 8.0, i.hover);
    }
    for (col, &(cx, cw)) in cols.iter().zip(&widths) {
        for (r, it) in col.iter().enumerate() {
            let top = tops[r];
            match it {
                Item::Queue(l) => {
                    if let Some(c) = c {
                        let (hx, hy) = (ox + cx + 5.0, (oy + top + (ROW - SMALL_HOUSE) / 2.0 - 0.5).round());
                        let (lx, ly) = lamp_at(hx, hy, SMALL_HOUSE);
                        plate_at(c, at(Rect::new(cx, top, cw, ROW)), 5.0, l.tone, light, blink, (lx, ly, 26.0));
                        house(c, l.tone, hx, hy, SMALL_HOUSE, &i, blink);
                    }
                    let (wq, _) = item_w(it);
                    let qx = cx + 5.0 + SMALL_HOUSE + 5.0;
                    if let Some(q) = l.queue {
                        text(QUEUES[q], Rect::new(qx, top, wq, ROW), T1, i.text);
                    }
                    let sx = qx + wq;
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

#[derive(Clone, Debug)]
pub struct Taskbar {
    pub hwnd: HWND,
    pub device: String,
    pub main: bool,
}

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

#[derive(Clone, Copy, PartialEq, Debug)]
enum Anchor {
    Tray(HWND),
    Clock(Option<i32>),
}

pub struct Label {
    pub hwnd: HWND,
    pub taskbar: HWND,
    anchor: Anchor,
    hooks: Vec<HWINEVENTHOOK>,
    hover: bool,
    tracking: bool,
    dead: bool,
    content: Option<Content>,
    blink: bool,
    drawn: Option<(Content, bool, bool, bool, u32, i32)>,
    size: (i32, i32),
    placed: Option<RECT>,
    pending: bool,
    burst: (u64, u32),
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

    pub fn needs_clock(&self, tick: u64) -> bool {
        self.on_clock()
            && match self.asked {
                None => true,
                Some((t, size)) => size != self.bar_size() || tick.saturating_sub(t) >= 30_000,
            }
    }

    pub fn mark_asked(&mut self, tick: u64) {
        self.asked = Some((tick, self.bar_size()));
    }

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

    pub fn refresh(&mut self, g: &Gfx) {
        let Some(content) = self.content.clone() else { return };
        if content.lines.is_empty() {
            if self.placed.take().is_some() {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
            }
            return;
        }
        let tr = rect_of(self.taskbar);
        let (tw, th) = (tr.right - tr.left, tr.bottom - tr.top);
        let edge = match self.anchor {
            Anchor::Tray(notify) => Some(rect_of(notify)).filter(|r| r.right > r.left).map(|r| r.left),
            Anchor::Clock(gap) => gap.map(|g| tr.right - g),
        };
        let Some(edge) = edge.filter(|_| tw > th) else {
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

    fn panel_anchor(&self) -> POINT {
        let r = rect_of(self.hwnd);
        POINT { x: (r.left + r.right) / 2, y: r.top }
    }
}

pub struct ClockFinder {
    tx: Sender<isize>,
}

const WATCH_EVERY: Duration = Duration::from_millis(1000);
const WATCH_FOR: Duration = Duration::from_secs(90);

struct Watch {
    bar: isize,
    clock: IUIAutomationElement,
    gap: i32,
    asked: Instant,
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
                    let post = |bar: isize, gap: i32| {
                        let _ = PostMessageW(
                            Some(HWND(host as _)),
                            WM_LABEL_CLOCK,
                            WPARAM(bar as usize),
                            LPARAM(gap as isize),
                        );
                    };
                    let mut watched: Vec<Watch> = Vec::new();
                    loop {
                        match rx.recv_timeout(WATCH_EVERY) {
                            Ok(bar) => {
                                watched.retain(|w| w.bar != bar);
                                let found = find_clock(&uia, HWND(bar as _));
                                post(bar, found.as_ref().map_or(0, |f| f.1));
                                if let Some((clock, gap)) = found {
                                    watched.push(Watch { bar, clock, gap, asked: Instant::now() });
                                }
                            }
                            Err(RecvTimeoutError::Timeout) => {
                                watched.retain(|w| w.asked.elapsed() < WATCH_FOR);
                                for w in &mut watched {
                                    let bar = HWND(w.bar as _);
                                    let gap = match clock_left(&w.clock) {
                                        Some(left) => rect_of(bar).right - left,
                                        None => match find_clock(&uia, bar) {
                                            Some((clock, gap)) => {
                                                w.clock = clock;
                                                gap
                                            }
                                            None => 0,
                                        },
                                    };
                                    if gap != w.gap {
                                        w.gap = gap;
                                        post(w.bar, gap);
                                    }
                                }
                                watched.retain(|w| w.gap > 0);
                            }
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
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

unsafe fn clock_left(clock: &IUIAutomationElement) -> Option<i32> {
    let b = unsafe { clock.CurrentBoundingRectangle() }.ok()?;
    (b.right > b.left).then_some(b.left)
}

unsafe fn find_clock(uia: &IUIAutomation, bar: HWND) -> Option<(IUIAutomationElement, i32)> {
    unsafe {
        let r = rect_of(bar);
        let root = uia.ElementFromHandle(bar).ok()?;
        let cond = uia.CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from("SystemTrayIcon")).ok()?;
        let cache = uia.CreateCacheRequest().ok()?;
        cache.AddProperty(UIA_BoundingRectanglePropertyId).ok()?;
        let found = root.FindAllBuildCache(TreeScope_Descendants, &cond, &cache).ok()?;
        let (left, clock) = (0..found.Length().ok()?)
            .filter_map(|i| {
                let e = found.GetElement(i).ok()?;
                let b = e.CachedBoundingRectangle().ok()?;
                (b.right > b.left && b.left > r.left && b.right <= r.right).then_some((b.left, e))
            })
            .min_by_key(|(left, _)| *left)?;
        Some((clock, r.right - left))
    }
}

impl App {
    pub fn update_label(&mut self, now: &Now) {
        let content = content(&self.plan, &self.cfg.queues, now, self.cfg.warn_min);
        if content.lines.is_empty() {
            return self.drop_labels();
        }
        let bars = taskbars();
        let want = targets(&self.cfg.taskbar_label, &bars);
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
        let blink = now.unix % 2 == 1;
        for l in &mut self.labels {
            l.set(&self.gfx, content.clone(), blink);
        }
        self.ask_clocks();
    }

    fn ask_clocks(&mut self) {
        let Some(finder) = self.clock.as_ref() else { return };
        let tick = unsafe { GetTickCount64() };
        for l in self.labels.iter_mut().filter(|l| l.needs_clock(tick)) {
            finder.ask(l.taskbar);
            l.mark_asked(tick);
        }
    }

    pub fn drop_labels(&mut self) {
        drop(std::mem::take(&mut self.labels));
        self.clock = None;
    }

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
    use crate::kyiv::Date;
    use crate::outage::{Cause, Scope, minute};
    use crate::schedule::{DayPlan, Exempt};

    fn plan(d: Date) -> Plan {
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

        let l = describe(&p, 4, &Now::at(d, 23, 15), 30);
        assert_eq!((l.title.as_str(), l.detail.as_str()), ("Світло до завтра 08:30", "ще 9 год 15 хв"));

        let l = describe(&p, 0, &Now::at(d, 23, 15), 30);
        assert_eq!((l.title.as_str(), l.detail.as_str()), ("Світло є", "вимкнень у графіку немає"));
    }

    #[test]
    fn says_nothing_without_outages() {
        let d = Date::new(2026, 12, 14);
        let p = plan(d);
        let now = Now::at(d, 16, 48);
        let queues = |c: &Content| c.lines.iter().map(|l| l.queue).collect::<Vec<_>>();
        assert_eq!(queues(&content(&p, &[0, 4], &now, 30)), [Some(4)]);
        assert!(content(&p, &[0], &now, 30).lines.is_empty());
        assert!(content(&p, &[4], &Now::at(d.add_days(1), 12, 30), 30).lines.is_empty());
        assert!(content(&Plan::default(), &[4], &now, 30).lines.is_empty());
        assert!(content(&p, &[4], &Now::at(d.add_days(3), 12, 0), 30).lines.is_empty());
        assert_eq!(content(&p, &[], &now, 30).lines[0].detail, "оберіть свою чергу");
    }

    #[test]
    fn says_nothing_when_the_schedule_is_not_for_this_address() {
        let d = Date::new(2026, 12, 14);
        let mut p = plan(d);
        let now = Now::at(d, 16, 48);
        for date in [d, d.add_days(1)] {
            p.judge(Exempt { date, queue: 4, mask: p.table(date, 4).unwrap() }, false);
        }
        assert!(content(&p, &[4], &now, 30).lines.is_empty());
        p.days[0].off[4] |= 1 << 36;
        assert_eq!(content(&p, &[4], &now, 30).lines[0].title, "Світло до 18:00");
    }

    #[test]
    fn an_outage_at_the_address_comes_first() {
        let d = Date::new(2026, 12, 14);
        let mut p = plan(d);
        let now = Now::at(d, 16, 48);
        let outage = Outage {
            cause: Cause::Emergency,
            scope: Scope::House,
            since: Some(minute(d, 15, 10)),
            until: Some(minute(d, 20, 0)),
            city: "Луцьк".into(),
            places: Vec::new(),
            queue: Some(4),
            checked: now.unix,
        };
        p.outage = Some(outage.clone());
        let c = content(&p, &[4], &now, 30);
        assert_eq!((c.lines.len(), c.lines[0].queue, c.lines[0].tone), (1, Some(4), Tone::Off));
        assert_eq!(
            (c.lines[0].title.as_str(), c.lines[0].detail.as_str()),
            ("Аварійне відключення", "світло обіцяють о 20:00")
        );

        p.outage = Some(Outage { scope: Scope::Street, places: vec!["1".into(), "3".into()], ..outage.clone() });
        let c = content(&p, &[4], &now, 30);
        assert_eq!(
            c.lines.iter().map(|l| (l.queue, l.tone)).collect::<Vec<_>>(),
            [(None, Tone::Soon), (Some(4), Tone::Calm)]
        );
        assert_eq!(c.lines[0].detail, "до 20:00 · буд. 1, 3");
        assert_eq!(content(&p, &[0], &now, 30).lines.len(), 1);

        p.outage = Some(Outage { queue: None, ..outage });
        assert_eq!(content(&p, &[0], &now, 30).lines[0].tone, Tone::Off);
        assert_eq!(content(&p, &[0, 4], &now, 30).lines.len(), 2);
    }

    #[test]
    fn counts_what_does_not_fit() {
        let d = Date::new(2026, 12, 14);
        let evening = (37..=43).fold(0u64, |m, s| m | 1 << s);
        let all = Plan { days: vec![DayPlan { date: d, off: vec![evening; 12] }], ..Default::default() };
        let c = content(&all, &[4, 0, 1, 2, 3, 5], &Now::at(d, 12, 0), 30);
        assert_eq!((c.lines.len(), c.more), (3, 3));
        assert_eq!(more_text(3), "ще 3 черги");
        assert_eq!(more_text(5), "ще 5 черг");
        assert_eq!(content(&Plan::default(), &[], &Now::at(d, 12, 0), 30).lines[0].detail, "оберіть свою чергу");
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
        assert_eq!(hwnds(LabelOn::Monitor(r"\\.\DISPLAY3".into())), [1]);
    }

    #[test]
    #[ignore]
    fn finds_the_clock_on_other_taskbars() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).unwrap();
            for bar in taskbars().iter().filter(|b| !b.main) {
                let t = std::time::Instant::now();
                let found = find_clock(&uia, bar.hwnd);
                let search = t.elapsed();
                let r = rect_of(bar.hwnd);
                let (clock, gap) = found.expect("clock");
                let t = std::time::Instant::now();
                for _ in 0..20 {
                    assert_eq!(clock_left(&clock).map(|l| r.right - l), Some(gap));
                }
                println!(
                    "{} {:?}: clock {gap} px from the right edge {} (search {search:?}, watch {:?} each)",
                    bar.device,
                    r,
                    r.right,
                    t.elapsed() / 20
                );
                assert!(gap > 20 && gap < 400);
            }
        }
    }
}
