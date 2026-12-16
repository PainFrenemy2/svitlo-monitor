//! ПрАТ «Львівобленерго» (Lviv region).
//!
//! poweron.loe.lviv.ua shows the schedule ("ГПВ") as a picture, and next to it the same
//! schedule as text, published together with the picture in one record of the site's API
//! (`/api/menu_items/<id>`: "Today" and "Tomorrow"):
//!
//! ```text
//! Графік погодинних відключень на 16.12.2026
//! Інформація станом на 19:35 16.12.2026
//! Група 1.2. Електроенергії немає з 09:30 до 13:00, з 16:30 до 18:30.
//! ```
//!
//! The text is read rather than the picture: it is exact and comes with its own date.
//! The queue of an address comes from the operator's address API (settlement, street,
//! building → `chergGpv`).

use std::time::{Duration, Instant};

use super::{AddrRow, Fetched, LookupError, Provider, VILLAGE_ROWS, merge_rows, place_name, sort_rows};
use crate::json::Json;
use crate::kyiv::{Date, Now};
use crate::net::{Http, form_encode};
use crate::schedule::{DayPlan, QUEUES, SLOT_MIN, SLOTS, queue_index};

const API: &str = "https://api.loe.lviv.ua/api";
const POWER: &str = "https://power-api.loe.lviv.ua/api";
pub const SITE: &str = "https://poweron.loe.lviv.ua/";

/// The records the site shows as today's and tomorrow's schedule. Should the operator
/// recreate them, the menu that lists them is read again (it is large: at most every 6 h).
const TODAY: u32 = 238;
const TOMORROW: u32 = 256;
const REDISCOVER: Duration = Duration::from_secs(6 * 3600);

pub struct Lviv {
    items: [u32; 2],
    rediscovered: Option<Instant>,
}

impl Default for Lviv {
    fn default() -> Self {
        Lviv { items: [TODAY, TOMORROW], rediscovered: None }
    }
}

fn get_json(http: &Http, url: &str) -> Result<Json, LookupError> {
    let r = http.get(url, "Accept: application/ld+json, application/json\r\n").map_err(LookupError::Other)?;
    let text = String::from_utf8_lossy(&r.body);
    if r.headers.to_ascii_lowercase().contains("cf-mitigated") || text.contains("Just a moment") {
        return Err(LookupError::Blocked);
    }
    match r.status {
        200 => Json::parse(text.trim()).map_err(|e| LookupError::Other(format!("некоректна відповідь сервера: {e}"))),
        403 | 429 | 503 => Err(LookupError::Blocked),
        s => Err(LookupError::Other(format!("сервер обленерго відповів {s}"))),
    }
}

fn members(j: &Json) -> &[Json] {
    j.get("hydra:member").and_then(Json::as_array).unwrap_or(&[])
}

fn num(j: &Json, key: &str) -> Option<u32> {
    match j.get(key)? {
        Json::Num(n) if *n >= 0.0 => Some(*n as u32),
        _ => None,
    }
}

fn text(j: &Json, key: &str) -> String {
    j.get(key).and_then(Json::as_str).unwrap_or("").trim().to_string()
}

impl Lviv {
    /// Reads the schedule menu for the ids of its "Today" and "Tomorrow" records.
    fn rediscover(&mut self, http: &Http) -> Result<(), String> {
        if self.rediscovered.is_some_and(|t| t.elapsed() < REDISCOVER) {
            return Err("графік на сайті обленерго переміщено".into());
        }
        self.rediscovered = Some(Instant::now());
        let j = get_json(http, &format!("{API}/menus?page=1&type=photo-grafic")).map_err(err_text)?;
        let menu = members(&j).first().ok_or("на сайті обленерго немає графіка")?;
        for item in menu.get("menuItems").and_then(Json::as_array).unwrap_or(&[]) {
            let slot = match text(item, "name").as_str() {
                "Today" => 0,
                "Tomorrow" => 1,
                _ => continue,
            };
            if let Some(id) = num(item, "id") {
                self.items[slot] = id;
            }
        }
        Ok(())
    }

    /// One record: its text, or `None` when the record is not what it used to be.
    fn record(&self, http: &Http, slot: usize) -> Result<Option<String>, String> {
        let want = ["Today", "Tomorrow"][slot];
        match get_json(http, &format!("{API}/menu_items/{}", self.items[slot])) {
            Ok(j) if text(&j, "name") == want => Ok(Some(text(&j, "rawHtml"))),
            Ok(_) | Err(LookupError::Other(_)) => Ok(None),
            Err(e) => Err(err_text(e)),
        }
    }
}

fn err_text(e: LookupError) -> String {
    match e {
        LookupError::Blocked => "сайт обленерго тимчасово не пускає запити".into(),
        LookupError::Other(s) => s,
    }
}

impl Provider for Lviv {
    fn poll(&mut self, http: &Http, _force: bool, _now: &Now) -> Result<Fetched, String> {
        let mut texts = Vec::new();
        for slot in 0..2 {
            let t = match self.record(http, slot)? {
                Some(t) => t,
                None => {
                    self.rediscover(http)?;
                    self.record(http, slot)?.ok_or("графік на сайті обленерго переміщено")?
                }
            };
            texts.push(t);
        }
        let mut days: Vec<(DayPlan, (Date, u32))> = Vec::new();
        let mut published = None;
        for t in &texts {
            let Some((day, made)) = parse_day(t)? else { continue };
            published = published.max(Some(made));
            match days.iter().position(|(d, _)| d.date == day.date) {
                Some(i) if days[i].1 < made => days[i] = (day, made),
                Some(_) => {}
                None => days.push((day, made)),
            }
        }
        days.sort_by_key(|(d, _)| d.date);
        Ok(Fetched { days: days.into_iter().map(|(d, _)| d).collect(), published, notice: None })
    }

    /// Settlement → its streets matching `street` → the buildings on them with their
    /// queue. A settlement alone is read whole only while it is small.
    fn lookup(&self, http: &Http, city: &str, street: &str) -> Result<Vec<AddrRow>, LookupError> {
        let city = place_name(city);
        let street = street.trim();
        let found = get_json(http, &format!("{POWER}/pw_cities?pagination=false&name={}", form_encode(&city)))?;
        let places = pick(members(&found), &city, 4);
        let several = places.len() > 1;
        let mut rows = Vec::new();
        for (k, place) in places.iter().enumerate() {
            let Some(id) = num(place, "id") else { continue };
            let mut name = text(place, "name");
            if several && let Some(otg) = place.get("otg").map(|o| text(o, "name")).filter(|o| !o.is_empty()) {
                name = format!("{name} ({otg} громада)");
            }
            if k > 0 {
                std::thread::sleep(Duration::from_millis(300));
            }
            if street.is_empty() {
                merge_rows(&mut rows, whole_place(http, id, &name)?);
                continue;
            }
            let url = format!("{POWER}/pw_streets?pagination=false&city.id={id}&name={}", form_encode(street));
            let streets = get_json(http, &url)?;
            for s in pick(members(&streets), street, 8) {
                let Some(sid) = num(s, "id") else { continue };
                std::thread::sleep(Duration::from_millis(300));
                let url = format!("{POWER}/pw_accounts?pagination=false&city.id={id}&street.id={sid}");
                let accounts = get_json(http, &url)?;
                merge_rows(&mut rows, to_rows(members(&accounts), &name, &text(s, "name")));
            }
        }
        sort_rows(&mut rows);
        Ok(rows)
    }
}

/// Exact names first (any case); otherwise everything that contains the typed text, as
/// the site matches, up to `max`.
fn pick<'a>(found: &'a [Json], typed: &str, max: usize) -> Vec<&'a Json> {
    let typed = typed.to_lowercase();
    let exact: Vec<&Json> = found.iter().filter(|p| text(p, "name").to_lowercase() == typed).collect();
    if exact.is_empty() { found.iter().take(max).collect() } else { exact.into_iter().take(max).collect() }
}

/// Every building of a small settlement, page by page; a large one asks for a street.
fn whole_place(http: &Http, id: u32, name: &str) -> Result<Vec<AddrRow>, LookupError> {
    let mut rows = Vec::new();
    for page in 1..=(VILLAGE_ROWS / 30 + 1) {
        if page > 1 {
            std::thread::sleep(Duration::from_millis(300));
        }
        let j = get_json(http, &format!("{POWER}/pw_accounts?city.id={id}&page={page}"))?;
        if page == 1 && num(&j, "hydra:totalItems").is_some_and(|n| n as usize > VILLAGE_ROWS) {
            return Err(LookupError::Other(format!("{name} — великий населений пункт, вкажіть вулицю")));
        }
        let got = members(&j);
        if got.is_empty() {
            break;
        }
        merge_rows(&mut rows, to_rows(got, name, ""));
        if got.len() < 30 {
            break;
        }
    }
    Ok(rows)
}

fn to_rows(accounts: &[Json], city: &str, street: &str) -> Vec<AddrRow> {
    accounts
        .iter()
        .map(|a| AddrRow {
            city: city.to_string(),
            street: street.to_string(),
            houses: text(a, "buildingName"),
            queue: queue_index(&text(a, "chergGpv")),
        })
        .collect()
}

// ---------------------------------------------------------------- the schedule text

/// A day of the schedule and when it was published (date, minute of the day).
pub type Dated = (DayPlan, (Date, u32));

/// `dd.mm.yyyy` at the start of `s`.
fn date_at(s: &str) -> Option<Date> {
    let b = s.as_bytes();
    if b.len() < 10 || b[2] != b'.' || b[5] != b'.' {
        return None;
    }
    let d: u32 = s.get(0..2)?.parse().ok()?;
    let m: u32 = s.get(3..5)?.parse().ok()?;
    let y: i32 = s.get(6..10)?.parse().ok()?;
    ((1..=12).contains(&m) && (1..=31).contains(&d) && y > 2000).then(|| Date::new(y, m, d))
}

/// Minutes of `hh:mm` at the start of `s` (24:00 is the end of the day).
fn time_at(s: &str) -> Option<u32> {
    let b = s.as_bytes();
    if b.len() < 5 || b[2] != b':' {
        return None;
    }
    let h: u32 = s.get(0..2)?.parse().ok()?;
    let m: u32 = s.get(3..5)?.parse().ok()?;
    (h < 24 && m < 60 || h == 24 && m == 0).then_some(h * 60 + m)
}

fn first_date(s: &str) -> Option<Date> {
    s.char_indices().find_map(|(i, _)| date_at(&s[i..]))
}

fn first_time(s: &str) -> Option<u32> {
    s.char_indices().find_map(|(i, _)| time_at(&s[i..]))
}

/// Half-hour slots covering every "з hh:mm до hh:mm" of a line; a period that does not
/// start or end on a half hour takes the whole half hour.
fn line_mask(line: &str) -> u64 {
    let mut mask = 0u64;
    let mut rest = line;
    while let Some(i) = rest.find("з ") {
        rest = &rest[i + "з ".len()..];
        let Some(from) = time_at(rest) else { continue };
        let Some(j) = rest.find("до ") else { break };
        let Some(to) = time_at(&rest[j + "до ".len()..]) else { continue };
        let (a, b) = ((from / SLOT_MIN) as usize, to.div_ceil(SLOT_MIN) as usize);
        for slot in a..b.min(SLOTS) {
            mask |= 1 << slot;
        }
    }
    mask
}

/// The day, its masks and when it was published, from the text of one record. `None`
/// for an empty record.
pub fn parse_day(html: &str) -> Result<Option<Dated>, String> {
    let lines: Vec<String> = html
        .split(['<', '>'])
        .enumerate()
        .filter(|(i, _)| i % 2 == 0)
        .map(|(_, s)| s.replace("&nbsp;", " ").trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if lines.is_empty() {
        return Ok(None);
    }
    let date = lines
        .iter()
        .find(|l| l.contains("Графік"))
        .and_then(|l| first_date(l))
        .ok_or("у графіку обленерго немає дати")?;
    let made = lines
        .iter()
        .find(|l| l.contains("станом на"))
        .and_then(|l| Some((first_date(l)?, first_time(l)?)))
        .unwrap_or((date, 0));
    let mut off = vec![0u64; QUEUES.len()];
    let mut seen = 0;
    for l in &lines {
        let Some(rest) = l.strip_prefix("Група ") else { continue };
        let name: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        let Some(q) = queue_index(name.trim_end_matches('.')) else { continue };
        off[q] = line_mask(rest);
        seen += 1;
    }
    let calm = lines.iter().any(|l| {
        let l = l.to_lowercase();
        ["не прогнозу", "не застосов", "не плану", "відключень немає", "без відключень"].iter().any(|w| l.contains(w))
    });
    if seen == 0 && !calm {
        return Err("незрозумілий текст графіка обленерго".into());
    }
    Ok(Some((DayPlan { date, off }, made)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TODAY_HTML: &str = "<div><p><b>Графік погодинних відключень на 16.12.2026</b></p>\n\
        <p><b>Інформація станом на 19:35 16.12.2026</b></p>\n\
        <p>Група 1.1. Електроенергії немає з 12:30 до 16:30.</p>\n\
        <p>Група 1.2. Електроенергії немає з 09:30 до 13:00, з 16:30 до 18:30.</p>\n\
        <p>Група 2.1. Електроенергія є.</p>\n\
        <p>Група 5.2. Електроенергії немає з 13:00 до 16:30, з 20:30 до 24:00.</p>\n\
        <p>Група 6.2. Електроенергії немає з 06:15 до 09:30.</p>\n</div>";

    fn slots(m: u64) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut s = 0;
        while s < SLOTS {
            if m & (1 << s) != 0 {
                let a = s;
                while s < SLOTS && m & (1 << s) != 0 {
                    s += 1;
                }
                out.push((a, s));
            } else {
                s += 1;
            }
        }
        out
    }

    #[test]
    fn reads_the_text_schedule() {
        let (day, made) = parse_day(TODAY_HTML).unwrap().unwrap();
        assert_eq!(day.date, Date::new(2026, 12, 16));
        assert_eq!(made, (Date::new(2026, 12, 16), 19 * 60 + 35));
        let q = |n| day.off[queue_index(n).unwrap()];
        assert_eq!(slots(q("1.1")), [(25, 33)]);
        assert_eq!(slots(q("1.2")), [(19, 26), (33, 37)]);
        assert_eq!(q("2.1"), 0);
        assert_eq!(slots(q("5.2")), [(26, 33), (41, 48)]);
        // 06:15 takes the whole half hour from 06:00
        assert_eq!(slots(q("6.2")), [(12, 19)]);
        assert_eq!(q("3.1"), 0);
    }

    #[test]
    fn empty_and_odd_records() {
        assert!(parse_day("").unwrap().is_none());
        assert!(parse_day("<div></div>").unwrap().is_none());
        assert!(parse_day("<p>Щось зовсім інше</p>").is_err());
        let calm =
            parse_day("<p><b>Графік погодинних відключень на 17.12.2026</b></p><p>Відключення не прогнозуються</p>")
                .unwrap()
                .unwrap();
        assert_eq!(calm.0.date, Date::new(2026, 12, 17));
        assert!(calm.0.off.iter().all(|&m| m == 0));
    }

    #[test]
    fn rows_from_accounts() {
        let j = Json::parse(
            r#"{"hydra:member":[{"buildingName":"91","chergGpv":"6.1"},{"buildingName":"34","chergGpv":""}],"hydra:totalItems":2}"#,
        )
        .unwrap();
        let rows = to_rows(members(&j), "Винники", "Галицька");
        assert_eq!(rows[0].queue, queue_index("6.1"));
        assert_eq!((rows[1].houses.as_str(), rows[1].queue), ("34", None));
    }

    /// The real site (2 small requests).
    #[test]
    #[ignore]
    fn live_schedule() {
        let http = Http::new().unwrap();
        let f = Lviv::default().poll(&http, true, &crate::kyiv::now()).unwrap();
        assert!(!f.days.is_empty());
        println!("{:?} {:?}", f.days.iter().map(|d| d.date).collect::<Vec<_>>(), f.published);
    }

    /// The real address API (a few small requests).
    #[test]
    #[ignore]
    fn live_lookup() {
        let http = Http::new().unwrap();
        let rows = Lviv::default().lookup(&http, "Винники", "Галицька").unwrap();
        assert!(!rows.is_empty());
        assert!(rows.iter().any(|r| r.queue.is_some()));
        println!("{} rows, first {:?}", rows.len(), rows[0]);
    }
}
