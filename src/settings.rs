//! Settings window: your queues (pick them or find one by address), notifications, panel
//! placement, the taskbar text and autostart. Every change applies at once; there is no
//! "Save" button.

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::{EM_SETLIMITTEXT, EM_SETSEL, SetWindowTheme, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, SetFocus, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_TAB};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PCWSTR, w};

use crate::app::{App, WM_REAP, try_app};
use crate::config::{AddrOutcome, Config, LabelOn, MAX_QUEUES, WARN_CHOICES};
use crate::fmt;
use crate::gfx::{Align, Font, Rect, glyph};
use crate::kyiv::Now;
use crate::providers::{self, AddrRow, LookupError, QueueGroup, REGIONS, Verdict, verdict};
use crate::schedule::{Plan, QUEUES, intervals};
use crate::sys::{self, Monitor};
use crate::theme::Palette;
use crate::ui::{BODY, Btn, CAPTION, SMALL, Ui};
use crate::win::Surface;
use crate::worker::Cmd;

pub const CLASS: PCWSTR = w!("SvitloMonitorSettings");
pub const W: f32 = 720.0;
pub const H: f32 = 640.0;

const WM_EDIT_ENTER: u32 = WM_APP + 20;
const WM_EDIT_TAB: u32 = WM_APP + 21;
const TIMER_ANIM: usize = 1;
const EDIT_ID: usize = 100;
const PLACEHOLDERS: [&str; 3] = ["напр. Луцьк", "необов’язково", ""];

/// The hint of field `i`: the settlement field suggests the region's main city.
fn placeholder(i: usize, region: &str) -> &'static str {
    match (i, region) {
        (0, "lviv") => "напр. Львів",
        _ => PLACEHOLDERS[i.min(2)],
    }
}
pub const REPO: &str = "https://github.com/PainFrenemy2/svitlo-monitor";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hit {
    Region,
    Queue(usize),
    OnlyQueue(usize),
    Field(usize),
    Find,
    OpenLookup,
    Result(usize),
    Warn,
    WarnMin(usize),
    Return,
    Changes,
    TestToast,
    Monitor,
    ShowWhere,
    Label,
    Autostart,
    Site,
    Source,
    Release,
}

pub enum Lookup {
    Idle,
    Busy,
    Found {
        rows: Vec<AddrRow>,
        verdict: Verdict,
        outcome: Option<AddrOutcome>,
    },
    /// The site lets only browsers in: the search goes on in a browser window.
    Web,
    Blocked,
    Failed(String),
    Invalid(&'static str),
}

// ---------------------------------------------------------------- layout

const LX: f32 = 24.0;
const LW: f32 = 400.0;
const RX: f32 = 440.0;
const RW: f32 = 256.0;
const IX: f32 = LX + 20.0;
const IW: f32 = LW - 40.0;
const FIELDS_Y: f32 = 360.0;
const RESULTS_Y: f32 = 452.0;
const ROW_H: f32 = 27.0;
const VISIBLE_ROWS: usize = 5;

fn field_rect(i: usize) -> Rect {
    match i {
        0 => Rect::new(IX, FIELDS_Y, 156.0, 34.0),
        1 => Rect::new(IX + 164.0, FIELDS_Y, 128.0, 34.0),
        _ => Rect::new(IX + 300.0, FIELDS_Y, 60.0, 34.0),
    }
}

fn region_rect() -> Rect {
    Rect::new(IX, 122.0, IW, 34.0)
}

fn monitor_rect() -> Rect {
    Rect::new(RX + 20.0, 336.0, RW - 40.0, 34.0)
}

fn label_rect() -> Rect {
    Rect::new(RX + 20.0, 434.0, RW - 40.0, 34.0)
}

pub struct Model<'a> {
    pub cfg: &'a Config,
    pub plan: &'a Plan,
    pub now: Now,
    pub lookup: &'a Lookup,
    pub scroll: usize,
    pub focus: Option<usize>,
    pub monitors: &'a [Monitor],
    pub autostart: bool,
    pub t: f32,
    /// Snapshot mode: field contents drawn instead of live edit controls.
    pub fields: Option<[&'a str; 3]>,
    /// A newer version: (version, must be downloaded by hand).
    pub upgrade: Option<(&'a str, bool)>,
}

pub fn monitor_choice(cfg: &Config, mons: &[Monitor]) -> String {
    if cfg.monitor == "auto" {
        return "Автоматично — біля значка".into();
    }
    match mons.iter().position(|m| m.device.eq_ignore_ascii_case(&cfg.monitor)) {
        Some(i) => {
            let mut s = sys::monitor_label(mons, i);
            if mons[i].primary {
                s.push_str(" · основний");
            }
            s
        }
        None => "Недоступний — автоматично".into(),
    }
}

/// Where the taskbar text is, in the closed dropdown.
pub fn label_choice(cfg: &Config, mons: &[Monitor]) -> String {
    match &cfg.taskbar_label {
        LabelOn::Off => "Не показувати".into(),
        LabelOn::Main if mons.len() < 2 => "Біля годинника".into(),
        LabelOn::Main => "Основний монітор".into(),
        LabelOn::All => "На всіх моніторах".into(),
        LabelOn::Monitor(device) => match mons.iter().position(|m| m.device.eq_ignore_ascii_case(device)) {
            Some(i) => {
                let mut s = sys::monitor_label(mons, i);
                if mons[i].primary {
                    s.push_str(" · основний");
                }
                s
            }
            None => "Недоступний — основний".into(),
        },
    }
}

pub fn paint(ui: &mut Ui<Hit>, m: &Model) {
    let p = ui.p;
    ui.fill(Rect::new(0.0, 0.0, 4000.0, 4000.0), p.bg);
    queue_card(ui, m);
    notify_card(ui, m);
    panel_card(ui, m);
    about(ui, m);
    let _ = p;
}

fn queue_card(ui: &mut Ui<Hit>, m: &Model) {
    let p = ui.p;
    let cfg = m.cfg;
    ui.card(Rect::new(LX, 24.0, LW, H - 48.0));
    let title = if cfg.queues.len() > 1 { "Ваші черги" } else { "Ваша черга" };
    ui.text(title, Rect::new(IX, 42.0, IW, 26.0), Font::display(18.0, 600), p.text, Align::Start);
    ui.text(
        "Можна позначити кілька — наприклад, дім і роботу",
        Rect::new(IX, 70.0, IW, 18.0),
        SMALL,
        p.text2,
        Align::Start,
    );

    ui.text("Регіон", Rect::new(IX, 102.0, IW, 16.0), SMALL, p.text2, Align::Start);
    let region = providers::region(&cfg.region);
    ui.dropdown(region_rect(), &format!("{} · {}", region.name, region.company), Hit::Region);

    ui.text(
        "Підчерга — натисніть, щоб додати або прибрати",
        Rect::new(IX, 168.0, IW, 16.0),
        SMALL,
        p.text2,
        Align::Start,
    );
    let cw = (IW - 5.0 * 8.0) / 6.0;
    for (qi, name) in QUEUES.iter().enumerate() {
        let col = qi / 2;
        let row = qi % 2;
        let r = Rect::new(IX + col as f32 * (cw + 8.0), 188.0 + row as f32 * 40.0, cw, 32.0);
        ui.chip(r, name, cfg.queues.contains(&qi), Hit::Queue(qi));
    }

    // What the chosen queue means today: immediate feedback for the choice.
    let preview = match cfg.queues.as_slice() {
        [] => "Оберіть підчергу або знайдіть її за адресою нижче".to_string(),
        qs @ [_, _, ..] => {
            let names = qs.iter().map(|&q| QUEUES[q]).collect::<Vec<_>>().join(", ");
            if qs.len() >= MAX_QUEUES {
                format!("Стежимо за: {names} — це максимум")
            } else {
                format!("Стежимо за: {names}")
            }
        }
        &[q] => match m.plan.mask(m.now.date, q) {
            Some(mask) => {
                let iv = intervals(mask);
                if iv.is_empty() {
                    format!("Сьогодні для {}: без вимкнень", QUEUES[q])
                } else {
                    format!("Сьогодні для {}: {}", QUEUES[q], fmt::intervals(&iv))
                }
            }
            None => format!("Графік для {} на сьогодні ще не завантажено", QUEUES[q]),
        },
    };
    ui.icon(glyph::CLOCK, Rect::new(IX, 272.0, 16.0, 18.0), 12.0, p.text3);
    ui.text(&preview, Rect::new(IX + 22.0, 272.0, IW - 22.0, 18.0), SMALL, p.text2, Align::Start);

    ui.line(IX, 304.0, IX + IW, 304.0, p.stroke, 1.0);
    ui.text(
        "Не знаєте свою чергу? Знайдемо за адресою",
        Rect::new(IX, 316.0, IW, 20.0),
        BODY.semibold(),
        p.text,
        Align::Start,
    );
    for (i, label) in ["Населений пункт", "Вулиця", "Будинок"].iter().enumerate() {
        let r = field_rect(i);
        ui.text(label, Rect::new(r.x, 340.0, r.w, 16.0), CAPTION, p.text3, Align::Start);
        input_box(ui, r, i, m);
    }

    let busy = matches!(m.lookup, Lookup::Busy);
    ui.button(
        Rect::new(IX, 406.0, 150.0, 34.0),
        if busy { "Шукаємо…" } else { "Знайти чергу" },
        Btn::Accent,
        Hit::Find,
        !busy,
    );
    lookup_status(ui, m, Rect::new(IX + 162.0, 406.0, IW - 162.0, 34.0));
    lookup_results(ui, m);
}

fn input_box(ui: &mut Ui<Hit>, r: Rect, i: usize, m: &Model) {
    let p = ui.p;
    ui.zone(r, Hit::Field(i));
    ui.round(r, 6.0, p.input);
    let focused = m.focus == Some(i);
    ui.stroke(r, 6.0, if focused { p.text3 } else { p.stroke }, 1.0);
    if focused {
        // Windows 11 style: accent underline on the focused field.
        ui.round(Rect::new(r.x + 1.0, r.b() - 2.5, r.w - 2.0, 2.0), 1.0, p.accent);
    }
    if let Some(fields) = m.fields {
        let (text, color) =
            if fields[i].is_empty() { (placeholder(i, &m.cfg.region), p.text3) } else { (fields[i], p.text) };
        ui.text(text, Rect::new(r.x + 11.0, r.y, r.w - 18.0, r.h), BODY, color, Align::Start);
    }
}

fn lookup_status(ui: &mut Ui<Hit>, m: &Model, r: Rect) {
    let p = ui.p;
    let (g, color, text): (Option<char>, _, String) = match m.lookup {
        Lookup::Idle => (None, p.text3, "Досить назви села чи міста; вулиця й будинок уточнюють".into()),
        Lookup::Busy | Lookup::Web => {
            ui.spinner(r.x + 8.0, r.cy(), 6.0, m.t, p.text2);
            let text = if matches!(m.lookup, Lookup::Web) {
                "Шукаємо у вікні сайту обленерго…"
            } else {
                "Шукаємо на сайті обленерго…"
            };
            ui.text(text, Rect::new(r.x + 22.0, r.y, r.w - 22.0, r.h), SMALL, p.text2, Align::Start);
            return;
        }
        Lookup::Found { rows, verdict, outcome } => match verdict {
            Verdict::Queue(q) => {
                let q = *q;
                let text = match outcome {
                    Some(AddrOutcome::Added) => format!("Знайдено чергу {} — додано", QUEUES[q]),
                    Some(AddrOutcome::Replaced(old)) => {
                        format!("Черга адреси тепер {} (була {})", QUEUES[q], QUEUES[*old])
                    }
                    Some(AddrOutcome::Already) => format!("Знайдено: черга {} — вже обрана", QUEUES[q]),
                    _ => format!("Знайдено й обрано чергу {}", QUEUES[q]),
                };
                if m.cfg.queues.len() > 1 && m.cfg.queues.contains(&q) {
                    // Found while other queues are watched: offer to keep only this one.
                    ui.icon(glyph::CHECK, Rect::new(r.x, r.y, 16.0, 18.0), 12.0, p.green);
                    ui.text(&text, Rect::new(r.x + 22.0, r.y, r.w - 22.0, 18.0), SMALL, p.green, Align::Start);
                    let label = format!("Стежити лише за {}", QUEUES[q]);
                    ui.link(r.x + 22.0, r.y + 18.0, 18.0, &label, None, Hit::OnlyQueue(q), false);
                    return;
                }
                (Some(glyph::CHECK), p.green, text)
            }
            Verdict::NotInvolved => (Some(glyph::INFO), p.text2, "Адреса не входить у графіки відключень".into()),
            Verdict::Ambiguous => {
                let text = match result_list(m.lookup, &m.cfg.street) {
                    Some(ResultList::Groups(g)) => match g[0].queue {
                        Some(q) if g[0].rows * 10 >= rows.len() * 6 => {
                            format!("Здебільшого {} — оберіть або вкажіть вулицю", QUEUES[q])
                        }
                        _ => "Кілька черг — оберіть або вкажіть вулицю".into(),
                    },
                    _ => {
                        let what = if m.cfg.house.trim().is_empty() {
                            "Вкажіть будинок або оберіть"
                        } else {
                            "Оберіть"
                        };
                        format!("{what}: {}", fmt::count(rows.len(), "збіг", "збіги", "збігів"))
                    }
                };
                (Some(glyph::INFO), p.text2, text)
            }
            Verdict::NotFound => {
                (Some(glyph::WARNING), p.orange, "Нічого не знайдено — спробуйте частину назви".into())
            }
        },
        Lookup::Blocked => (Some(glyph::WARNING), p.orange, "Сайт обленерго пускає лише браузери".into()),
        Lookup::Failed(e) => (Some(glyph::WARNING), p.orange, format!("Не вдалося: {e}")),
        Lookup::Invalid(msg) => (Some(glyph::WARNING), p.orange, (*msg).into()),
    };
    let tx = if let Some(g) = g {
        ui.icon(g, Rect::new(r.x, r.y, 16.0, r.h), 12.0, color);
        r.x + 22.0
    } else {
        r.x
    };
    let tw = r.r() - tx;
    let th = ui.g.measure_wrapped(&text, SMALL, tw);
    ui.para(&text, tx, r.cy() - th / 2.0, tw, SMALL, if g.is_some() { color } else { p.text3 });
}

/// Lines of the result list: the rows, or for a search without a street that the rows do
/// not settle, one line per queue.
enum ResultList<'a> {
    Rows(&'a [AddrRow]),
    Groups(Vec<QueueGroup>),
}

impl ResultList<'_> {
    fn len(&self) -> usize {
        match self {
            ResultList::Rows(r) => r.len(),
            ResultList::Groups(g) => g.len(),
        }
    }
}

fn result_list<'a>(lookup: &'a Lookup, street: &str) -> Option<ResultList<'a>> {
    let Lookup::Found { rows, .. } = lookup else { return None };
    if rows.is_empty() {
        None
    } else if street.trim().is_empty() {
        // A place alone: its streets, gathered by queue.
        Some(ResultList::Groups(providers::by_queue(rows)))
    } else {
        Some(ResultList::Rows(rows))
    }
}

/// A group's line: one house is named with its number; otherwise as many streets as fit,
/// then how many more.
fn group_text(ui: &Ui<Hit>, g: &QueueGroup, lookup: &Lookup, width: f32) -> String {
    if let (1, Lookup::Found { rows, .. }) = (g.rows, lookup)
        && let Some(row) = rows.get(g.first)
        && !row.houses.is_empty()
    {
        return format!("{}, буд. {}", g.places[0], row.houses);
    }
    let line = |k: usize| {
        let shown = g.places[..k].join(", ");
        match g.places.len() - k {
            0 => shown,
            more => format!("{shown} та ще {more}"),
        }
    };
    (1..=g.places.len()).rev().map(line).find(|t| ui.measure(t, SMALL).0 <= width).unwrap_or_else(|| line(1))
}

/// The queue badge at the end of a result line.
fn queue_badge(ui: &mut Ui<Hit>, r: Rect, queue: Option<usize>, selected: bool) {
    let p = ui.p;
    let badge = Rect::new(r.r() - 52.0, r.y + 3.0, 44.0, r.h - 6.0);
    match queue {
        Some(q) => {
            ui.round(badge, 4.0, if selected { p.accent } else { p.card2 });
            ui.text(QUEUES[q], badge, SMALL.semibold(), if selected { p.on_accent } else { p.text }, Align::Center);
        }
        None => ui.text(
            "не залуч.",
            Rect::new(badge.x - 20.0, badge.y, badge.w + 20.0, badge.h),
            CAPTION,
            p.text3,
            Align::End,
        ),
    }
}

fn lookup_results(ui: &mut Ui<Hit>, m: &Model) {
    let p = ui.p;
    let area = Rect::new(IX, RESULTS_Y, IW, VISIBLE_ROWS as f32 * ROW_H);
    let list = result_list(m.lookup, &m.cfg.street);
    if let Some(ResultList::Groups(groups)) = &list {
        let first = m.scroll.min(groups.len().saturating_sub(VISIBLE_ROWS));
        for (k, g) in groups.iter().enumerate().skip(first).take(VISIBLE_ROWS) {
            let r = Rect::new(area.x - 6.0, area.y + (k - first) as f32 * ROW_H, area.w + 12.0, ROW_H - 3.0);
            let selected = g.queue.is_some_and(|q| m.cfg.queues.contains(&q));
            if g.queue.is_some() {
                ui.zone(r, Hit::Result(g.first));
            }
            if selected {
                ui.round(r, 6.0, p.accent.alpha(0.16));
            } else if ui.is_hover(Hit::Result(g.first)) {
                ui.round(r, 6.0, p.hover);
            }
            let text = group_text(ui, g, m.lookup, r.w - 72.0);
            ui.text(&text, Rect::new(r.x + 8.0, r.y, r.w - 72.0, r.h), SMALL, p.text, Align::Start);
            queue_badge(ui, r, g.queue, selected);
        }
        return;
    }
    match m.lookup {
        Lookup::Found { rows, .. } if !rows.is_empty() => {
            // One street: list just the houses; several: show where each row is.
            let one_place = rows.iter().all(|r| r.city == rows[0].city && r.street == rows[0].street);
            let first = m.scroll.min(rows.len().saturating_sub(VISIBLE_ROWS));
            for (k, (i, row)) in rows.iter().enumerate().skip(first).take(VISIBLE_ROWS).enumerate() {
                let r = Rect::new(area.x - 6.0, area.y + k as f32 * ROW_H, area.w + 12.0, ROW_H - 3.0);
                let selected = row.queue.is_some_and(|q| m.cfg.queues.contains(&q))
                    && providers::house_matches(&row.houses, &m.cfg.house);
                if row.queue.is_some() {
                    ui.zone(r, Hit::Result(i));
                }
                if selected {
                    ui.round(r, 6.0, p.accent.alpha(0.16));
                } else if ui.is_hover(Hit::Result(i)) {
                    ui.round(r, 6.0, p.hover);
                }
                if one_place {
                    let houses = format!("буд. {}", row.houses);
                    ui.text(&houses, Rect::new(r.x + 8.0, r.y, r.w - 72.0, r.h), SMALL, p.text, Align::Start);
                } else {
                    let place =
                        if row.street.is_empty() { row.city.clone() } else { format!("{}, {}", row.city, row.street) };
                    let (pw, _) = ui.measure(&place, SMALL.semibold());
                    let pw = pw.min(r.w * 0.55);
                    ui.text(&place, Rect::new(r.x + 8.0, r.y, pw + 1.0, r.h), SMALL.semibold(), p.text, Align::Start);
                    ui.text(
                        &row.houses,
                        Rect::new(r.x + 16.0 + pw, r.y, r.w - pw - 80.0, r.h),
                        SMALL,
                        p.text2,
                        Align::Start,
                    );
                }
                queue_badge(ui, r, row.queue, selected);
            }
            if rows.len() > VISIBLE_ROWS {
                // Scroll indicator.
                let track = Rect::new(area.r() + 9.0, area.y, 3.0, area.h - 3.0);
                let frac = VISIBLE_ROWS as f32 / rows.len() as f32;
                let pos = first as f32 / (rows.len() - VISIBLE_ROWS) as f32;
                let th = (track.h * frac).max(16.0);
                ui.round(Rect::new(track.x, track.y + (track.h - th) * pos, 3.0, th), 1.5, p.text3.alpha(0.6));
            }
        }
        Lookup::Blocked => {
            let h = ui.para(
                "Знайдіть адресу на сайті й позначте підчергу вище. Світло перевірятиме адресу раз на день і саме підставить чергу, щойно сайт відповість.",
                area.x,
                area.y,
                area.w,
                SMALL,
                p.text2,
            );
            ui.button(
                Rect::new(area.x, area.y + h + 10.0, 230.0, 32.0),
                "Відкрити пошук на сайті ↗",
                Btn::Subtle,
                Hit::OpenLookup,
                true,
            );
        }
        Lookup::Failed(_) => {
            ui.button(
                Rect::new(area.x, area.y, 230.0, 32.0),
                "Відкрити пошук на сайті ↗",
                Btn::Subtle,
                Hit::OpenLookup,
                true,
            );
        }
        _ => {}
    }
}

fn toggle_row(ui: &mut Ui<Hit>, y: f32, label: &str, on: bool, hit: Hit) {
    let p = ui.p;
    let x = RX + 20.0;
    let w = RW - 40.0;
    ui.zone(Rect::new(x - 6.0, y - 6.0, w - 44.0, 32.0), hit);
    ui.text(label, Rect::new(x, y - 2.0, w - 50.0, 24.0), BODY, p.text, Align::Start);
    ui.toggle(x + w - 40.0, y, on, hit);
}

fn notify_card(ui: &mut Ui<Hit>, m: &Model) {
    let p = ui.p;
    let cfg = m.cfg;
    let x = RX + 20.0;
    let w = RW - 40.0;
    ui.card(Rect::new(RX, 24.0, RW, 226.0));
    ui.text("Сповіщення", Rect::new(x, 42.0, w, 26.0), Font::display(18.0, 600), p.text, Align::Start);
    ui.link(x + w, 43.0, 26.0, "Перевірити", None, Hit::TestToast, true);
    toggle_row(ui, 80.0, "Перед вимкненням", cfg.warn, Hit::Warn);
    let sel = WARN_CHOICES.iter().position(|&v| v == cfg.warn_min).unwrap_or(2);
    ui.segmented(Rect::new(x, 110.0, w, 30.0), &["5 хв", "15 хв", "30 хв", "1 год"], sel, true, Hit::WarnMin);
    toggle_row(ui, 158.0, "Коли повернеться світло", cfg.notify_return, Hit::Return);
    toggle_row(ui, 194.0, "Зміни в графіку", cfg.notify_changes, Hit::Changes);
    ui.text("і графік на завтра, щойно вийде", Rect::new(x, 216.0, w - 50.0, 16.0), CAPTION, p.text3, Align::Start);
}

fn panel_card(ui: &mut Ui<Hit>, m: &Model) {
    let p = ui.p;
    let x = RX + 20.0;
    let w = RW - 40.0;
    ui.card(Rect::new(RX, 266.0, RW, 266.0));
    ui.text("Панель", Rect::new(x, 284.0, w, 26.0), Font::display(18.0, 600), p.text, Align::Start);
    ui.text("Відкривати на моніторі", Rect::new(x, 316.0, w, 16.0), SMALL, p.text2, Align::Start);
    ui.dropdown(monitor_rect(), &monitor_choice(m.cfg, m.monitors), Hit::Monitor);
    ui.link(x + 6.0, 374.0, 26.0, "Показати, де відкриється", Some(glyph::MONITOR), Hit::ShowWhere, false);
    ui.text("Напис на панелі завдань", Rect::new(x, 414.0, w, 16.0), SMALL, p.text2, Align::Start);
    ui.dropdown(label_rect(), &label_choice(m.cfg, m.monitors), Hit::Label);
    toggle_row(ui, 488.0, "Запускати з Windows", m.autostart, Hit::Autostart);
}

fn about(ui: &mut Ui<Hit>, m: &Model) {
    let p = ui.p;
    let y = 552.0;
    if let Some(c) = ui.canvas() {
        c.logo(RX + 4.0, y + 2.0, 28.0);
    }
    ui.text(
        &format!("Світло {}", env!("CARGO_PKG_VERSION")),
        Rect::new(RX + 42.0, y, RW - 42.0, 18.0),
        BODY.semibold(),
        p.text,
        Align::Start,
    );
    let (line, color) = match m.upgrade {
        Some((v, false)) => (format!("Оновиться до {v} після закриття"), p.text2),
        Some((v, true)) => (format!("Вийшла версія {v}"), p.text2),
        None => ("Монітор графіків відключень".to_string(), p.text3),
    };
    ui.text(&line, Rect::new(RX + 42.0, y + 18.0, RW - 42.0, 16.0), CAPTION, color, Align::Start);
    let w1 = ui.link(RX + 10.0, y + 46.0, 26.0, "Графік на сайті", Some(glyph::OPEN), Hit::Site, false);
    let (label, hit) = match m.upgrade {
        Some((_, true)) => ("Завантажити", Hit::Release),
        _ => ("GitHub", Hit::Source),
    };
    ui.link(RX + 10.0 + w1 + 22.0, y + 46.0, 26.0, label, Some(glyph::OPEN), hit, false);
}

// ---------------------------------------------------------------- window

pub struct Settings {
    pub s: Surface<Hit>,
    edits: [HWND; 3],
    font: HFONT,
    brush: HBRUSH,
    focus: Option<usize>,
    pub lookup: Lookup,
    pub lookup_id: u32,
    scroll: usize,
    autostart: bool,
    monitors: Vec<Monitor>,
}

impl Drop for Settings {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.font.0));
            let _ = DeleteObject(HGDIOBJ(self.brush.0));
        }
    }
}

fn make_font(dpi: u32) -> HFONT {
    unsafe {
        CreateFontW(
            -(((13 * dpi + 48) / 96) as i32),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI"),
        )
    }
}

fn window_text(hwnd: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(hwnd).max(0) as usize;
        let mut buf = vec![0u16; n + 1];
        let got = GetWindowTextW(hwnd, &mut buf).max(0) as usize;
        String::from_utf16_lossy(&buf[..got]).trim().to_string()
    }
}

pub fn set_caption_colors(hwnd: HWND, p: &Palette) {
    unsafe {
        let dark = BOOL(p.dark as i32);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
        let caption = COLORREF(p.bg.colorref());
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &caption as *const _ as *const _, 4);
        let text = COLORREF(p.text.colorref());
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_TEXT_COLOR, &text as *const _ as *const _, 4);
    }
}

impl Settings {
    fn layout_edits(&self) {
        let k = self.s.scale();
        let line = (20.0 * k).round() as i32;
        for (i, &e) in self.edits.iter().enumerate() {
            let r = field_rect(i);
            let x = ((r.x + 10.0) * k).round() as i32;
            let w = ((r.w - 18.0) * k).round() as i32;
            let y = (r.cy() * k).round() as i32 - line / 2;
            unsafe {
                let _ = MoveWindow(e, x, y, w, line, true);
            }
        }
    }

    fn fonts_changed(&mut self) {
        unsafe {
            let old = self.font;
            self.font = make_font(self.s.dpi);
            for &e in &self.edits {
                SendMessageW(e, WM_SETFONT, Some(WPARAM(self.font.0 as usize)), Some(LPARAM(1)));
            }
            let _ = DeleteObject(HGDIOBJ(old.0));
        }
        self.layout_edits();
    }
}

impl App {
    pub fn open_settings(&mut self) {
        if let Some(s) = self.settings.as_ref() {
            unsafe {
                let _ = ShowWindow(s.s.hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(s.s.hwnd);
            }
            return;
        }
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        let mons = sys::monitors();
        let handle = sys::monitor_at(pt);
        let Some(mon) = mons.iter().find(|m| m.handle == handle).or(mons.first()).cloned() else { return };
        let dpi = mon.dpi();
        let k = dpi as f32 / 96.0;
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let mut rc = RECT { left: 0, top: 0, right: (W * k).round() as i32, bottom: (H * k).round() as i32 };
        unsafe {
            let _ = AdjustWindowRectExForDpi(&mut rc, style, false, WINDOW_EX_STYLE(0), dpi);
        }
        let work = mon.work;
        let w = (rc.right - rc.left).min(work.right - work.left);
        let h = (rc.bottom - rc.top).min(work.bottom - work.top);
        let x = work.left + (work.right - work.left - w) / 2;
        let y = work.top + (work.bottom - work.top - h) / 2;
        unsafe {
            let Ok(hwnd) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                CLASS,
                w!("Світло — налаштування"),
                style,
                x,
                y,
                w,
                h,
                None,
                None,
                Some(self.instance),
                None,
            ) else {
                return;
            };
            set_caption_colors(hwnd, self.pal);
            let surface = Surface::new(hwnd);
            let font = make_font(surface.dpi);
            let mut edits = [HWND::default(); 3];
            let values = [&self.cfg.city, &self.cfg.street, &self.cfg.house];
            for (i, e) in edits.iter_mut().enumerate() {
                let Ok(h) = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("EDIT"),
                    &HSTRING::from(values[i].as_str()),
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                    0,
                    0,
                    10,
                    10,
                    Some(hwnd),
                    Some(HMENU((EDIT_ID + i) as *mut _)),
                    Some(self.instance),
                    None,
                ) else {
                    continue;
                };
                SendMessageW(h, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
                SendMessageW(h, EM_SETLIMITTEXT, Some(WPARAM(64)), None);
                let _ = SetWindowTheme(
                    h,
                    if self.pal.dark { w!("DarkMode_Explorer") } else { PCWSTR::null() },
                    PCWSTR::null(),
                );
                let _ = SetWindowSubclass(h, Some(edit_proc), i, 0);
                *e = h;
            }
            let settings = Settings {
                s: surface,
                edits,
                font,
                brush: CreateSolidBrush(COLORREF(self.pal.input.colorref())),
                focus: None,
                lookup: Lookup::Idle,
                lookup_id: 0,
                scroll: 0,
                autostart: sys::autostart_enabled(),
                monitors: mons,
            };
            settings.layout_edits();
            self.settings = Some(Box::new(settings));
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
    }

    pub fn refresh_settings(&mut self) {
        if let Some(s) = self.settings.as_ref() {
            s.s.invalidate();
        }
    }

    /// Palette changed: recolour the native parts too.
    pub fn settings_theme_changed(&mut self) {
        let pal = self.pal;
        if let Some(s) = self.settings.as_mut() {
            set_caption_colors(s.s.hwnd, pal);
            unsafe {
                let _ = DeleteObject(HGDIOBJ(s.brush.0));
                s.brush = CreateSolidBrush(COLORREF(pal.input.colorref()));
                for &e in &s.edits {
                    let _ = SetWindowTheme(
                        e,
                        if pal.dark { w!("DarkMode_Explorer") } else { PCWSTR::null() },
                        PCWSTR::null(),
                    );
                    let _ = InvalidateRect(Some(e), None, true);
                }
            }
            s.s.invalidate();
        }
    }

    fn settings_find(&mut self) {
        let Some(s) = self.settings.as_mut() else { return };
        let [city, street, house] = s.edits.map(window_text);
        if city.trim().chars().count() < 2 {
            s.lookup = Lookup::Invalid("Вкажіть населений пункт");
            s.s.invalidate();
            return;
        }
        self.lookup_seq += 1;
        s.lookup_id = self.lookup_seq;
        s.lookup = Lookup::Busy;
        s.scroll = 0;
        unsafe {
            SetTimer(Some(s.s.hwnd), TIMER_ANIM, 33, None);
        }
        s.s.invalidate();
        // Another address: its queue will be added next to the old address's queue.
        let same = |a: &str, b: &str| a.trim().to_lowercase() == b.trim().to_lowercase();
        if !(same(&city, &self.cfg.city) && same(&street, &self.cfg.street) && same(&house, &self.cfg.house)) {
            self.cfg.addr_queue = None;
        }
        self.cfg.city = city.clone();
        self.cfg.street = street.clone();
        self.cfg.house = house;
        self.cfg.save();
        let _ = self.worker.send(Cmd::Lookup { id: self.lookup_seq, city, street });
    }

    /// Result of an address search started from the settings window.
    pub fn lookup_done(&mut self, id: u32, result: Result<Vec<AddrRow>, LookupError>) {
        if self.settings.as_ref().is_none_or(|s| s.lookup_id != id) {
            return;
        }
        // A search that did not get through is retried in the background, from tomorrow.
        self.cfg.addr_pending = result.is_err();
        if self.cfg.addr_pending {
            self.cfg.address_checked = crate::kyiv::now().date.iso();
        }
        self.cfg.save();
        let state = match result {
            Ok(rows) => {
                let v = verdict(&rows, &self.cfg.street, &self.cfg.house);
                let outcome = match v {
                    Verdict::Queue(q) => Some(self.apply_address_queue(q)),
                    _ => None,
                };
                Lookup::Found { rows, verdict: v, outcome }
            }
            // The site lets only browsers in: the search goes on in one, on its page.
            Err(LookupError::Blocked) => match self.settings.as_ref().map(|s| s.s.hwnd) {
                Some(owner) if self.web_search(id, owner) => Lookup::Web,
                _ => Lookup::Blocked,
            },
            Err(LookupError::Other(e)) => Lookup::Failed(e),
        };
        if let Some(s) = self.settings.as_mut() {
            s.lookup = state;
            s.s.invalidate();
        }
    }

    /// The browser window of search `id` closed without an answer.
    pub fn web_ended(&mut self, id: u32) {
        if let Some(s) = self.settings.as_mut().filter(|s| s.lookup_id == id && matches!(s.lookup, Lookup::Web)) {
            s.lookup = Lookup::Blocked;
            s.s.invalidate();
        }
    }

    fn popup_menu(&self, hwnd: HWND, anchor: Rect, items: &[(String, bool, bool)]) -> Option<usize> {
        let s = self.settings.as_ref()?;
        let k = s.s.scale();
        unsafe {
            let menu = CreatePopupMenu().ok()?;
            for (i, (label, enabled, checked)) in items.iter().enumerate() {
                if label.is_empty() {
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                    continue;
                }
                let mut flags = MF_STRING;
                if !enabled {
                    flags |= MF_GRAYED;
                }
                if *checked {
                    flags |= MF_CHECKED;
                }
                let _ = AppendMenuW(menu, flags, i + 1, &HSTRING::from(label.as_str()));
            }
            let mut pt = POINT { x: (anchor.x * k) as i32, y: (anchor.b() * k) as i32 + 2 };
            let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut pt);
            let cmd = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN).0, pt.x, pt.y, hwnd, None);
            let _ = DestroyMenu(menu);
            (cmd.0 > 0).then(|| cmd.0 as usize - 1)
        }
    }

    fn settings_click(&mut self, hit: Hit) {
        let Some(hwnd) = self.settings.as_ref().map(|s| s.s.hwnd) else { return };
        match hit {
            Hit::Queue(q) => {
                let mut qs = self.cfg.queues.clone();
                match qs.iter().position(|&x| x == q) {
                    Some(i) => {
                        qs.remove(i);
                    }
                    None if qs.len() < MAX_QUEUES => qs.push(q),
                    None => return,
                }
                self.set_queues(qs);
            }
            Hit::OnlyQueue(q) => self.set_queues(vec![q]),
            Hit::Field(i) => {
                if let Some(s) = self.settings.as_ref() {
                    unsafe {
                        let _ = SetFocus(Some(s.edits[i]));
                    }
                }
            }
            Hit::Find => self.settings_find(),
            Hit::OpenLookup => sys::open_url(providers::lookup_url(&self.cfg.region)),
            Hit::Result(i) => {
                let q = match self.settings.as_ref().map(|s| &s.lookup) {
                    Some(Lookup::Found { rows, .. }) => rows.get(i).and_then(|r| r.queue),
                    _ => None,
                };
                if let Some(q) = q {
                    // The user points at their address's row.
                    let outcome = self.apply_address_queue(q);
                    if let Some(Lookup::Found { outcome: o, verdict, .. }) =
                        self.settings.as_mut().map(|s| &mut s.lookup)
                    {
                        *o = Some(outcome);
                        *verdict = Verdict::Queue(q);
                    }
                }
            }
            Hit::Warn => {
                self.cfg.warn = !self.cfg.warn;
                self.cfg.save();
            }
            Hit::WarnMin(i) => {
                self.cfg.warn_min = WARN_CHOICES[i];
                self.cfg.save();
                self.update_tray();
            }
            Hit::Return => {
                self.cfg.notify_return = !self.cfg.notify_return;
                self.cfg.save();
            }
            Hit::Changes => {
                self.cfg.notify_changes = !self.cfg.notify_changes;
                self.cfg.save();
            }
            Hit::TestToast => self.show_toast(&crate::notify::Toast {
                title: format!("Через {} вимкнуть світло", fmt::countdown_min(self.cfg.warn_min as i64)),
                body: "Так виглядатиме попередження. Сповіщення працюють".into(),
                icon: crate::tray::IconState::Soon { min: self.cfg.warn_min, alert: false },
                url: None,
            }),
            Hit::Region => {
                let items: Vec<(String, bool, bool)> = REGIONS
                    .iter()
                    .map(|r| {
                        let label =
                            if r.supported { r.name.to_string() } else { format!("{} — незабаром", r.name) };
                        (label, r.supported, r.id == self.cfg.region)
                    })
                    .collect();
                if let Some(i) = self.popup_menu(hwnd, region_rect(), &items) {
                    let id = REGIONS[i].id;
                    if REGIONS[i].supported && id != self.cfg.region {
                        self.cfg.region = id.to_string();
                        self.plan = Default::default();
                        self.sync = Default::default();
                        self.sync.busy = true;
                        let _ = self.worker.send(Cmd::SetRegion(id.to_string()));
                        self.set_queues(Vec::new());
                    }
                }
            }
            Hit::Monitor => {
                let mons = sys::monitors();
                let mut items =
                    vec![("Автоматично — біля значка в треї".to_string(), true, self.cfg.monitor == "auto")];
                items.push((String::new(), true, false));
                for (i, m) in mons.iter().enumerate() {
                    let (w, h) = m.resolution();
                    let primary = if m.primary { ", основний" } else { "" };
                    let label = format!("{} — {w}×{h}{primary}", sys::monitor_label(&mons, i));
                    items.push((label, true, m.device.eq_ignore_ascii_case(&self.cfg.monitor)));
                }
                if let Some(i) = self.popup_menu(hwnd, monitor_rect(), &items) {
                    self.cfg.monitor = if i == 0 { "auto".into() } else { mons[i - 2].device.clone() };
                    self.cfg.save();
                    if let Some(s) = self.settings.as_mut() {
                        s.monitors = mons;
                    }
                    self.show_flyout(None, true);
                }
            }
            Hit::ShowWhere => self.show_flyout(None, true),
            Hit::Label => {
                // Every monitor, marked where Windows shows no taskbar; the main one is
                // "next to the tray" whichever monitor that is.
                let mons = sys::monitors();
                let bars = crate::label::taskbars();
                let mut items = Vec::new();
                let mut values = Vec::new();
                for (i, m) in mons.iter().enumerate() {
                    let has_bar = m.primary || bars.iter().any(|b| b.device.eq_ignore_ascii_case(&m.device));
                    let (w, h) = m.resolution();
                    let name = sys::monitor_label(&mons, i);
                    let (label, value) = match (m.primary, has_bar) {
                        (true, _) if mons.len() < 2 => ("Біля годинника".to_string(), LabelOn::Main),
                        (true, _) => (format!("{name} — {w}×{h}, основний"), LabelOn::Main),
                        (false, true) => (format!("{name} — {w}×{h}"), LabelOn::Monitor(m.device.clone())),
                        (false, false) => {
                            (format!("{name} — немає панелі завдань"), LabelOn::Monitor(m.device.clone()))
                        }
                    };
                    items.push((label, has_bar, self.cfg.taskbar_label == value));
                    values.push(Some(value));
                }
                if bars.len() > 1 {
                    items.push(("На всіх моніторах".to_string(), true, self.cfg.taskbar_label == LabelOn::All));
                    values.push(Some(LabelOn::All));
                }
                items.push((String::new(), true, false));
                values.push(None);
                items.push(("Не показувати".to_string(), true, self.cfg.taskbar_label == LabelOn::Off));
                values.push(Some(LabelOn::Off));
                if let Some(i) = self.popup_menu(hwnd, label_rect(), &items)
                    && let Some(v) = values[i].clone()
                {
                    self.cfg.taskbar_label = v;
                    self.cfg.save();
                    if let Some(s) = self.settings.as_mut() {
                        s.monitors = mons;
                    }
                    self.update_tray();
                }
            }
            Hit::Autostart => {
                if let Some(s) = self.settings.as_mut() {
                    sys::set_autostart(!s.autostart);
                    s.autostart = sys::autostart_enabled();
                }
            }
            Hit::Site => sys::open_url(providers::site_url(&self.cfg.region)),
            Hit::Source => sys::open_url(REPO),
            Hit::Release => sys::open_url(crate::update::RELEASES),
        }
        self.refresh_settings();
    }

    pub fn paint_settings(&mut self) {
        let now = crate::kyiv::now();
        let t = self.anim_time();
        let upgrade = self.upgrade.as_ref().map(|u| (u.version(), matches!(u, crate::app::Upgrade::Manual(_))));
        let Some(s) = self.settings.as_deref_mut() else { return };
        let Settings { s: surface, lookup, scroll, focus, monitors, autostart, .. } = s;
        let m = Model {
            cfg: &self.cfg,
            plan: &self.plan,
            now,
            lookup,
            scroll: *scroll,
            focus: *focus,
            monitors,
            autostart: *autostart,
            t,
            fields: None,
            upgrade,
        };
        surface.paint(&self.gfx, self.pal, |ui| paint(ui, &m));
    }

    pub fn settings_msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        if self.settings.as_ref().is_none_or(|s| s.s.hwnd != hwnd) {
            return None;
        }
        match msg {
            WM_PAINT => self.paint_settings(),
            WM_SIZE => self.settings.as_mut()?.s.resized(),
            WM_MOUSEMOVE => {
                let s = self.settings.as_mut()?;
                if s.s.mouse_move(lp, false) {
                    s.s.invalidate();
                }
            }
            WM_MOUSELEAVE => self.settings.as_mut()?.s.mouse_leave(),
            WM_LBUTTONDOWN => self.settings.as_mut()?.s.button_down(lp),
            WM_LBUTTONUP => {
                if let Some(hit) = self.settings.as_mut()?.s.button_up(lp) {
                    self.settings_click(hit);
                }
            }
            WM_MOUSEWHEEL => {
                let s = self.settings.as_mut()?;
                if let Some(list) = result_list(&s.lookup, &self.cfg.street) {
                    let delta = ((wp.0 >> 16) & 0xFFFF) as i16;
                    let max = list.len().saturating_sub(VISIBLE_ROWS);
                    s.scroll = if delta > 0 { s.scroll.saturating_sub(1) } else { (s.scroll + 1).min(max) };
                    s.s.invalidate();
                }
            }
            WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
                self.settings.as_ref()?.s.set_cursor();
                return Some(LRESULT(1));
            }
            WM_CTLCOLOREDIT => unsafe {
                let s = self.settings.as_ref()?;
                let hdc = HDC(wp.0 as *mut _);
                SetTextColor(hdc, COLORREF(self.pal.text.colorref()));
                SetBkColor(hdc, COLORREF(self.pal.input.colorref()));
                return Some(LRESULT(s.brush.0 as isize));
            },
            WM_COMMAND => {
                let id = wp.0 & 0xFFFF;
                let code = ((wp.0 >> 16) & 0xFFFF) as u32;
                let s = self.settings.as_mut()?;
                if (EDIT_ID..EDIT_ID + 3).contains(&id) {
                    match code {
                        EN_SETFOCUS => s.focus = Some(id - EDIT_ID),
                        EN_KILLFOCUS => s.focus = None,
                        _ => return Some(LRESULT(0)),
                    }
                    s.s.invalidate();
                }
            }
            WM_EDIT_ENTER => self.settings_find(),
            WM_EDIT_TAB => {
                let s = self.settings.as_ref()?;
                let i = wp.0 % 3;
                let next = if lp.0 != 0 { (i + 2) % 3 } else { (i + 1) % 3 };
                unsafe {
                    let _ = SetFocus(Some(s.edits[next]));
                    SendMessageW(s.edits[next], EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
                }
            }
            WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => unsafe {
                let _ = DestroyWindow(hwnd);
            },
            WM_TIMER if wp.0 == TIMER_ANIM => {
                let s = self.settings.as_ref()?;
                if !matches!(s.lookup, Lookup::Busy | Lookup::Web) {
                    unsafe {
                        let _ = KillTimer(Some(hwnd), TIMER_ANIM);
                    }
                }
                s.s.invalidate();
            }
            WM_DPICHANGED => {
                let s = self.settings.as_mut()?;
                s.s.set_dpi((wp.0 & 0xFFFF) as u32);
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
                s.fonts_changed();
                s.s.invalidate();
            }
            WM_DISPLAYCHANGE => {
                let s = self.settings.as_mut()?;
                s.monitors = sys::monitors();
                s.s.invalidate();
            }
            WM_ACTIVATE => {
                // Autostart can be changed elsewhere (Task Manager); re-read on focus.
                let s = self.settings.as_mut()?;
                s.autostart = sys::autostart_enabled();
                s.s.invalidate();
                return None;
            }
            WM_NCDESTROY => unsafe {
                let _ = PostMessageW(Some(self.host), WM_REAP, WPARAM(0), LPARAM(0));
                return None;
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
            && let Some(r) = app.settings_msg(hwnd, msg, wp, lp)
        {
            return r;
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

/// Edit controls: Enter searches, Tab cycles fields, Esc closes, and a hint is drawn
/// while a field is empty.
/// Draws the grey hint inside an empty edit field.
fn draw_placeholder(hwnd: HWND, placeholder: &str, color: COLORREF) {
    // DrawTextW reads the string even when told it is empty, and an empty Vec points nowhere: an empty
    // placeholder crashed 1.3.0 inside USER32 whenever the house field was empty.
    if placeholder.is_empty() {
        return;
    }
    unsafe {
        let hdc = GetDC(Some(hwnd));
        let font = HFONT(SendMessageW(hwnd, WM_GETFONT, None, None).0 as *mut _);
        let old = SelectObject(hdc, HGDIOBJ(font.0));
        SetTextColor(hdc, color);
        SetBkMode(hdc, TRANSPARENT);
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        rc.left += 2;
        let mut text: Vec<u16> = placeholder.encode_utf16().collect();
        let _ = HideCaret(Some(hwnd));
        DrawTextW(hdc, &mut text, &mut rc, DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS);
        let _ = ShowCaret(Some(hwnd));
        SelectObject(hdc, old);
        ReleaseDC(Some(hwnd), hdc);
    }
}

unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, id: usize, _: usize) -> LRESULT {
    unsafe {
        let parent = GetParent(hwnd).unwrap_or_default();
        match msg {
            WM_KEYDOWN if wp.0 == VK_RETURN.0 as usize => {
                let _ = PostMessageW(Some(parent), WM_EDIT_ENTER, WPARAM(id), LPARAM(0));
                return LRESULT(0);
            }
            WM_KEYDOWN if wp.0 == VK_TAB.0 as usize => {
                let back = GetKeyState(VK_SHIFT.0 as i32) < 0;
                let _ = PostMessageW(Some(parent), WM_EDIT_TAB, WPARAM(id), LPARAM(back as isize));
                return LRESULT(0);
            }
            WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => {
                let _ = PostMessageW(Some(parent), WM_CLOSE, WPARAM(0), LPARAM(0));
                return LRESULT(0);
            }
            WM_CHAR if matches!(wp.0, 0x0D | 0x09 | 0x1B) => return LRESULT(0),
            WM_PAINT => {
                let r = DefSubclassProc(hwnd, msg, wp, lp);
                if GetWindowTextLengthW(hwnd) == 0
                    && let Some(app) = try_app()
                {
                    draw_placeholder(hwnd, placeholder(id, &app.cfg.region), COLORREF(app.pal.text3.colorref()));
                }
                return r;
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(hwnd, Some(edit_proc), id);
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1.3.0 crashed inside USER32 whenever the house field was empty, because its hint was empty. Every hint,
    /// and an empty one, goes through the real DrawTextW here, on an edit control that is never shown.
    #[test]
    fn hints_draw_in_empty_fields() {
        unsafe {
            let edit = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                200,
                30,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            for hint in PLACEHOLDERS.into_iter().chain(["напр. Львів", ""]) {
                draw_placeholder(edit, hint, COLORREF(0));
            }
            let _ = DestroyWindow(edit);
        }
    }
}
