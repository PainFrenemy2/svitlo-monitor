use std::path::Path;

use crate::app::SyncState;
use crate::config::Config;
use crate::flyout::{self, View};
use crate::gfx::{Align, Canvas, Font, Gfx, Rect};
use crate::kyiv::{Date, Now};
use crate::label;
use crate::outage::{Cause, Outage, Scope, minute};
use crate::providers::{self, AddrRow, Verdict};
use crate::schedule::{DayPlan, Exempt, Plan};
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
        ..Default::default()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Case {
    Plain,
    Loading,
    Offline,
    Nothing,
    NothingOutage,
    House,
    Overdue,
    Street,
    Village,
    Spared,
}

fn plan_for(case: Case, now: &Now) -> Plan {
    let d = now.date;
    let outage = |scope: Scope, cause: Cause, until: u32, places: &[&str]| {
        Some(Outage {
            cause,
            scope,
            since: Some(minute(d, 15, 10)),
            until: Some(minute(d, until, 0)),
            city: "Видричі".into(),
            places: places.iter().map(|p| p.to_string()).collect(),
            queue: Some(4),
            checked: now.unix,
        })
    };
    let none = Plan::default;
    match case {
        Case::Plain => sample_plan(),
        Case::Loading | Case::Offline | Case::Nothing => none(),
        Case::NothingOutage => Plan { outage: outage(Scope::House, Cause::Emergency, 20, &[]), ..none() },
        Case::House => Plan { outage: outage(Scope::House, Cause::Emergency, 20, &[]), ..sample_plan() },
        Case::Overdue => Plan { outage: outage(Scope::House, Cause::Planned, 16, &[]), ..sample_plan() },
        Case::Street => {
            let houses = ["1", "3", "3а", "9", "11", "13", "15", "17/2", "21", "23", "25", "27", "29"];
            Plan { outage: outage(Scope::Street, Cause::Emergency, 20, &houses), ..sample_plan() }
        }
        Case::Village => {
            let streets = ["Лесі Українки", "Лісова", "Центральна"];
            Plan { outage: outage(Scope::Place, Cause::Planned, 18, &streets), ..sample_plan() }
        }
        Case::Spared => {
            let mut plan = sample_plan();
            for date in [d, d.add_days(1)] {
                let mask = plan.table(date, 4).unwrap_or(0);
                plan.judge(Exempt { date, queue: 4, mask }, false);
            }
            plan.site_notice = Some(
                "14.12.2026 будуть застосовуватись заходи обмеження споживання лише у Камінь-Каширському та \
                 Ковельському районах Волинської області (для інших районів області без обмежень)."
                    .into(),
            );
            plan
        }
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

#[derive(Clone, Copy)]
struct Shot {
    name: &'static str,
    dark: bool,
    queues: &'static [usize],
    at: (u32, u32),
    view: View,
    hover: Option<(flyout::Hit, f32, f32)>,
    case: Case,
    compact: bool,
}

const PANEL: Shot = Shot {
    name: "panel-dark",
    dark: true,
    queues: &[4],
    at: (16, 48),
    view: View::Mine,
    hover: None,
    case: Case::Plain,
    compact: false,
};

fn panel(g: &Gfx, dir: &Path, s: &Shot) -> Result<(), String> {
    let p = if s.dark { &DARK } else { &LIGHT };
    let now = Now::at(Date::new(2026, 12, 14), s.at.0, s.at.1);
    let plan = plan_for(s.case, &now);
    let sync = SyncState {
        busy: s.case == Case::Loading,
        last_ok: (!matches!(s.case, Case::Loading | Case::Offline)).then_some(now.unix - 25),
        error: (s.case == Case::Offline).then(|| "немає інтернету".into()),
        retry_at: None,
    };
    let m = flyout::Model {
        plan: &plan,
        queues: s.queues,
        region: providers::region("volyn"),
        now,
        sync: &sync,
        view: s.view,
        day: 0,
        warn_min: 30,
        t: 0.4,
        compact: s.compact,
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

#[derive(Clone, Copy, PartialEq)]
enum Search {
    Street,
    Village,
    VillageOne,
    Blocked,
}

fn settings_shot(
    g: &Gfx,
    dir: &Path,
    name: &str,
    dark: bool,
    queues: &[usize],
    upgrade: Option<(&str, bool)>,
    search: Search,
) -> Result<(), String> {
    let p = if dark { &DARK } else { &LIGHT };
    let plan = sample_plan();
    let village = matches!(search, Search::Village | Search::VillageOne);
    let (city, street, house) = match search {
        Search::Village => ("Боголюби", "", ""),
        Search::VillageOne => ("Видричі", "", ""),
        _ => ("Луцьк", "Шевченка", "26а"),
    };
    let cfg = Config {
        queues: queues.to_vec(),
        city: city.into(),
        street: street.into(),
        house: house.into(),
        ..Config::default()
    };
    let row = |street: &str, houses: &str, q: Option<usize>| AddrRow {
        city: city.into(),
        street: street.into(),
        houses: houses.into(),
        queue: q,
    };
    let rows = if search == Search::VillageOne {
        let streets = ["9-го Березня", "Жовтневої Революції", "Лесі Українки", "Лісова", "Миру", "Молодіжна", "Нова"];
        streets
            .iter()
            .map(|s| row(s, "1, 2, 3", Some(6)))
            .chain([row("Поліська", "1-49", Some(6)), row("Травнева", "1-24", Some(6))])
            .chain([row("Центральна", "1-119", Some(6)), row("Центральна", "59/А", None)])
            .collect()
    } else if village {
        ["Миру", "Садова", "Лісова", "Шкільна", "Польова", "Нова", "Зарічна"]
            .iter()
            .map(|s| row(s, "1, 2, 3", Some(6)))
            .chain([row("Лесі Українки", "4, 6", Some(9)), row("Шевченка", "1-17", Some(9))])
            .collect()
    } else {
        vec![
            row(street, "-Чернишевського, 11, 26, 26 Б, 26а, 30, 34", Some(4)),
            row(street, "1, 3", Some(0)),
            row(street, "10, 2, 4, 5, 6", None),
            row(street, "12", Some(3)),
            row(street, "13, 13 А, 13А", Some(0)),
            row(street, "14, 18, 9", Some(6)),
        ]
    };
    let outcome =
        if queues.len() > 1 { crate::config::AddrOutcome::Added } else { crate::config::AddrOutcome::Selected };
    let lookup = match search {
        Search::Blocked => Lookup::Blocked,
        Search::Village => Lookup::Found { rows, verdict: Verdict::Ambiguous, outcome: None },
        Search::VillageOne => {
            let verdict = crate::providers::verdict(&rows, "", "");
            Lookup::Found { rows, verdict, outcome: Some(crate::config::AddrOutcome::Selected) }
        }
        Search::Street => Lookup::Found { rows, verdict: Verdict::Queue(4), outcome: Some(outcome) },
    };
    let m = settings::Model {
        cfg: &cfg,
        plan: &plan,
        now: Now::at(Date::new(2026, 12, 14), 16, 48),
        lookup: &lookup,
        scroll: 0,
        focus: Some(if village { 0 } else { 2 }),
        monitors: &[],
        autostart: true,
        t: 0.0,
        fields: Some([city, street, house]),
        upgrade,
    };
    render_to_png(g, p, &dir.join(format!("{name}.png")), settings::W, settings::H, |ui| settings::paint(ui, &m))
}

pub fn run(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let g = Gfx::new().map_err(|e| e.to_string())?;
    icons(&g, dir)?;
    let hover = Some((flyout::Hit::Timeline(1), 196.0, 430.0));
    let shots = [
        PANEL,
        Shot { name: "panel-light", dark: false, ..PANEL },
        Shot { name: "panel-soon", at: (18, 7), ..PANEL },
        Shot { name: "panel-off", at: (19, 42), hover, ..PANEL },
        Shot { name: "panel-night", at: (23, 15), ..PANEL },
        Shot { name: "panel-multi", queues: &[3, 4, 9], at: (18, 7), ..PANEL },
        Shot { name: "panel-multi-light", dark: false, queues: &[3, 4, 9], at: (18, 7), ..PANEL },
        Shot { name: "panel-multi-compact", queues: &[3, 4, 9], at: (18, 7), compact: true, ..PANEL },
        Shot { name: "panel-all", view: View::All, ..PANEL },
        Shot { name: "panel-noqueue", dark: false, queues: &[], ..PANEL },
        Shot { name: "panel-noqueue-nothing", queues: &[], case: Case::Nothing, ..PANEL },
        Shot { name: "panel-loading", case: Case::Loading, ..PANEL },
        Shot { name: "panel-offline", case: Case::Offline, ..PANEL },
        Shot { name: "panel-nothing", case: Case::Nothing, ..PANEL },
        Shot { name: "panel-nothing-light", dark: false, case: Case::Nothing, ..PANEL },
        Shot { name: "panel-nothing-outage", case: Case::NothingOutage, ..PANEL },
        Shot { name: "panel-outage", case: Case::House, ..PANEL },
        Shot { name: "panel-outage-light", dark: false, case: Case::House, ..PANEL },
        Shot { name: "panel-outage-overdue", case: Case::Overdue, ..PANEL },
        Shot { name: "panel-outage-street", case: Case::Street, ..PANEL },
        Shot { name: "panel-outage-street-light", dark: false, case: Case::Street, ..PANEL },
        Shot { name: "panel-outage-village", case: Case::Village, ..PANEL },
        Shot { name: "panel-outage-multi", queues: &[3, 4, 9], case: Case::House, ..PANEL },
        Shot { name: "panel-spared", case: Case::Spared, ..PANEL },
        Shot { name: "panel-spared-light", dark: false, case: Case::Spared, ..PANEL },
        Shot { name: "panel-spared-multi", queues: &[3, 4], case: Case::Spared, ..PANEL },
    ];
    for s in &shots {
        panel(&g, dir, s)?;
    }
    settings_shot(&g, dir, "settings-dark", true, &[4], None, Search::Street)?;
    settings_shot(&g, dir, "settings-light", false, &[4], None, Search::Street)?;
    settings_shot(&g, dir, "settings-multi", true, &[4, 9], None, Search::Street)?;
    settings_shot(&g, dir, "settings-update", true, &[4], Some(("1.3.0", true)), Search::Blocked)?;
    settings_shot(&g, dir, "settings-village", true, &[], None, Search::Village)?;
    settings_shot(&g, dir, "settings-village-one", true, &[6], None, Search::VillageOne)?;
    use crate::setup::{self, Mode, Stage};
    let failed = Stage::Failed("файл зайнятий іншою програмою".into());
    let home = r"C:\Users\Оксана\AppData\Local\Programs\Svitlo";
    let no_access = Some("Сюди можна писати лише з правами адміністратора. Оберіть іншу папку");
    let now = Some(env!("CARGO_PKG_VERSION"));
    type SetupShot<'a> = (&'a str, bool, Mode, Option<&'a str>, &'a str, Option<&'a str>, bool, &'a Stage);
    let setups: [SetupShot; 9] = [
        ("setup-install", true, Mode::Install, None, home, None, false, &Stage::Ask),
        ("setup-install-light", false, Mode::Install, None, home, None, false, &Stage::Ask),
        ("setup-install-custom", true, Mode::Install, None, r"D:\Програми\Svitlo", None, false, &Stage::Ask),
        (
            "setup-install-noaccess",
            true,
            Mode::Install,
            None,
            r"C:\Program Files\Svitlo",
            no_access,
            false,
            &Stage::Ask,
        ),
        ("setup-upgrade", true, Mode::Install, Some("1.2.0"), home, None, false, &Stage::Ask),
        ("setup-installed", true, Mode::Install, now, r"D:\Програми\Svitlo", None, false, &Stage::Ask),
        ("setup-reinstall", true, Mode::Install, now, r"D:\Програми\Svitlo", None, true, &Stage::Ask),
        ("setup-failed", true, Mode::Install, None, home, None, false, &failed),
        ("setup-uninstall", true, Mode::Uninstall, None, r"D:\Програми\Svitlo", None, false, &Stage::Ask),
    ];
    for (name, dark, mode, installed, dir_shown, problem, form, stage) in setups {
        let v = setup::View { mode, installed, dir: dir_shown, problem, form, autostart: true, desktop: false, stage };
        let p = if dark { &DARK } else { &LIGHT };
        render_to_png(&g, p, &dir.join(format!("{name}.png")), setup::W, v.height(), |ui| setup::paint(ui, &v))?;
    }
    let d = Date::new(2026, 12, 14);
    let strips: [Strip; 16] = [
        ("taskbar-noqueue", false, &[], (16, 48), Case::Plain),
        ("taskbar-calm", false, &[4], (16, 48), Case::Plain),
        ("taskbar-soon", false, &[4], (18, 7), Case::Plain),
        ("taskbar-alert", false, &[4], (18, 27), Case::Plain),
        ("taskbar-off", false, &[4], (19, 42), Case::Plain),
        ("taskbar-multi", false, &[3, 4, 9], (18, 7), Case::Plain),
        ("taskbar-many", false, &[0, 1, 2, 3, 4, 9], (18, 7), Case::Plain),
        ("taskbar-calm-light", true, &[4], (16, 48), Case::Plain),
        ("taskbar-multi-light", true, &[3, 4, 9], (18, 7), Case::Plain),
        ("taskbar-outage", false, &[4], (16, 48), Case::House),
        ("taskbar-outage-light", true, &[4], (16, 48), Case::House),
        ("taskbar-outage-overdue", false, &[4], (16, 48), Case::Overdue),
        ("taskbar-outage-street", false, &[4], (16, 48), Case::Street),
        ("taskbar-outage-village", false, &[4], (16, 48), Case::Village),
        ("taskbar-outage-multi", false, &[3, 4, 9], (18, 7), Case::Street),
        ("taskbar-outage-only", false, &[4], (16, 48), Case::NothingOutage),
    ];
    for (name, light, queues, (hh, mm), case) in strips {
        let now = Now::at(d, hh, mm);
        let content = label::content(&plan_for(case, &now), queues, &now, 30);
        let blink = name == "taskbar-alert";
        taskbar_strip(&g, &dir.join(format!("{name}.png")), light, &content, &fmt_clock(hh, mm), blink)?;
    }
    for case in [Case::Nothing, Case::Spared] {
        let now = Now::at(d, 16, 48);
        if !label::content(&plan_for(case, &now), &[4], &now, 30).lines.is_empty() {
            return Err("the taskbar must stay empty without outages".into());
        }
    }
    Ok(())
}

type Strip = (&'static str, bool, &'static [usize], (u32, u32), Case);

fn fmt_clock(hh: u32, mm: u32) -> String {
    format!("{hh:02}:{mm:02}")
}

fn taskbar_strip(
    g: &Gfx,
    path: &Path,
    light: bool,
    content: &label::Content,
    clock: &str,
    blink: bool,
) -> Result<(), String> {
    let (w, h) = (600.0f32, 48.0f32);
    let (pw, ph) = ((w * SCALE) as u32, (h * SCALE) as u32);
    let off = g.offscreen(pw, ph, 96.0 * SCALE).map_err(|e| e.to_string())?;
    let c = Canvas::new(&off.rt, g).map_err(|e| e.to_string())?;
    unsafe { off.rt.BeginDraw() };
    let (bg, edge, fg) = if light {
        (Color::hex(0xEEF0F3), Color::hex(0xD9DCE1), Color::hex(0x1B1B1B))
    } else {
        (Color::hex(0x1C1F26), Color::hex(0x2E323B), Color::hex(0xFFFFFF))
    };
    c.fill(Rect::new(0.0, 0.0, w, h), bg);
    c.fill(Rect::new(0.0, 0.0, w, 1.0), edge);
    let mut x = w - 8.0;
    let (cw, _) = g.measure("14.12.2026", Font::text(12.0));
    x -= cw + 12.0;
    c.text(clock, Rect::new(x, 7.5, cw + 4.0, 16.0), Font::text(12.0), fg, Align::End, Align::Center);
    c.text("14.12.2026", Rect::new(x, 24.5, cw + 4.0, 16.0), Font::text(12.0), fg, Align::End, Align::Center);
    for gl in ['\u{E767}', '\u{E701}'] {
        x -= 28.0;
        c.icon(gl, Rect::new(x, 0.0, 28.0, h), 15.0, fg);
    }
    x -= 40.0;
    c.text("УКР", Rect::new(x, 0.0, 36.0, h), Font::text(12.0), fg, Align::Center, Align::Center);
    x -= 30.0;
    c.icon('\u{E70E}', Rect::new(x, 0.0, 26.0, h), 11.0, fg);
    let lw = label::draw(None, g, content, 0.0, 0.0, h, light, false, blink);
    label::draw(Some(&c), g, content, x - 2.0 - lw, 0.0, h, light, false, blink);
    unsafe { off.rt.EndDraw(None, None) }.map_err(|e| e.to_string())?;
    save_png(path, pw, ph, &off.pixels().map_err(|e| e.to_string())?)
}
