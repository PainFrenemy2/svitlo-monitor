//! `--snapshot <dir>`: renders the UI with sample data to PNG files (README pictures and
//! visual checks without clicking through the app).

use std::path::Path;

use crate::app::SyncState;
use crate::config::Config;
use crate::flyout::{self, View};
use crate::gfx::{Canvas, Gfx};
use crate::kyiv::{Date, Now};
use crate::providers::{self, AddrRow, Verdict};
use crate::schedule::{DayPlan, Plan};
use crate::settings::{self, Lookup};
use crate::theme::{Color, DARK, LIGHT, Palette};
use crate::tray::{IconState, draw_icon};
use crate::ui::Ui;

const SCALE: f32 = 2.0;

pub fn save_png(path: &Path, w: u32, h: u32, bgra_premul: &[u8]) -> Result<(), String> {
    let mut rgba = Vec::with_capacity(bgra_premul.len());
    for p in bgra_premul.as_chunks::<4>().0 {
        let un = |c: u8| crate::gfx::unpremultiply(c, p[3]);
        rgba.extend_from_slice(&[un(p[2]), un(p[1]), un(p[0]), p[3]]);
    }
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(&rgba).map_err(|e| e.to_string())
}

/// Icon sheet: every state at the common tray sizes, on dark and light taskbars.
fn icons(g: &Gfx, dir: &Path) -> Result<(), String> {
    let states = [
        IconState::On,
        IconState::Soon { min: 25, alert: false },
        IconState::Soon { min: 4, alert: true },
        IconState::Off,
        IconState::Idle,
    ];
    let sizes = [16u32, 20, 24, 32, 48];
    let cell = 56u32;
    let (w, h) = (cell * states.len() as u32, cell * sizes.len() as u32 * 2);
    let off = g.offscreen(w, h, 96.0).map_err(|e| e.to_string())?;
    let c = Canvas::new(&off.rt, g).map_err(|e| e.to_string())?;
    unsafe { off.rt.BeginDraw() };
    for (band, light) in [(0u32, false), (1, true)] {
        let bg = if light { Color::hex(0xEEEEEE) } else { Color::hex(0x1C1C1C) };
        let y0 = band * cell * sizes.len() as u32;
        c.reset_transform();
        c.fill(crate::gfx::Rect::new(0.0, y0 as f32, w as f32, (cell * sizes.len() as u32) as f32), bg);
        for (si, &size) in sizes.iter().enumerate() {
            for (i, &st) in states.iter().enumerate() {
                let x = (i as u32 * cell + (cell - size) / 2) as f32;
                let y = (y0 + si as u32 * cell + (cell - size) / 2) as f32;
                let m = windows_numerics::Matrix3x2::translation(x, y);
                unsafe { off.rt.SetTransform(&m) };
                draw_icon(&c, st, size as f32, light);
            }
        }
    }
    c.reset_transform();
    unsafe { off.rt.EndDraw(None, None) }.map_err(|e| e.to_string())?;
    save_png(&dir.join("icons.png"), w, h, &off.pixels().map_err(|e| e.to_string())?)
}

fn bits(ranges: &[(usize, usize)]) -> u64 {
    ranges.iter().flat_map(|&(a, b)| a..=b).fold(0, |m, s| m | 1 << s)
}

/// The real schedules of 14 and 15 December 2026 (the test fixtures).
fn sample_plan() -> Plan {
    let today = [
        bits(&[(16, 22), (37, 40)]),
        bits(&[(16, 22), (37, 43)]),
        bits(&[(16, 22), (34, 38)]),
        bits(&[(23, 29)]),
        bits(&[(23, 29), (37, 43)]),
        bits(&[(23, 29)]),
        bits(&[(23, 29), (37, 43)]),
        bits(&[(30, 36)]),
        bits(&[(18, 22), (37, 43)]),
        bits(&[(30, 36)]),
        bits(&[(30, 36), (44, 45)]),
        bits(&[(30, 36), (44, 45)]),
    ];
    let tomorrow = [
        bits(&[(20, 23), (31, 37)]),
        bits(&[(31, 37), (45, 47)]),
        bits(&[(17, 23), (31, 37)]),
        bits(&[(17, 23), (31, 37)]),
        bits(&[(17, 23), (31, 37)]),
        bits(&[(12, 16), (45, 47)]),
        bits(&[(12, 16), (45, 47)]),
        bits(&[(12, 16), (28, 30), (38, 39)]),
        bits(&[(24, 30), (38, 39)]),
        bits(&[(24, 30), (38, 44)]),
        bits(&[(24, 30), (38, 44)]),
        bits(&[(24, 30), (38, 44)]),
    ];
    let d = Date::new(2026, 12, 14);
    Plan {
        days: vec![DayPlan { date: d, off: today.to_vec() }, DayPlan { date: d.add_days(1), off: tomorrow.to_vec() }],
        published: Some((d, 22 * 60 + 36)),
        notice: None,
    }
}

fn render_to_png<H: Copy + PartialEq>(
    g: &Gfx,
    p: &Palette,
    path: &Path,
    w: f32,
    h: f32,
    draw: impl FnOnce(&mut Ui<H>),
) -> Result<(), String> {
    let (pw, ph) = ((w * SCALE).round() as u32, (h * SCALE).round() as u32);
    let off = g.offscreen(pw, ph, 96.0 * SCALE).map_err(|e| e.to_string())?;
    let c = Canvas::new(&off.rt, g).map_err(|e| e.to_string())?;
    unsafe { off.rt.BeginDraw() };
    let mut ui = Ui::new(Some(&c), g, p);
    draw(&mut ui);
    unsafe { off.rt.EndDraw(None, None) }.map_err(|e| e.to_string())?;
    save_png(path, pw, ph, &off.pixels().map_err(|e| e.to_string())?)
}

struct Shot {
    name: &'static str,
    dark: bool,
    queue: Option<usize>,
    at: (u32, u32),
    view: View,
    hover: Option<(flyout::Hit, f32, f32)>,
    empty: bool,
}

fn panel(g: &Gfx, dir: &Path, s: &Shot) -> Result<(), String> {
    let p = if s.dark { &DARK } else { &LIGHT };
    let plan = if s.empty { Plan::default() } else { sample_plan() };
    let now = Now::at(Date::new(2026, 12, 14), s.at.0, s.at.1);
    let sync = SyncState { busy: s.empty, last_ok: (!s.empty).then_some(now.unix - 25), error: None, retry_at: None };
    let m = flyout::Model {
        plan: &plan,
        queue: s.queue,
        region: providers::region("volyn"),
        now,
        sync: &sync,
        view: s.view,
        day: 0,
        warn_min: 30,
        t: 0.4,
    };
    let mut probe = Ui::new(None, g, p);
    let h = flyout::paint(&mut probe, &m).ceil();
    render_to_png(g, p, &dir.join(format!("{}.png", s.name)), flyout::W, h, |ui| {
        if let Some((hit, x, y)) = s.hover {
            ui.hover = Some(hit);
            ui.mouse = Some((x, y));
        }
        flyout::paint(ui, &m);
    })
}

fn settings_shot(g: &Gfx, dir: &Path, name: &str, dark: bool) -> Result<(), String> {
    let p = if dark { &DARK } else { &LIGHT };
    let plan = sample_plan();
    let cfg = Config {
        queue: Some(4),
        city: "Луцьк".into(),
        street: "Шевченка".into(),
        house: "26а".into(),
        ..Config::default()
    };
    let row = |houses: &str, q: Option<usize>| AddrRow {
        city: "Луцьк".into(),
        street: "Шевченка".into(),
        houses: houses.into(),
        queue: q,
    };
    let rows = vec![
        row("-Чернишевського, 11, 26, 26 Б, 26а, 30, 34", Some(4)),
        row("1, 3", Some(0)),
        row("10, 2, 4, 5, 6", None),
        row("12", Some(3)),
        row("13, 13 А, 13А", Some(0)),
        row("14, 18, 9", Some(6)),
    ];
    let lookup = Lookup::Found { rows, verdict: Verdict::Queue(4) };
    let m = settings::Model {
        cfg: &cfg,
        plan: &plan,
        now: Now::at(Date::new(2026, 12, 14), 16, 48),
        lookup: &lookup,
        scroll: 0,
        focus: Some(2),
        monitors: &[],
        autostart: true,
        t: 0.0,
        fields: Some(["Луцьк", "Шевченка", "26а"]),
    };
    render_to_png(g, p, &dir.join(format!("{name}.png")), settings::W, settings::H, |ui| settings::paint(ui, &m))
}

pub fn run(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let g = Gfx::new().map_err(|e| e.to_string())?;
    icons(&g, dir)?;
    let shots = [
        Shot {
            name: "panel-dark",
            dark: true,
            queue: Some(4),
            at: (16, 48),
            view: View::Mine,
            hover: None,
            empty: false,
        },
        Shot {
            name: "panel-light",
            dark: false,
            queue: Some(4),
            at: (16, 48),
            view: View::Mine,
            hover: None,
            empty: false,
        },
        Shot {
            name: "panel-soon",
            dark: true,
            queue: Some(4),
            at: (18, 7),
            view: View::Mine,
            hover: None,
            empty: false,
        },
        Shot {
            name: "panel-off",
            dark: true,
            queue: Some(4),
            at: (19, 42),
            view: View::Mine,
            hover: Some((flyout::Hit::Timeline(1), 196.0, 430.0)),
            empty: false,
        },
        Shot {
            name: "panel-night",
            dark: true,
            queue: Some(4),
            at: (23, 15),
            view: View::Mine,
            hover: None,
            empty: false,
        },
        Shot {
            name: "panel-all",
            dark: true,
            queue: Some(4),
            at: (16, 48),
            view: View::All,
            hover: None,
            empty: false,
        },
        Shot {
            name: "panel-noqueue",
            dark: false,
            queue: None,
            at: (16, 48),
            view: View::Mine,
            hover: None,
            empty: false,
        },
        Shot {
            name: "panel-loading",
            dark: true,
            queue: Some(4),
            at: (16, 48),
            view: View::Mine,
            hover: None,
            empty: true,
        },
    ];
    for s in &shots {
        panel(&g, dir, s)?;
    }
    settings_shot(&g, dir, "settings-dark", true)?;
    settings_shot(&g, dir, "settings-light", false)?;
    Ok(())
}
