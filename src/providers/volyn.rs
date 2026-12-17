//! ПрАТ «Волиньобленерго» (Volyn region).
//!
//! The schedule ("ГПВ") is published as a table image through the API behind
//! energy.volyn.ua: `/api/options` names the current images for today and tomorrow. The
//! table image is updated the moment the operator changes the schedule, unlike the text
//! search on the website which refreshes hourly, so the image is the source of truth.

use super::{
    AddrRow, Fetched, LookupError, Provider, STREET_PARTS, VILLAGE_ROWS, html_text, merge_rows, place_name, sort_rows,
};
use crate::grid;
use crate::json::Json;
use crate::kyiv::{Date, Now};
use crate::net::{Http, form_encode};
use crate::schedule::{DayPlan, QUEUES, SLOTS, queue_index};

const API: &str = "https://api-voe-poweron.inneti.net";
pub const SITE: &str = "https://energy.volyn.ua/spozhyvacham/perervy-u-elektropostachanni/hrafik-vidkliuchen/";
pub const LOOKUP: &str = "https://energy.volyn.ua/spozhyvacham/perervy-u-elektropostachanni/cherga/";

/// Requests inside one window share a single Cloudflare cache entry, so any number of
/// running apps cost the operator's server about one request per window.
const CACHE_WINDOW: i64 = 20;

#[derive(Default)]
pub struct Volyn {
    /// Recognised images by path; images are immutable, the path changes on update.
    images: Vec<(String, Image)>,
    /// The day each image without a readable title was first attributed to. If the operator
    /// later moves yesterday's "tomorrow" image into the "today" slot, it keeps its day.
    days_of: Vec<(String, Date)>,
}

#[derive(Clone)]
struct Image {
    masks: Vec<u64>,
    /// The day its title names ("ГПВ на 17.12.2026").
    date: Option<Date>,
}

/// Generation time encoded in the image name: PHP `uniqid()` = 8 hex digits of Unix
/// seconds + 5 of microseconds, e.g. `/media/2026/12/6b2053451ea1f_GPV.png`.
fn image_time(path: &str, now: &Now) -> Option<i64> {
    let name = path.rsplit('/').next()?;
    let id = name.split('_').next()?;
    if id.len() != 13 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let t = i64::from_str_radix(&id[..8], 16).ok()?;
    (t > now.unix - 40 * 86_400 && t < now.unix + 86_400).then_some(t)
}

struct Opt {
    key: String,
    value: String,
    stamp: Option<(Date, u32)>,
}

impl Volyn {
    fn image(&mut self, http: &Http, path: &str) -> Result<Image, String> {
        if let Some((_, m)) = self.images.iter().find(|(p, _)| p == path) {
            return Ok(m.clone());
        }
        if !path.starts_with('/') || path.contains("..") || path.contains("//") {
            return Err("некоректне посилання на графік".into());
        }
        let r = http.get(&format!("{API}{path}"), "Accept: image/png,image/*;q=0.8\r\n")?;
        if r.status != 200 {
            return Err(format!("сервер графіків відповів {}", r.status));
        }
        let table = grid::recognize(&r.body).map_err(|e| format!("не вдалося прочитати таблицю: {e}"))?;
        let image = Image { masks: table_to_masks(&table)?, date: table.date };
        if self.images.len() >= 6 {
            self.images.remove(0);
        }
        self.images.push((path.to_string(), image.clone()));
        Ok(image)
    }

    /// The day an image is for. Its title decides: in the evening the operator may put
    /// tomorrow's table into the "today" slot. Without a credible title the slot does,
    /// counted from the day the image was made.
    fn day_of(&mut self, path: &str, today: bool, made: Date, title: Option<Date>) -> Date {
        if let Some(d) = title.filter(|d| (-1..=7).contains(&(d.days() - made.days()))) {
            return d;
        }
        if let Some(&(_, d)) = self.days_of.iter().find(|(p, _)| p == path) {
            return d;
        }
        let d = if today { made } else { made.add_days(1) };
        if self.days_of.len() >= 8 {
            self.days_of.remove(0);
        }
        self.days_of.push((path.to_string(), d));
        d
    }
}

impl Provider for Volyn {
    fn poll(&mut self, http: &Http, force: bool, now: &Now) -> Result<Fetched, String> {
        let bucket = if force { now.unix } else { now.unix - now.unix.rem_euclid(CACHE_WINDOW) };
        let url = format!(
            "{API}/api/options?option_key%5B%5D=pw_gpv_image_today&option_key%5B%5D=pw_gpv_image_tomorrow\
             &option_key%5B%5D=pw_gpv_nek_comand&t={bucket}"
        );
        let r = http.get(&url, "Accept: application/json\r\n")?;
        if r.status != 200 {
            return Err(format!("сервер графіків відповів {}", r.status));
        }
        let opts = parse_options(&String::from_utf8_lossy(&r.body))?;

        let mut days: Vec<(DayPlan, (Date, u32))> = Vec::new();
        let mut notice = None;
        let mut published: Option<(Date, u32)> = None;
        for o in &opts {
            match o.key.as_str() {
                key @ ("pw_gpv_image_today" | "pw_gpv_image_tomorrow") => {
                    if o.value.len() < 2 {
                        continue; // nothing published for that day
                    }
                    // When the image was generated ("інформація станом на …"): from its
                    // name, else the option date (Kyiv time), else now.
                    let made = image_time(&o.value, now)
                        .and_then(crate::kyiv::from_unix)
                        .map(|t| (t.date, t.minute()))
                        .or(o.stamp)
                        .unwrap_or((now.date, now.minute()));
                    let image = self.image(http, &o.value)?;
                    let date = self.day_of(&o.value, key.ends_with("today"), made.0, image.date);
                    let masks = image.masks;
                    published = published.max(Some(made));
                    match days.iter().position(|(d, _)| d.date == date) {
                        Some(i) if days[i].1 < made => days[i] = (DayPlan { date, off: masks }, made),
                        Some(_) => {}
                        None => days.push((DayPlan { date, off: masks }, made)),
                    }
                }
                "pw_gpv_nek_comand" => {
                    let text = html_text(&o.value);
                    if text.chars().count() > 3 {
                        notice = Some(text);
                    }
                }
                _ => {}
            }
        }
        days.sort_by_key(|(d, _)| d.date);
        Ok(Fetched { days: days.into_iter().map(|(d, _)| d).collect(), published, notice })
    }

    /// One search with the street, or, for a place alone, one per [`STREET_PARTS`] vowel.
    fn lookup(&self, http: &Http, city: &str, street: &str) -> Result<Vec<AddrRow>, LookupError> {
        let city = place_name(city);
        if !street.trim().is_empty() {
            return search(http, &city, street.trim());
        }
        let mut rows = Vec::new();
        for (i, part) in STREET_PARTS.iter().enumerate() {
            if i > 0 {
                // Gently: these searches go one after another to a small site.
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
            merge_rows(&mut rows, search(http, &city, part)?);
            if rows.len() > VILLAGE_ROWS {
                break;
            }
        }
        sort_rows(&mut rows);
        Ok(rows)
    }
}

/// The site's form, sent as a browser sends it. The site ignores a search without a street.
fn search(http: &Http, city: &str, street: &str) -> Result<Vec<AddrRow>, LookupError> {
    let body = format!("formCity={}&formStreet={}", form_encode(city), form_encode(street));
    let headers = format!(
        "Content-Type: application/x-www-form-urlencoded\r\nAccept: text/html,application/xhtml+xml\r\n\
         Accept-Language: uk-UA,uk;q=0.9\r\nOrigin: https://energy.volyn.ua\r\nReferer: {LOOKUP}\r\n"
    );
    let r = http.request("POST", LOOKUP, &headers, Some(body.as_bytes())).map_err(LookupError::Other)?;
    let html = String::from_utf8_lossy(&r.body);
    let challenged = r.headers.to_ascii_lowercase().contains("cf-mitigated") || html.contains("Just a moment");
    if challenged || r.status == 403 || r.status == 429 || r.status == 503 {
        return Err(LookupError::Blocked);
    }
    if r.status != 200 {
        return Err(LookupError::Other(format!("сайт відповів {}", r.status)));
    }
    parse_lookup(&html).map_err(LookupError::Other)
}

fn parse_stamp(s: &str) -> Option<(Date, u32)> {
    let d = Date::parse(s)?;
    let hh: u32 = s.get(11..13)?.parse().ok()?;
    let mm: u32 = s.get(14..16)?.parse().ok()?;
    (hh < 24 && mm < 60).then_some((d, hh * 60 + mm))
}

fn parse_options(text: &str) -> Result<Vec<Opt>, String> {
    let j = Json::parse(text.trim()).map_err(|e| format!("некоректна відповідь сервера: {e}"))?;
    let items = j
        .as_array()
        .or_else(|| j.get("hydra:member").and_then(Json::as_array))
        .ok_or("некоректна відповідь сервера")?;
    Ok(items
        .iter()
        .filter_map(|it| {
            let key = it.get("option_key").or_else(|| it.get("optionKey"))?.as_str()?.to_string();
            let value = it
                .get("value")
                .and_then(Json::as_str)
                .filter(|v| !v.is_empty())
                .or_else(|| it.get("data").and_then(Json::as_str))
                .unwrap_or("")
                .to_string();
            let stamp = it.get("date").and_then(Json::as_str).and_then(parse_stamp);
            Some(Opt { key, value, stamp })
        })
        .collect())
}

/// Maps recognised table rows to per-queue masks. The table is split into blocks (e.g.
/// 00–12 and 12–24), each listing every queue; hourly tables are expanded to half-hours.
pub fn table_to_masks(t: &grid::Table) -> Result<Vec<u64>, String> {
    let q = QUEUES.len();
    if t.rows.is_empty() || !t.rows.len().is_multiple_of(q) {
        return Err(format!("неочікувана кількість рядків у таблиці ({})", t.rows.len()));
    }
    let blocks = t.rows.len() / q;
    let cells = t.rows[0].len();
    let per_slot = match blocks * cells {
        n if n == SLOTS => 1,
        n if n * 2 == SLOTS => 2,
        n => return Err(format!("неочікувана кількість колонок у таблиці ({n})")),
    };
    let mut masks = vec![0u64; q];
    for b in 0..blocks {
        for (qi, mask) in masks.iter_mut().enumerate() {
            for (c, &off) in t.rows[b * q + qi].iter().enumerate() {
                if off {
                    let slot = (b * cells + c) * per_slot;
                    for k in 0..per_slot {
                        *mask |= 1u64 << (slot + k);
                    }
                }
            }
        }
    }
    Ok(masks)
}

/// Parses the result tables of the official "find your queue" form: one table per search,
/// several when a browser window gathered the searches of a place.
pub fn parse_lookup(html: &str) -> Result<Vec<AddrRow>, String> {
    if !html.contains("<table") && !html.contains("Фільтр") && !html.contains("formCity") {
        return Err("неочікувана відповідь сайту".into());
    }
    let mut rows = Vec::new();
    let mut rest = html;
    while let Some(t0) = rest.find("<table") {
        let t1 = rest[t0..].find("</table>").map_or(rest.len(), |i| t0 + i);
        parse_table(&rest[t0..t1], &mut rows);
        rest = &rest[t1..];
    }
    Ok(rows)
}

/// Rows of one table: Район | Нас. пункт | Вулиця | Будинок | Черга у ГПВ | Черга у ГАВ.
fn parse_table(table: &str, rows: &mut Vec<AddrRow>) {
    for tr in table.split("<tr").skip(1) {
        let cells: Vec<String> = tr
            .split("<td")
            .skip(1)
            .map(|td| {
                let inner = td.split_once('>').map_or("", |x| x.1);
                html_text(inner.split("</td>").next().unwrap_or(""))
            })
            .collect();
        if cells.len() < 5 || cells[0] == "Район" {
            continue;
        }
        let row = AddrRow {
            city: cells[1].clone(),
            street: cells[2].clone(),
            houses: cells[3].clone(),
            queue: queue_index(&cells[4]),
        };
        if !rows.contains(&row) {
            rows.push(row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(ranges: &[(usize, usize)]) -> u64 {
        ranges.iter().flat_map(|&(a, b)| a..=b).fold(0, |m, s| m | 1 << s)
    }

    fn masks(png: &[u8]) -> Vec<u64> {
        table_to_masks(&grid::recognize(png).unwrap()).unwrap()
    }

    #[test]
    fn reads_schedule_2026_12_14() {
        let m = masks(include_bytes!("../../tests/fixtures/gpv-2026-12-14.png"));
        let expected = [
            bits(&[(16, 22), (37, 40)]), // 1.1  08:00–11:30, 18:30–20:30
            bits(&[(16, 22), (37, 43)]), // 1.2
            bits(&[(16, 22), (34, 38)]), // 2.1
            bits(&[(23, 29)]),           // 2.2  11:30–15:00
            bits(&[(23, 29), (37, 43)]), // 3.1  11:30–15:00, 18:30–22:00
            bits(&[(23, 29)]),           // 3.2
            bits(&[(23, 29), (37, 43)]), // 4.1
            bits(&[(30, 36)]),           // 4.2
            bits(&[(18, 22), (37, 43)]), // 5.1
            bits(&[(30, 36)]),           // 5.2
            bits(&[(30, 36), (44, 45)]), // 6.1
            bits(&[(30, 36), (44, 45)]), // 6.2
        ];
        for (q, (got, want)) in m.iter().zip(expected).enumerate() {
            assert_eq!(*got, want, "queue {}", QUEUES[q]);
        }
    }

    #[test]
    fn reads_schedule_2026_12_15() {
        let m = masks(include_bytes!("../../tests/fixtures/gpv-2026-12-15.png"));
        let expected = [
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
        for (q, (got, want)) in m.iter().zip(expected).enumerate() {
            assert_eq!(*got, want, "queue {}", QUEUES[q]);
        }
    }

    /// 2026-12-16 20:19 the operator put the table for the 17th into the "today" slot.
    #[test]
    fn title_beats_the_slot() {
        let t = grid::recognize(include_bytes!("../../tests/fixtures/gpv-2026-12-17.png")).unwrap();
        let (made, day) = (Date::new(2026, 12, 16), Date::new(2026, 12, 17));
        assert_eq!(t.date, Some(day));
        assert_eq!(table_to_masks(&t).unwrap()[6], bits(&[(26, 32), (40, 47)])); // 4.1
        let mut v = Volyn::default();
        assert_eq!(v.day_of("a", true, made, t.date), day);
        // No title, or an incredible one: the slot.
        assert_eq!(v.day_of("b", true, made, None), made);
        assert_eq!(v.day_of("c", false, made, Some(Date::new(2062, 1, 1))), day);
        // Moved from "tomorrow" to "today" later: the day stays.
        assert_eq!(v.day_of("c", true, made, None), day);
    }

    #[test]
    fn image_names_carry_generation_time() {
        let now = Now::at(Date::new(2026, 12, 14), 23, 0);
        let now = Now { unix: 1_797_283_000, ..now };
        assert_eq!(image_time("/media/2026/12/6b2053451ea1f_GPV.png", &now), Some(1_797_280_581));
        assert_eq!(image_time("/media/2026/12/GPV.png", &now), None);
        assert_eq!(image_time("/media/2026/12/00000000aaaaa_GPV.png", &now), None);
    }

    #[test]
    fn parses_options_in_both_formats() {
        let plain = r#"[{"id":7,"option_key":"pw_gpv_image_today","value":"\/media\/a_GPV.png","date":"2026-12-14T22:10:54+00:00"}]"#;
        let o = parse_options(plain).unwrap();
        assert_eq!(o[0].value, "/media/a_GPV.png");
        assert_eq!(o[0].stamp, Some((Date::new(2026, 12, 14), 22 * 60 + 10)));
        let hydra = r#"{"hydra:member":[{"optionKey":"pw_gpv_nek_comand","value":"","data":"<p>ГАВ 2 черги</p>","date":"2026-12-14T09:00:00+00:00"}]}"#;
        let o = parse_options(hydra).unwrap();
        assert_eq!(html_text(&o[0].value), "ГАВ 2 черги");
    }

    /// Talks to the real server: `cargo test -- --ignored live_poll --nocapture`
    #[test]
    #[ignore]
    fn live_poll() {
        let http = Http::new().unwrap();
        let mut v = Volyn::default();
        let f = v.poll(&http, false, &crate::kyiv::now()).unwrap();
        assert!(!f.days.is_empty());
        for d in &f.days {
            for (q, m) in d.off.iter().enumerate() {
                eprintln!("{} {} {}", d.date.iso(), QUEUES[q], crate::fmt::intervals(&crate::schedule::intervals(*m)));
            }
        }
        eprintln!("published {:?}, notice {:?}", f.published, f.notice);
    }

    #[test]
    fn parses_lookup_table() {
        let html = include_str!("../../tests/fixtures/lookup-lutsk-shevchenka.html");
        let rows = parse_lookup(html).unwrap();
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0].street, "Шевченка");
        assert_eq!(rows[0].houses, "-Чернишевського, 11, 26, 26 Б, 26а, 30, 34");
        assert_eq!(rows[0].queue, Some(4));
        assert_eq!(rows[2].queue, None);
        assert_eq!(parse_lookup("<form><input name='formCity'></form>").unwrap(), vec![]);
        assert!(parse_lookup("<html>Just a moment...</html>").is_err());
    }

    /// A village searched by its name: the site's answer for the streets with "а" in Видричі.
    #[test]
    fn parses_a_village() {
        let html = include_str!("../../tests/fixtures/lookup-vydrychi-a.html");
        let rows = parse_lookup(html).unwrap();
        let q41 = queue_index("4.1");
        assert_eq!(rows.len(), 4);
        assert!(rows.iter().all(|r| r.city == "Видричі"));
        assert_eq!(rows.iter().filter(|r| r.queue == q41).count(), 3);
        assert_eq!((rows[3].houses.as_str(), rows[3].queue), ("59/А", None));
        // 4.1, and one house outside the schedules: the village is on 4.1.
        assert_eq!(super::super::verdict(&rows, "", ""), super::super::Verdict::Queue(q41.unwrap()));
        assert_eq!(super::super::by_queue(&rows)[0].queue, q41);
        // A browser window gathers one table per vowel: rows found twice count once.
        let twice = format!("{html}{html}");
        assert_eq!(parse_lookup(&twice).unwrap(), rows);
    }

    /// A village by its name alone on the real site: six searches, one per vowel. Run by hand
    /// (`cargo test -- --ignored live_village`) and rarely: it asks the oblenergo site.
    #[test]
    #[ignore]
    fn live_village_lookup() {
        let http = Http::new().unwrap();
        let t = std::time::Instant::now();
        match Volyn::default().lookup(&http, "с. Видричі", "") {
            Ok(rows) => {
                let streets: std::collections::BTreeSet<&str> = rows.iter().map(|r| r.street.as_str()).collect();
                println!("{} rows, streets {streets:?} in {:?}", rows.len(), t.elapsed());
                for g in super::super::by_queue(&rows) {
                    println!("  {:?}: {} rows, {:?}", g.queue.map(|q| QUEUES[q]), g.rows, g.places);
                }
                assert!(rows.len() >= 21 && rows.iter().all(|r| r.city == "Видричі"));
            }
            Err(LookupError::Blocked) => println!("the site asked for a browser check"),
            Err(LookupError::Other(e)) => panic!("{e}"),
        }
    }
}
