use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, w};

use crate::app::{App, SyncState, WM_REAP, try_app};
use crate::fmt;
use crate::gfx::{Align, Font, Rect, glyph};
use crate::kyiv::Now;
use crate::label::{Tone, queue_line};
use crate::outage::{Outage, Scope};
use crate::providers::Region;
use crate::schedule::{Plan, Power, QUEUES, intervals, off_minutes, status};
use crate::sys;
use crate::theme::{Color, Palette};
use crate::ui::{BODY, Btn, CAPTION, SMALL, Ui};
use crate::win::Surface;

pub const W: f32 = 360.0;
const PAD: f32 = 16.0;
pub const CLASS: windows::core::PCWSTR = w!("SvitloMonitorPanel");

const TIMER_TICK: usize = 1;
const TIMER_ANIM: usize = 2;
const TIMER_PREVIEW: usize = 3;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hit {
    Refresh,
    Settings,
    Address,
    ToggleView,
    Day(usize),
    Retry,
    Timeline(usize),
    Row(usize),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    Mine,
    All,
}

pub struct Model<'a> {
    pub plan: &'a Plan,
    pub queues: &'a [usize],
    pub region: &'static Region,
    pub now: Now,
    pub sync: &'a SyncState,
    pub view: View,
    pub day: usize,
    pub warn_min: u32,
    pub t: f32,
    pub compact: bool,
}

impl Model<'_> {
    fn outage_at(&self, q: usize) -> Option<&Outage> {
        self.plan.outage.as_ref().filter(|o| o.covers(q, self.queues))
    }

    fn spared(&self) -> bool {
        let days = [self.now.date, self.now.date.add_days(1)];
        self.queues.iter().any(|&q| days.iter().any(|&d| self.plan.exempt(d, q)))
            && self.queues.iter().all(|&q| days.iter().all(|&d| self.plan.mask(d, q).unwrap_or(0) == 0))
    }
}

pub fn paint(ui: &mut Ui<Hit>, m: &Model) -> f32 {
    ui.fill(Rect::new(0.0, 0.0, W, 4000.0), ui.p.bg);
    let mut y = header(ui, m);
    if let Some(n) = &m.plan.notice {
        y = notice(ui, n, false, y);
    }
    if let Some(n) = m.plan.site_notice.as_ref().filter(|n| m.plan.notice.as_ref() != Some(*n)) {
        y = notice(ui, n, m.spared(), y);
    }
    let known = m.plan.known_from(m.now.date);
    let at_my_queue = m.view == View::Mine && m.queues.iter().any(|&q| m.outage_at(q).is_some());
    let in_hero = at_my_queue && m.queues.len() == 1;
    if let Some(o) = m.plan.outage.as_ref().filter(|_| !in_hero && !(at_my_queue && known)) {
        y = outage_card(ui, m, o, y);
    }
    match (m.view, m.queues) {
        (View::Mine, []) if !known => {
            y = pick_queue(ui, y);
            y = no_data(ui, m, y + 10.0);
        }
        (View::Mine, [q]) if !known && in_hero => {
            y = hero(ui, m, *q, y);
            y = no_data(ui, m, y + 10.0);
        }
        _ if !known => y = no_data(ui, m, y),
        (View::Mine, [q]) => {
            y = hero(ui, m, *q, y);
            y = day_section(ui, m, *q, 0, y);
            y = day_section(ui, m, *q, 1, y);
        }
        (View::Mine, []) => {
            y = pick_queue(ui, y);
            y = all_queues(ui, m, y + 4.0, false);
        }
        (View::Mine, qs) => {
            y = queue_cards(ui, m, qs, y);
            y = queues_day(ui, m, qs, 0, y);
            y = queues_day(ui, m, qs, 1, y);
        }
        (View::All, _) => y = all_queues(ui, m, y, true),
    }
    footer(ui, m, y + 18.0)
}

fn header(ui: &mut Ui<Hit>, m: &Model) -> f32 {
    let p = ui.p;
    if let Some(c) = ui.canvas() {
        c.logo(PAD, 16.0, 30.0);
    }
    ui.text("Світло", Rect::new(56.0, 13.0, 180.0, 20.0), Font::display(15.0, 600), p.text, Align::Start);
    let names = |qs: &[usize]| qs.iter().map(|&q| QUEUES[q]).collect::<Vec<_>>().join(", ");
    let sub = match m.queues {
        [] => format!("{} · черга не обрана", m.region.short),
        [q] => format!("{} · черга {}", m.region.short, QUEUES[*q]),
        qs if qs.len() <= 3 => format!("{} · черги {}", m.region.short, names(qs)),
        qs => format!("{} · {} черг{}", m.region.short, qs.len(), if qs.len() < 5 { "и" } else { "" }),
    };
    ui.text(&sub, Rect::new(56.0, 33.0, 180.0, 16.0), SMALL, p.text2, Align::Start);
    let spin = m.sync.busy.then_some(m.t * 400.0);
    ui.icon_button(Rect::new(W - PAD - 70.0, 15.0, 32.0, 32.0), glyph::REFRESH, Hit::Refresh, spin);
    ui.icon_button(Rect::new(W - PAD - 34.0, 15.0, 32.0, 32.0), glyph::SETTINGS, Hit::Settings, None);
    62.0
}

fn outage_card(ui: &mut Ui<Hit>, m: &Model, o: &Outage, y: f32) -> f32 {
    let p = ui.p;
    let color = if o.sure() { p.red } else { p.orange };
    let (x, w) = (PAD + 34.0, W - 2.0 * PAD - 46.0);
    let places = o.affected(24);
    let hint = match o.scope {
        Scope::House => None,
        Scope::Street => Some("Вказати номер будинку"),
        Scope::Place => Some("Вказати вулицю"),
    };
    let list = places.as_ref().map_or(0.0, |t| ui.g.measure_wrapped(t, SMALL, w) + 4.0);
    let h = 52.0 + list + if hint.is_some() { 26.0 } else { 0.0 };
    let r = Rect::new(PAD, y, W - 2.0 * PAD, h);
    ui.round(r, 8.0, color.alpha(0.13));
    ui.stroke(r, 8.0, color.alpha(0.35), 1.0);
    ui.icon(glyph::WARNING, Rect::new(PAD + 10.0, y + 10.0, 18.0, 18.0), 14.0, color);
    ui.text(&o.title(), Rect::new(x, y + 9.0, w, 18.0), BODY.semibold(), p.text, Align::Start);
    ui.text(&o.returns(&m.now), Rect::new(x, y + 27.0, w, 17.0), SMALL, p.text2, Align::Start);
    if let Some(t) = &places {
        ui.para(t, x, y + 46.0, w, SMALL, p.text2);
    }
    if let Some(label) = hint {
        ui.link(x, r.b() - 31.0, 24.0, label, Some(glyph::CHEVRON_RIGHT), Hit::Address, false);
    }
    y + h + 10.0
}

fn notice(ui: &mut Ui<Hit>, text: &str, calm: bool, y: f32) -> f32 {
    let p = ui.p;
    let (color, icon) = if calm { (p.green, glyph::INFO) } else { (p.orange, glyph::WARNING) };
    let w = W - 2.0 * PAD;
    let h = ui.g.measure_wrapped(text, SMALL, w - 44.0).min(96.0) + 20.0;
    let r = Rect::new(PAD, y, w, h);
    ui.round(r, 8.0, color.alpha(0.13));
    ui.stroke(r, 8.0, color.alpha(0.35), 1.0);
    ui.icon(icon, Rect::new(PAD + 10.0, y + 10.0, 18.0, 18.0), 14.0, color);
    ui.para(text, PAD + 34.0, y + 10.0, w - 44.0, SMALL, p.text);
    y + h + 10.0
}

struct HeroText {
    color: Color,
    title: String,
    caption: &'static str,
    big: String,
    big_color: Color,
    sub: String,
    bar: Option<(f32, String, String)>,
}

fn hero_text(m: &Model, q: usize, p: &Palette) -> HeroText {
    let st = status(m.plan, q, &m.now);
    let now_s = m.now.abs_sec();
    let today = m.now.date;
    let at = |min: i64| {
        let s = fmt::when(min, today);
        if min.div_euclid(1440) == today.days() || s == "24:00" { format!("о {s}") } else { s }
    };
    let end_of = |start: i64, end: i64| {
        if start.div_euclid(1440) == (end - 1).div_euclid(1440) {
            fmt::hm((end - start.div_euclid(1440) * 1440) as u32)
        } else {
            fmt::when(end, today)
        }
    };
    let clock = |min: i64| fmt::hm(min.rem_euclid(1440) as u32);
    let progress = |from: Option<i64>, to: i64| -> Option<(f32, String, String)> {
        let from = from?;
        let total = (to - from) * 60;
        (total > 0).then(|| {
            let f = ((now_s - from * 60) as f32 / total as f32).clamp(0.0, 1.0);
            (f, format!("з {}", clock(from)), if to.rem_euclid(1440) == 0 { "24:00".into() } else { clock(to) })
        })
    };
    if let Some(o) = m.outage_at(q) {
        let since = o.since.map(|s| format!(" · з {}", fmt::when(s, today))).unwrap_or_default();
        let (caption, big, sub) = match o.promised(&m.now) {
            Some(u) => {
                let left = fmt::countdown(u * 60 - now_s);
                ("Світло обіцяють через", left, format!("{} · за даними обленерго", at(u)))
            }
            None => ("За даними обленерго", "Без світла".into(), format!("{}{since}", o.returns(&m.now))),
        };
        return HeroText {
            color: p.red,
            title: o.title(),
            caption,
            big,
            big_color: p.text,
            sub,
            bar: o.promised(&m.now).and_then(|u| progress(o.since, u)),
        };
    }
    match st.power {
        Power::On => match st.next_off {
            Some((start, end)) => {
                let secs = start * 60 - now_s;
                let soon = secs <= m.warn_min as i64 * 60;
                let sub = match end {
                    Some(e) => format!("{} · до {} ({})", at(start), end_of(start, e), fmt::span((e - start) as u32)),
                    None => format!("{} · кінець ще невідомий", at(start)),
                };
                HeroText {
                    color: if soon { p.orange } else { p.green },
                    title: if soon { "Світло є · скоро вимкнення" } else { "Світло є" }.into(),
                    caption: "Вимкнення через",
                    big: fmt::countdown(secs),
                    big_color: if soon { p.orange } else { p.text },
                    sub,
                    bar: progress(st.since, start),
                }
            }
            None => HeroText {
                color: p.green,
                title: "Світло є".into(),
                caption: if m.plan.exempt(today, q) {
                    "За вашою адресою"
                } else {
                    "За графіком"
                },
                big: "Без вимкнень".into(),
                big_color: p.text,
                sub: if m.plan.mask(today.add_days(1), q).is_some() {
                    "до кінця завтрашнього дня".into()
                } else {
                    "до кінця дня · графік на завтра ще не вийшов".into()
                },
                bar: None,
            },
        },
        Power::Off => {
            let until = st.until.unwrap_or(today.add_days(1).days() * 1440);
            let (caption, sub) = if st.until_known {
                let since = st.since.map(|s| format!(" · вимкнення з {}", clock(s))).unwrap_or_default();
                ("Світло повернеться через", format!("{}{since}", at(until)))
            } else {
                ("Щонайменше ще", format!("до {} · далі графік ще не опубліковано", end_of(m.now.abs_min(), until)))
            };
            HeroText {
                color: p.red,
                title: "Світла немає".into(),
                caption,
                big: fmt::countdown(until * 60 - now_s),
                big_color: p.text,
                sub,
                bar: progress(st.since, until),
            }
        }
        Power::Unknown => HeroText {
            color: p.text3,
            title: "Графік невідомий".into(),
            caption: "На сьогодні",
            big: "Немає даних".into(),
            big_color: p.text2,
            sub: "обленерго ще не опублікувало графік".into(),
            bar: None,
        },
    }
}

fn hero(ui: &mut Ui<Hit>, m: &Model, q: usize, y0: f32) -> f32 {
    let p = ui.p;
    let ht = hero_text(m, q, p);
    let (x, w) = (PAD, W - 2.0 * PAD);
    let h = if ht.bar.is_some() { 176.0 } else { 140.0 };
    ui.card(Rect::new(x, y0, w, h));

    let cx = x + 16.0;
    let (tw, _) = ui.measure(&ht.title, SMALL.semibold());
    let pill = Rect::new(cx, y0 + 16.0, tw + 32.0, 26.0);
    ui.round(pill, 13.0, ht.color.alpha(if p.dark { 0.16 } else { 0.12 }));
    ui.circle(pill.x + 13.0, pill.cy(), 4.0, ht.color);
    ui.text(&ht.title, Rect::new(pill.x + 23.0, pill.y, tw + 4.0, pill.h), SMALL.semibold(), ht.color, Align::Start);

    ui.text(ht.caption, Rect::new(cx, y0 + 52.0, w - 32.0, 16.0), SMALL, p.text2, Align::Start);
    ui.text(
        &ht.big,
        Rect::new(cx - 1.0, y0 + 66.0, w - 30.0, 42.0),
        Font::display(32.0, 600),
        ht.big_color,
        Align::Start,
    );
    ui.text(&ht.sub, Rect::new(cx, y0 + 108.0, w - 32.0, 18.0), SMALL, p.text2, Align::Start);
    if let Some((f, left, right)) = &ht.bar {
        let bar = Rect::new(cx, y0 + 138.0, w - 32.0, 6.0);
        ui.round(bar, 3.0, p.track);
        if *f > 0.0 {
            ui.round(Rect::new(bar.x, bar.y, (bar.w * f).max(6.0), bar.h), 3.0, ht.color);
        }
        ui.text(left, Rect::new(cx, y0 + 148.0, 150.0, 16.0), CAPTION, p.text3, Align::Start);
        ui.text(right, Rect::new(bar.r() - 150.0, y0 + 148.0, 150.0, 16.0), CAPTION, p.text3, Align::End);
    }
    y0 + h
}

fn off_color(p: &Palette, spared: bool) -> Color {
    if spared { p.text3.alpha(0.35) } else { p.off }
}

fn timeline(ui: &mut Ui<Hit>, r: Rect, mask: u64, spared: bool, now_min: Option<u32>, hit: Hit) -> Option<(f32, u32)> {
    let p = ui.p;
    ui.zone(r.inset(0.0, -6.0), hit);
    ui.round(r, 6.0, p.track);
    let x_of = |min: u32| r.x + r.w * min as f32 / 1440.0;
    for hh in [6u32, 12, 18] {
        let x = x_of(hh * 60);
        ui.line(x, r.y + 1.0, x, r.b() - 1.0, p.bg.alpha(0.55), 1.0);
    }
    for (a, b) in intervals(mask) {
        let seg = Rect::new(x_of(a), r.y, x_of(b) - x_of(a), r.h).inset(1.5, 3.0);
        ui.round(seg, 4.0, off_color(p, spared));
    }
    if let Some(nm) = now_min {
        let x = x_of(nm);
        ui.round(Rect::new(r.x, r.y, (x - r.x).max(0.0), r.h), 6.0, p.bg.alpha(0.42));
        ui.line(x, r.y - 4.0, x, r.b() + 4.0, p.text, 2.0);
        ui.circle(x, r.y - 4.0, 3.0, p.text);
    }
    match ui.mouse {
        Some((mx, my)) if ui.hover == Some(hit) && r.inset(0.0, -6.0).contains(mx, my) => {
            let min = (((mx - r.x) / r.w) * 1440.0).clamp(0.0, 1439.0) as u32;
            Some((mx, min))
        }
        _ => None,
    }
}

fn axis(ui: &Ui<Hit>, r: Rect, y: f32) {
    let p = ui.p;
    for (i, label) in ["00", "06", "12", "18", "24"].iter().enumerate() {
        let x = r.x + r.w * i as f32 / 4.0;
        let (align, lx) = match i {
            0 => (Align::Start, x),
            4 => (Align::End, x - 40.0),
            _ => (Align::Center, x - 20.0),
        };
        ui.text(label, Rect::new(lx, y, 40.0, 14.0), CAPTION, p.text3, align);
    }
}

fn readout(ui: &Ui<Hit>, r: Rect, mask: u64, at: (f32, u32)) {
    let p = ui.p;
    let (mx, min) = at;
    let slot = min / 30;
    let off = mask >> slot & 1 == 1;
    let text = format!(
        "{}–{} · {}",
        fmt::hm(slot * 30),
        fmt::hm(slot * 30 + 30),
        if off { "світла немає" } else { "світло є" }
    );
    let (tw, _) = ui.measure(&text, SMALL);
    let bw = tw + 26.0;
    let bx = (mx - bw / 2.0).clamp(4.0, W - bw - 4.0);
    let b = Rect::new(bx, r.y - 34.0, bw, 26.0);
    ui.round(b, 6.0, p.card2);
    ui.stroke(b, 6.0, p.stroke, 1.0);
    ui.circle(b.x + 11.0, b.cy(), 3.5, if off { p.off } else { p.green });
    ui.text(&text, Rect::new(b.x + 18.0, b.y, tw + 4.0, b.h), SMALL, p.text, Align::Start);
    ui.line(mx, r.y, mx, r.b(), p.text.alpha(0.6), 1.0);
}

fn day_section(ui: &mut Ui<Hit>, m: &Model, q: usize, di: usize, y0: f32) -> f32 {
    let p = ui.p;
    let date = m.now.date.add_days(di as i64);
    let y = y0 + 20.0;
    let title = if di == 0 { "Сьогодні" } else { "Завтра" };
    let (tw, _) = ui.measure(title, BODY.semibold());
    ui.text(title, Rect::new(PAD, y, tw + 2.0, 20.0), BODY.semibold(), p.text, Align::Start);
    ui.text(&fmt::day_long(date), Rect::new(PAD + tw + 8.0, y, 180.0, 20.0), SMALL, p.text3, Align::Start);

    let Some(mask) = m.plan.mask(date, q) else { return not_published(ui, di, y + 28.0) };

    let spared = m.plan.exempt(date, q);
    let total = off_minutes(mask);
    let summary = if spared {
        "не для вашої адреси".to_string()
    } else if total == 0 {
        "без вимкнень".to_string()
    } else {
        format!("без світла {}", fmt::span(total))
    };
    ui.text(&summary, Rect::new(W - PAD - 160.0, y, 160.0, 20.0), SMALL, p.text2, Align::End);

    let r = Rect::new(PAD, y + 30.0, W - 2.0 * PAD, 26.0);
    let now_min = (di == 0).then_some(m.now.minute());
    let drawn = m.plan.table(date, q).unwrap_or(mask);
    let hover = timeline(ui, r, drawn, spared, now_min, Hit::Timeline(di));
    axis(ui, r, r.b() + 4.0);

    let iv = intervals(mask);
    let mut y = r.b() + 24.0;
    if iv.is_empty() {
        ui.icon(glyph::CHECK, Rect::new(PAD, y, 16.0, 24.0), 12.0, p.green);
        let text = if spared {
            "Вашої адреси цей графік не стосується"
        } else {
            "Відключень не заплановано"
        };
        ui.text(text, Rect::new(PAD + 22.0, y, W - 2.0 * PAD - 22.0, 24.0), SMALL, p.text2, Align::Start);
        y += 24.0;
    } else {
        let cw = (W - 2.0 * PAD - 8.0) / 2.0;
        let now_abs = m.now.minute() as i64 + if di == 0 { 0 } else { -1440 };
        for (i, &(a, b)) in iv.iter().enumerate() {
            let cx = PAD + (i % 2) as f32 * (cw + 8.0);
            let cy = y + (i / 2) as f32 * 34.0;
            let chip = Rect::new(cx, cy, cw, 28.0);
            let past = (b as i64) <= now_abs;
            let current = (a as i64) <= now_abs && now_abs < b as i64;
            if current {
                ui.round(chip, 6.0, p.off.alpha(0.16));
                ui.stroke(chip, 6.0, p.off.alpha(0.55), 1.0);
            } else {
                ui.round(chip, 6.0, p.card);
                ui.stroke(chip, 6.0, p.stroke.alpha(if p.dark { 0.7 } else { 1.0 }), 1.0);
            }
            let tc = if past { p.text3 } else { p.text };
            ui.circle(chip.x + 12.0, chip.cy(), 3.0, if past { p.text3 } else { p.off });
            let label = format!("{}–{}", fmt::hm(a), fmt::hm(b));
            ui.text(&label, Rect::new(chip.x + 21.0, chip.y, chip.w - 70.0, chip.h), BODY.semibold(), tc, Align::Start);
            ui.text(&fmt::span(b - a), Rect::new(chip.r() - 68.0, chip.y, 58.0, chip.h), SMALL, p.text3, Align::End);
        }
        y += iv.len().div_ceil(2) as f32 * 34.0 - 6.0;
    }
    if let Some(at) = hover {
        readout(ui, r, mask, at);
    }
    y
}

fn not_published(ui: &mut Ui<Hit>, di: usize, y: f32) -> f32 {
    let p = ui.p;
    let r = Rect::new(PAD, y, W - 2.0 * PAD, 52.0);
    ui.round(r, 8.0, p.card);
    ui.stroke(r, 8.0, p.stroke.alpha(0.6), 1.0);
    ui.icon(glyph::CALENDAR, Rect::new(r.x + 12.0, r.y, 24.0, r.h), 16.0, p.text3);
    let (title, detail) = if di == 0 {
        ("Графіка на сьогодні немає", "Щойно з’явиться, покажемо його тут")
    } else {
        ("Графік ще не опубліковано", "Зазвичай з’являється напередодні ввечері")
    };
    ui.text(title, Rect::new(r.x + 44.0, r.y + 8.0, r.w - 56.0, 18.0), BODY, p.text2, Align::Start);
    ui.text(detail, Rect::new(r.x + 44.0, r.y + 27.0, r.w - 56.0, 16.0), CAPTION, p.text3, Align::Start);
    r.b()
}

fn tone_color(t: Tone, p: &Palette) -> Color {
    match t {
        Tone::Calm => p.green,
        Tone::Soon => p.orange,
        Tone::Alert | Tone::Off => p.red,
        Tone::Muted => p.text3,
    }
}

fn queue_cards(ui: &mut Ui<Hit>, m: &Model, qs: &[usize], y0: f32) -> f32 {
    let p = ui.p;
    let compact = m.compact || qs.len() > 3;
    let row_h = if compact { 46.0 } else { 58.0 };
    let (pad, badge_h) = if compact { (6.0, 30.0) } else { (11.0, 36.0) };
    let r = Rect::new(PAD, y0, W - 2.0 * PAD, row_h * qs.len() as f32);
    ui.card(r);
    for (i, &q) in qs.iter().enumerate() {
        let line = queue_line(m.plan, q, m.queues, &m.now, m.warn_min);
        let y = r.y + i as f32 * row_h;
        if i > 0 {
            ui.line(r.x + 66.0, y, r.r() - 14.0, y, p.stroke.alpha(if p.dark { 0.9 } else { 1.0 }), 1.0);
        }
        let color = tone_color(line.tone, p);
        let badge = Rect::new(r.x + 12.0, y + (row_h - badge_h) / 2.0, 42.0, badge_h);
        ui.round(badge, 8.0, color.alpha(if p.dark { 0.17 } else { 0.13 }));
        ui.text(QUEUES[q], badge, Font::display(15.0, 700), color, Align::Center);
        let tx = r.x + 66.0;
        ui.text(&line.title, Rect::new(tx, y + pad, r.r() - tx - 12.0, 18.0), BODY.semibold(), p.text, Align::Start);
        let dc = match line.tone {
            Tone::Soon => p.orange,
            Tone::Alert => p.red,
            _ => p.text2,
        };
        ui.text(&line.detail, Rect::new(tx, y + pad + 19.0, r.r() - tx - 12.0, 17.0), SMALL, dc, Align::Start);
    }
    r.b()
}

fn queues_day(ui: &mut Ui<Hit>, m: &Model, qs: &[usize], di: usize, y0: f32) -> f32 {
    let p = ui.p;
    let date = m.now.date.add_days(di as i64);
    let y = y0 + 20.0;
    let title = if di == 0 { "Сьогодні" } else { "Завтра" };
    let (tw, _) = ui.measure(title, BODY.semibold());
    ui.text(title, Rect::new(PAD, y, tw + 2.0, 20.0), BODY.semibold(), p.text, Align::Start);
    ui.text(&fmt::day_long(date), Rect::new(PAD + tw + 8.0, y, 180.0, 20.0), SMALL, p.text3, Align::Start);
    if m.plan.day(date).is_none() {
        return not_published(ui, di, y + 28.0);
    }
    let gx = PAD + 34.0;
    let gw = W - PAD - gx;
    let (row_h, pitch) = (18.0, 24.0);
    let top = y + 34.0;
    for (i, &q) in qs.iter().enumerate() {
        let ry = top + i as f32 * pitch;
        ui.text(QUEUES[q], Rect::new(PAD, ry, 32.0, row_h), SMALL.semibold(), p.text, Align::Start);
        let track = Rect::new(gx, ry, gw, row_h);
        ui.round(track, 4.0, p.track);
        for hh in [6u32, 12, 18] {
            let x = gx + gw * (hh * 60) as f32 / 1440.0;
            ui.line(x, ry, x, ry + row_h, p.bg.alpha(0.5), 1.0);
        }
        let color = off_color(p, m.plan.exempt(date, q));
        for (a, b) in intervals(m.plan.table(date, q).unwrap_or(0)) {
            let x0 = gx + gw * a as f32 / 1440.0;
            let x1 = gx + gw * b as f32 / 1440.0;
            ui.round(Rect::new(x0, ry, x1 - x0, row_h).inset(1.0, 2.0), 3.0, color);
        }
    }
    let bottom = top + qs.len() as f32 * pitch - (pitch - row_h);
    if di == 0 {
        let x = gx + gw * m.now.minute() as f32 / 1440.0;
        ui.fill(Rect::new(gx, top, x - gx, bottom - top), p.bg.alpha(0.35));
        ui.line(x, top - 4.0, x, bottom + 2.0, p.text, 2.0);
        ui.circle(x, top - 4.0, 3.0, p.text);
    }
    axis(ui, Rect::new(gx, 0.0, gw, 0.0), bottom + 5.0);
    if m.compact || qs.len() > 3 {
        return bottom + 20.0;
    }
    let mut yy = bottom + 26.0;
    for &q in qs {
        let iv = intervals(m.plan.mask(date, q).unwrap_or(0));
        let hours = if m.plan.exempt(date, q) {
            "вашої адреси не стосується".to_string()
        } else if iv.is_empty() {
            "без вимкнень".to_string()
        } else {
            fmt::intervals(&iv)
        };
        ui.text(QUEUES[q], Rect::new(PAD, yy, 32.0, 18.0), SMALL.semibold(), p.text2, Align::Start);
        yy += ui.para(&hours, gx, yy + 1.0, gw, SMALL, p.text2).max(18.0) + 2.0;
    }
    yy - 2.0
}

fn pick_queue(ui: &mut Ui<Hit>, y0: f32) -> f32 {
    let p = ui.p;
    let r = Rect::new(PAD, y0, W - 2.0 * PAD, 150.0);
    ui.card(r);
    if let Some(c) = ui.canvas() {
        c.logo(r.x + 16.0, r.y + 16.0, 26.0);
    }
    ui.text(
        "Оберіть свою чергу",
        Rect::new(r.x + 52.0, r.y + 17.0, r.w - 68.0, 24.0),
        Font::display(17.0, 600),
        p.text,
        Align::Start,
    );
    ui.para(
        "Щоб бачити свій графік і отримувати попередження, вкажіть підчергу або знайдіть її за адресою.",
        r.x + 16.0,
        r.y + 50.0,
        r.w - 32.0,
        SMALL,
        p.text2,
    );
    ui.button(Rect::new(r.x + 16.0, r.b() - 48.0, 150.0, 32.0), "Обрати чергу", Btn::Accent, Hit::Settings, true);
    r.b()
}

fn no_data(ui: &mut Ui<Hit>, m: &Model, y0: f32) -> f32 {
    let p = ui.p;
    let calm = m.sync.last_ok.is_some();
    let r = Rect::new(PAD, y0, W - 2.0 * PAD, if calm { 104.0 } else { 132.0 });
    ui.card(r);
    if calm {
        ui.icon(glyph::CALENDAR, Rect::new(r.x + 16.0, r.y + 14.0, 22.0, 26.0), 18.0, p.text2);
        ui.text(
            "Графіка зараз немає",
            Rect::new(r.x + 48.0, r.y + 14.0, r.w - 64.0, 26.0),
            Font::display(17.0, 600),
            p.text,
            Align::Start,
        );
        ui.para(
            "Обленерго не публікувало відключень ні на сьогодні, ні на завтра. Щойно графік вийде, він буде тут.",
            r.x + 16.0,
            r.y + 52.0,
            r.w - 32.0,
            SMALL,
            p.text2,
        );
    } else if m.sync.error.is_some() && !m.sync.busy {
        ui.icon(glyph::WARNING, Rect::new(r.x + 16.0, r.y + 16.0, 22.0, 22.0), 16.0, p.orange);
        ui.text(
            "Не вдалося завантажити графік",
            Rect::new(r.x + 46.0, r.y + 16.0, r.w - 60.0, 22.0),
            BODY.semibold(),
            p.text,
            Align::Start,
        );
        let err = m.sync.error.clone().unwrap_or_default();
        ui.text(&err, Rect::new(r.x + 46.0, r.y + 40.0, r.w - 60.0, 18.0), SMALL, p.text2, Align::Start);
        ui.button(Rect::new(r.x + 16.0, r.b() - 48.0, 160.0, 32.0), "Спробувати ще", Btn::Accent, Hit::Retry, true);
    } else {
        ui.spinner(r.cx(), r.y + 48.0, 11.0, m.t, p.text2);
        ui.text("Завантажуємо графік…", Rect::new(r.x, r.y + 76.0, r.w, 20.0), BODY, p.text2, Align::Center);
        ui.text("з сайту обленерго", Rect::new(r.x, r.y + 96.0, r.w, 16.0), CAPTION, p.text3, Align::Center);
    }
    r.b()
}

fn all_queues(ui: &mut Ui<Hit>, m: &Model, y0: f32, switcher: bool) -> f32 {
    let p = ui.p;
    let mut y = y0;
    let day = if switcher { m.day } else { 0 };
    if switcher {
        let names = ["Сьогодні", "Завтра"];
        ui.segmented(Rect::new(PAD, y, W - 2.0 * PAD, 32.0), &names, day, true, Hit::Day);
        y += 44.0;
    } else {
        y += 14.0;
        ui.text("Усі черги сьогодні", Rect::new(PAD, y, 200.0, 20.0), BODY.semibold(), p.text, Align::Start);
        y += 28.0;
    }
    let date = m.now.date.add_days(day as i64);
    let Some(dp) = m.plan.day(date) else {
        let r = Rect::new(PAD, y, W - 2.0 * PAD, 52.0);
        ui.round(r, 8.0, p.card);
        ui.icon(glyph::CALENDAR, Rect::new(r.x + 12.0, r.y, 24.0, r.h), 16.0, p.text3);
        ui.text("Графік ще не опубліковано", Rect::new(r.x + 44.0, r.y, r.w - 56.0, r.h), BODY, p.text2, Align::Start);
        return r.b();
    };
    let gx = PAD + 34.0;
    let gr = Rect::new(gx, y + 18.0, W - PAD - gx, 0.0);
    axis(ui, gr, y);
    let row_h = 16.0;
    let pitch = 21.0;
    let top = y + 18.0;
    let mut hover_row = None;
    for (qi, &mask) in dp.off.iter().enumerate() {
        let ry = top + qi as f32 * pitch;
        let mine = m.queues.contains(&qi);
        let row = Rect::new(PAD - 6.0, ry - 2.5, W - 2.0 * PAD + 12.0, row_h + 5.0);
        ui.zone(row, Hit::Row(qi));
        if ui.is_hover(Hit::Row(qi)) {
            hover_row = Some((qi, mask));
            ui.round(row, 6.0, p.hover);
        }
        if mine {
            ui.round(row, 6.0, p.accent.alpha(0.16));
        }
        let lc = if mine { p.text } else { p.text2 };
        let lf = if mine { SMALL.semibold() } else { SMALL };
        ui.text(QUEUES[qi], Rect::new(PAD, ry, 32.0, row_h), lf, lc, Align::Start);
        let track = Rect::new(gx, ry, gr.w, row_h);
        ui.round(track, 4.0, p.track);
        for hh in [6u32, 12, 18] {
            let x = gx + gr.w * (hh * 60) as f32 / 1440.0;
            ui.line(x, ry, x, ry + row_h, p.bg.alpha(0.5), 1.0);
        }
        for (a, b) in intervals(mask) {
            let x0 = track.x + track.w * a as f32 / 1440.0;
            let x1 = track.x + track.w * b as f32 / 1440.0;
            ui.round(Rect::new(x0, ry, x1 - x0, row_h).inset(1.0, 2.0), 3.0, p.off);
        }
    }
    let bottom = top + 12.0 * pitch - (pitch - row_h);
    if day == 0 {
        let x = gx + gr.w * m.now.minute() as f32 / 1440.0;
        ui.fill(Rect::new(gx, top, x - gx, bottom - top), p.bg.alpha(0.35));
        ui.line(x, top - 4.0, x, bottom + 2.0, p.text, 2.0);
        ui.circle(x, top - 4.0, 3.0, p.text);
    }
    let mut y = bottom + 12.0;
    let info = match hover_row.or(m.queues.first().and_then(|&q| dp.off.get(q).map(|&mk| (q, mk)))) {
        Some((q, mask)) => {
            let iv = intervals(mask);
            if iv.is_empty() {
                format!("{}: без вимкнень", QUEUES[q])
            } else {
                format!("{}: {}", QUEUES[q], fmt::intervals(&iv))
            }
        }
        None => "Наведіть на чергу, щоб побачити години".into(),
    };
    y += ui.para(&info, PAD, y, W - 2.0 * PAD, SMALL, p.text2);
    y
}

fn footer(ui: &mut Ui<Hit>, m: &Model, y0: f32) -> f32 {
    let p = ui.p;
    ui.line(0.0, y0, W, y0, p.stroke.alpha(0.8), 1.0);
    let y = y0 + 1.0;
    let h = 46.0;
    let s = m.sync;
    let (dot, text) = match (&s.error, s.last_ok) {
        (Some(e), _) => {
            let retry = s.retry_at.map(|t| (t - m.now.unix).max(0)).filter(|&t| t > 0);
            let tail = match retry {
                Some(t) => format!(" · повтор через {t} с"),
                None => String::new(),
            };
            (p.orange, format!("{e}{tail}"))
        }
        (None, Some(t)) => (p.green, format!("Оновлено {}", fmt::ago(m.now.unix - t))),
        (None, None) => (p.text3, "Підключення…".to_string()),
    };
    ui.circle(PAD + 3.5, y + h / 2.0, 3.5, dot);
    ui.text(&text, Rect::new(PAD + 14.0, y, W - 2.0 * PAD - 130.0, h), SMALL, p.text3, Align::Start);
    let label = match (m.view, m.queues.len()) {
        (View::All, 1) => "Моя черга",
        (View::All, n) if n > 1 => "Мої черги",
        _ => "Усі черги",
    };
    if !m.queues.is_empty() || m.view == View::All {
        ui.link(W - PAD, y + 11.0, 24.0, label, Some(glyph::CHEVRON_RIGHT), Hit::ToggleView, true);
    }
    y + h
}

pub struct Flyout {
    pub s: Surface<Hit>,
    pub view: View,
    pub day: usize,
    pub height: f32,
    pub preview: bool,
    pub grow_up: bool,
    pub work: RECT,
    pub compact: bool,
}

pub fn place(work: RECT, full: RECT, w: i32, h: i32, dpi: u32) -> (i32, i32, bool) {
    let m = (12 * dpi / 96) as i32;
    let h = h.min(work.bottom - work.top - 2 * m);
    if work.top > full.top {
        (work.right - m - w, work.top + m, false)
    } else if work.left > full.left {
        (work.left + m, work.bottom - m - h, true)
    } else {
        (work.right - m - w, work.bottom - m - h, true)
    }
}

impl App {
    fn flyout_model(&self, now: Now) -> Model<'_> {
        let f = self.flyout.as_deref();
        Model {
            plan: &self.plan,
            queues: &self.cfg.queues,
            region: crate::providers::region(&self.cfg.region),
            now,
            sync: &self.sync,
            view: f.map_or(View::Mine, |f| f.view),
            day: f.map_or(0, |f| f.day),
            warn_min: self.cfg.warn_min,
            t: self.anim_time(),
            compact: f.is_some_and(|f| f.compact),
        }
    }

    fn flyout_fit(&self, max: f32) -> (f32, bool) {
        let mut m = self.flyout_model(crate::kyiv::now());
        let height = |m: &Model| paint(&mut Ui::new(None, &self.gfx, self.pal), m).ceil();
        m.compact = false;
        let full = height(&m);
        if full <= max {
            return (full, false);
        }
        m.compact = true;
        (height(&m), true)
    }

    pub fn flyout_visible(&self) -> bool {
        self.flyout.as_ref().is_some_and(|f| unsafe { IsWindowVisible(f.s.hwnd) }.as_bool())
    }

    pub fn show_flyout(&mut self, anchor: Option<POINT>, preview: bool) {
        if let Some(old) = self.flyout.take() {
            unsafe {
                let _ = DestroyWindow(old.s.hwnd);
            }
        }
        let mons = sys::monitors();
        let chosen = (self.cfg.monitor != "auto")
            .then(|| mons.iter().find(|m| m.device.eq_ignore_ascii_case(&self.cfg.monitor)))
            .flatten();
        let handle = match (chosen, anchor) {
            (Some(m), _) => m.handle,
            (None, Some(pt)) => sys::monitor_at(pt),
            (None, None) => {
                let mut pt = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut pt);
                }
                sys::monitor_at(pt)
            }
        };
        let Some(mon) = mons.iter().find(|m| m.handle == handle).or(mons.first()).cloned() else { return };
        let dpi = mon.dpi();
        let k = dpi as f32 / 96.0;
        let max_h = mon.work.bottom - mon.work.top - 2 * (12 * dpi / 96) as i32;
        let (h_dip, compact) = self.flyout_fit(max_h as f32 / k);
        let (w, h) = ((W * k).round() as i32, (h_dip * k).round() as i32);
        let (x, y, grow_up) = place(mon.work, mon.rect, w, h, dpi);
        let h = h.min(mon.work.bottom - mon.work.top - 2 * (12 * dpi / 96) as i32);
        unsafe {
            let ex = WS_EX_TOOLWINDOW | WS_EX_TOPMOST | if preview { WS_EX_NOACTIVATE } else { WINDOW_EX_STYLE(0) };
            let Ok(hwnd) =
                CreateWindowExW(ex, CLASS, w!("Світло"), WS_POPUP, x, y, w, h, None, None, Some(self.instance), None)
            else {
                return;
            };
            let round = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &round as *const _ as *const _,
                size_of_val(&round) as u32,
            );
            let dark = BOOL(self.pal.dark as i32);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
            self.flyout = Some(Box::new(Flyout {
                s: Surface::new(hwnd),
                view: View::Mine,
                day: 0,
                height: h_dip,
                preview,
                grow_up,
                work: mon.work,
                compact,
            }));
            if preview {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                SetTimer(Some(hwnd), TIMER_PREVIEW, 2600, None);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
            }
            SetTimer(Some(hwnd), TIMER_TICK, 1000, None);
            if self.sync.busy {
                SetTimer(Some(hwnd), TIMER_ANIM, 33, None);
            }
        }
    }

    pub fn hide_flyout(&mut self) {
        if let Some(f) = self.flyout.as_ref() {
            unsafe {
                let _ = ShowWindow(f.s.hwnd, SW_HIDE);
                let _ = PostMessageW(Some(f.s.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            self.flyout_hidden_at = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
        }
    }

    pub fn toggle_flyout(&mut self, anchor: Option<POINT>) {
        let now = unsafe { windows::Win32::System::SystemInformation::GetTickCount64() };
        if self.flyout_visible() && !self.flyout.as_ref().is_some_and(|f| f.preview) {
            self.hide_flyout();
        } else if now.saturating_sub(self.flyout_hidden_at) > 350 {
            self.show_flyout(anchor, false);
        }
    }

    pub fn refresh_flyout(&mut self) {
        let Some(f) = self.flyout.as_ref() else { return };
        if !unsafe { IsWindowVisible(f.s.hwnd) }.as_bool() {
            return;
        }
        let hwnd = f.s.hwnd;
        if self.sync.busy {
            unsafe {
                SetTimer(Some(hwnd), TIMER_ANIM, 33, None);
            }
        }
        self.resize_flyout();
        if let Some(f) = self.flyout.as_ref() {
            f.s.invalidate();
        }
    }

    fn resize_flyout(&mut self) {
        let Some(f) = self.flyout.as_ref() else { return };
        let k = f.s.scale();
        let max_h = f.work.bottom - f.work.top - 2 * (12.0 * k) as i32;
        let (h_dip, compact) = self.flyout_fit(max_h as f32 / k);
        let Some(f) = self.flyout.as_mut() else { return };
        f.compact = compact;
        if (h_dip - f.height).abs() < 0.5 {
            return;
        }
        f.height = h_dip;
        let mut rc = RECT::default();
        unsafe {
            let _ = GetWindowRect(f.s.hwnd, &mut rc);
            let h = ((h_dip * k).round() as i32).min(max_h);
            let y = if f.grow_up { rc.bottom - h } else { rc.top };
            let _ = SetWindowPos(f.s.hwnd, None, rc.left, y, rc.right - rc.left, h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    fn flyout_click(&mut self, hit: Hit) {
        match hit {
            Hit::Refresh | Hit::Retry => self.refresh_now(),
            Hit::Settings => {
                self.hide_flyout();
                self.open_settings();
            }
            Hit::Address => {
                self.hide_flyout();
                self.open_address();
            }
            Hit::ToggleView => {
                if let Some(f) = self.flyout.as_mut() {
                    f.view = if f.view == View::Mine { View::All } else { View::Mine };
                    f.day = 0;
                }
                self.refresh_flyout();
            }
            Hit::Day(d) => {
                if let Some(f) = self.flyout.as_mut() {
                    f.day = d;
                }
                self.refresh_flyout();
            }
            Hit::Timeline(_) | Hit::Row(_) => {}
        }
    }

    fn paint_flyout(&mut self) {
        let now = crate::kyiv::now();
        let Some(mut f) = self.flyout.take() else { return };
        let m = Model {
            plan: &self.plan,
            queues: &self.cfg.queues,
            region: crate::providers::region(&self.cfg.region),
            now,
            sync: &self.sync,
            view: f.view,
            day: f.day,
            warn_min: self.cfg.warn_min,
            t: self.anim_time(),
            compact: f.compact,
        };
        f.s.paint(&self.gfx, self.pal, |ui| {
            paint(ui, &m);
        });
        self.flyout = Some(f);
    }

    pub fn flyout_msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        if self.flyout.as_ref().is_none_or(|f| f.s.hwnd != hwnd) {
            return None;
        }
        match msg {
            WM_PAINT => self.paint_flyout(),
            WM_SIZE => self.flyout.as_mut()?.s.resized(),
            WM_MOUSEMOVE => {
                let f = self.flyout.as_mut()?;
                if f.s.mouse_move(lp, true) {
                    f.s.invalidate();
                }
            }
            WM_MOUSELEAVE => self.flyout.as_mut()?.s.mouse_leave(),
            WM_LBUTTONDOWN => self.flyout.as_mut()?.s.button_down(lp),
            WM_LBUTTONUP => {
                if let Some(hit) = self.flyout.as_mut()?.s.button_up(lp) {
                    self.flyout_click(hit);
                }
            }
            WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
                self.flyout.as_ref()?.s.set_cursor();
                return Some(LRESULT(1));
            }
            WM_MOUSEACTIVATE if self.flyout.as_ref()?.preview => return Some(LRESULT(MA_NOACTIVATE as isize)),
            WM_ACTIVATE => {
                let f = self.flyout.as_ref()?;
                if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE && !f.preview {
                    self.hide_flyout();
                }
            }
            WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => self.hide_flyout(),
            WM_TIMER => match wp.0 {
                TIMER_TICK => self.flyout.as_ref()?.s.invalidate(),
                TIMER_ANIM => {
                    let f = self.flyout.as_ref()?;
                    if !self.sync.busy {
                        unsafe {
                            let _ = KillTimer(Some(hwnd), TIMER_ANIM);
                        }
                    }
                    f.s.invalidate();
                }
                TIMER_PREVIEW => self.hide_flyout(),
                _ => {}
            },
            WM_DPICHANGED => {
                let f = self.flyout.as_mut()?;
                f.s.set_dpi((wp.0 & 0xFFFF) as u32);
                let r = unsafe { &*(lp.0 as *const RECT) };
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            WM_NCDESTROY => unsafe {
                let _ = PostMessageW(Some(self.host), WM_REAP, WPARAM(0), LPARAM(0));
            },
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

pub unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_ERASEBKGND {
            return LRESULT(1);
        }
        if let Some(app) = try_app()
            && let Some(r) = app.flyout_msg(hwnd, msg, wp, lp)
        {
            return r;
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}
