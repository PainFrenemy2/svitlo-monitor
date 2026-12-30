use std::time::Duration;

use super::{
    AddrRow, Fetched, Local, LookupError, Provider, STREET_PARTS, VILLAGE_ROWS, html_text, merge_rows, place_name,
    plain, same_name, sort_rows,
};
use crate::grid;
use crate::json::Json;
use crate::kyiv::{self, Date, Now};
use crate::net::{Http, Response, form_encode};
use crate::outage::{Address, Cause, Kind, Row, at_address};
use crate::schedule::{DayPlan, Exempt, QUEUES, SLOT_MIN, SLOTS, queue_index};

const API: &str = "https://api-voe-poweron.inneti.net";
pub const SITE: &str = "https://energy.volyn.ua/spozhyvacham/perervy-u-elektropostachanni/hrafik-vidkliuchen/";
pub const LOOKUP: &str = "https://energy.volyn.ua/spozhyvacham/perervy-u-elektropostachanni/cherga/";
const OUTAGES: &str =
    "https://energy.volyn.ua/spozhyvacham/perervy-u-elektropostachanni/chomu-nemaie-elektropostachannia/";
const DISTRICTS: [&str; 4] = ["володимирськ", "камінь-каширськ", "ковельськ", "луцьк"];

const CACHE_WINDOW: i64 = 20;
const CHECK_SECS: u64 = 600;
const PAGE_LAG_MIN: i64 = 5;
const PAGE_RETRY_SECS: i64 = 900;
const QUIET_PAGES: usize = 2;
const QUIET_MIN: i64 = 120;
const MAX_NAMES: usize = 3;

#[derive(Default)]
pub struct Volyn {
    images: Vec<(String, Image)>,
    days_of: Vec<(String, Date)>,
    tables: Vec<(DayPlan, (Date, u32))>,
    watch: Watch,
}

#[derive(Default)]
struct Watch {
    at: Option<Address>,
    place: Option<Place>,
    page_due: i64,
    notices: Vec<String>,
    days: Vec<Doubt>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Place {
    names: Vec<(String, String)>,
    district: Option<usize>,
    city: bool,
}

impl Watch {
    fn move_to(&mut self, at: Option<&Address>) {
        match (&mut self.at, at) {
            (Some(old), Some(new)) if old.same_street(new) => old.house.clone_from(&new.house),
            (None, None) => {}
            _ => *self = Watch { at: at.cloned(), ..Default::default() },
        }
    }
}

#[derive(Debug)]
struct Doubt {
    day: Exempt,
    from: i64,
    quiet: Vec<i64>,
    elsewhere: bool,
}

#[derive(Clone)]
struct Image {
    masks: Vec<u64>,
    date: Option<Date>,
}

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

    fn outage_day(&self, date: Date, queue: usize, now: &Now) -> Option<(Exempt, i64)> {
        let (day, made) = self.tables.iter().find(|(d, _)| d.date == date)?;
        let mask = *day.off.get(queue)?;
        let past = if date == now.date { now.minute() / SLOT_MIN } else { 0 };
        (mask >> past != 0).then(|| (Exempt { date, queue, mask }, minute_of(*made)))
    }

    fn read_page(&mut self, now: &Now) -> Result<Vec<(Exempt, bool)>, LookupError> {
        self.watch.page_due = now.unix + PAGE_RETRY_SECS;
        let first = Form::open()?;
        self.watch.page_due = next_page(now);
        self.watch.notices = notices(&first.html, now.date);
        let dates = [now.date, now.date.add_days(1)];
        self.watch.days.retain(|d| dates.contains(&d.day.date));
        let mut applies = Vec::new();
        let known = self.watch.place.as_ref().filter(|p| !p.names.is_empty());
        let (Some(at), Some(place)) = (self.watch.at.clone(), known) else { return Ok(applies) };
        let Some(queue) = at.queue else { return Ok(applies) };
        let limits: Vec<(Date, Vec<usize>)> = self.watch.notices.iter().filter_map(|n| limited_to(n)).collect();
        let mut form = Some(first);
        for date in dates {
            let Some((day, made)) = self.outage_day(date, queue, now) else { continue };
            let limit = limits.iter().find(|(d, _)| *d == date).zip(place.district);
            let opened = form.take().map_or_else(Form::open, Ok);
            let listed = opened.and_then(|f| f.search(date, &at)).and_then(|html| hours(&html, &at, &place.names));
            let found = match (listed, limit) {
                (Ok(Found::Hours(stamp)), _) => Found::Hours(stamp),
                (_, Some(((_, only), here))) => Found::Notice(only.contains(&here)),
                (Ok(found), None) => found,
                (Err(_), None) => {
                    self.watch.page_due = now.unix + PAGE_RETRY_SECS;
                    break;
                }
            };
            let days = &mut self.watch.days;
            let i = days.iter().position(|d| d.day == day).unwrap_or_else(|| {
                days.retain(|d| d.day.date != date);
                days.push(Doubt { day, from: made + PAGE_LAG_MIN, quiet: Vec::new(), elsewhere: false });
                days.len() - 1
            });
            if let Some(yes) = days[i].weigh(found) {
                applies.push((day, yes));
            }
        }
        Ok(applies)
    }
}

enum Found {
    Hours(i64),
    Nothing(i64),
    Notice(bool),
}

impl Doubt {
    fn weigh(&mut self, found: Found) -> Option<bool> {
        match found {
            Found::Hours(stamp) => {
                self.from = stamp + 1;
                self.quiet.clear();
                self.elsewhere = false;
                Some(true)
            }
            Found::Notice(here) => {
                self.elsewhere = !here;
                Some(here)
            }
            Found::Nothing(stamp) => {
                if stamp >= self.from && !self.quiet.contains(&stamp) {
                    self.quiet.push(stamp);
                }
                if self.quiet.len() >= QUIET_PAGES || stamp >= self.from + QUIET_MIN {
                    self.elsewhere = false;
                    Some(false)
                } else {
                    std::mem::take(&mut self.elsewhere).then_some(true)
                }
            }
        }
    }
}

struct Form {
    http: Http,
    html: String,
}

impl Form {
    fn open() -> Result<Form, LookupError> {
        let http = Http::new().map_err(LookupError::Other)?;
        let html = page(http.get(SITE, "Accept: text/html\r\nAccept-Language: uk-UA,uk;q=0.9\r\n"))?;
        Ok(Form { http, html })
    }

    fn search(&self, date: Date, at: &Address) -> Result<String, LookupError> {
        std::thread::sleep(Duration::from_millis(800));
        let body = format!(
            "formGpvDate={}&formCity={}&formStreet={}&searchForm=searchFromForm",
            date.iso(),
            form_encode(&at.city),
            form_encode(&at.street)
        );
        post(&self.http, &format!("{SITE}pagephp.php"), SITE, &body)
    }
}

fn minute_of((date, minute): (Date, u32)) -> i64 {
    date.days() * 1440 + minute as i64
}

fn next_page(now: &Now) -> i64 {
    let spread = (std::process::id() % 240) as i64;
    now.unix - now.unix.rem_euclid(3600) + 3600 + 240 + spread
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
                        continue;
                    }
                    let made = image_time(&o.value, now)
                        .and_then(kyiv::from_unix)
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
        if !days.iter().map(|(d, _)| d).eq(self.tables.iter().map(|(d, _)| d)) {
            self.watch.page_due = 0;
        }
        self.tables.clone_from(&days);
        Ok(Fetched { days: days.into_iter().map(|(d, _)| d).collect(), published, notice })
    }

    fn check(&mut self, http: &Http, at: Option<&Address>, now: &Now) -> Result<Local, LookupError> {
        self.watch.move_to(at);
        let page_time = now.unix >= self.watch.page_due;
        let mut local = Local { next_secs: CHECK_SECS, ..Default::default() };
        let mut in_force = false;
        let mut failed = None;
        if let Some(a) = at {
            if self.watch.place.as_ref().is_none_or(|p| page_time && p.names.is_empty()) {
                self.watch.place = Some(find_place(http, a).unwrap_or_default());
            }
            let names = self.watch.place.as_ref().map_or(&[][..], |p| &p.names);
            let whole_city = self.watch.place.as_ref().is_some_and(|p| p.city);
            match if whole_city { Ok(Vec::new()) } else { outages(http, a) } {
                Ok(rows) => {
                    local.outage = Some(at_address(&rows, a, names, now));
                    in_force = rows.iter().any(|r| r.kind == Kind::Schedule && a.holds(names, &r.city, &r.street));
                }
                Err(e) => failed = Some(e),
            }
        }
        if page_time {
            match self.read_page(now) {
                Ok(applies) => {
                    local.applies = applies;
                    failed = None;
                }
                Err(e) if at.is_none() => return Err(e),
                Err(_) => {}
            }
        }
        if let Some(e) = failed {
            return Err(e);
        }
        if in_force && let Some((day, _)) = at.and_then(|a| self.outage_day(now.date, a.queue?, now)) {
            self.watch.days.retain(|d| d.day != day);
            local.applies.retain(|(d, _)| *d != day);
            local.applies.push((day, true));
        }
        local.notice = Some(self.watch.notices.join("\n")).filter(|n| !n.is_empty());
        if at.is_none() {
            local.next_secs = (self.watch.page_due - now.unix).clamp(60, 3600) as u64;
        }
        Ok(local)
    }

    fn lookup(&self, http: &Http, city: &str, street: &str) -> Result<Vec<AddrRow>, LookupError> {
        let city = place_name(city);
        if !street.trim().is_empty() {
            return search(http, &city, street.trim());
        }
        let mut rows = Vec::new();
        for (i, part) in STREET_PARTS.iter().enumerate() {
            if i > 0 {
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

fn page(answer: Result<Response, String>) -> Result<String, LookupError> {
    let r = answer.map_err(LookupError::Other)?;
    let html = String::from_utf8_lossy(&r.body);
    let challenged = r.headers.to_ascii_lowercase().contains("cf-mitigated") || html.contains("Just a moment");
    if challenged || r.status == 403 || r.status == 429 || r.status == 503 {
        return Err(LookupError::Blocked);
    }
    if r.status != 200 {
        return Err(LookupError::Other(format!("сайт відповів {}", r.status)));
    }
    Ok(html.into_owned())
}

fn post(http: &Http, url: &str, referer: &str, body: &str) -> Result<String, LookupError> {
    let headers = format!(
        "Content-Type: application/x-www-form-urlencoded\r\nAccept: text/html,application/xhtml+xml\r\n\
         Accept-Language: uk-UA,uk;q=0.9\r\nOrigin: https://energy.volyn.ua\r\nReferer: {referer}\r\n"
    );
    page(http.request("POST", url, &headers, Some(body.as_bytes())))
}

fn lookup_page(http: &Http, city: &str, street: &str) -> Result<String, LookupError> {
    post(http, LOOKUP, LOOKUP, &format!("formCity={}&formStreet={}", form_encode(city), form_encode(street)))
}

fn search(http: &Http, city: &str, street: &str) -> Result<Vec<AddrRow>, LookupError> {
    parse_lookup(&lookup_page(http, city, street)?).map_err(LookupError::Other)
}

fn find_place(http: &Http, at: &Address) -> Result<Place, LookupError> {
    let street = if at.whole_place() { STREET_PARTS[0] } else { &at.street };
    Ok(place_from(&table_rows(&lookup_page(http, &at.city, street)?), at))
}

fn place_from(rows: &[Vec<String>], at: &Address) -> Place {
    let mut rows: Vec<&Vec<String>> = rows.iter().filter(|c| c.len() >= 5 && c[0] != "Район").collect();
    for (i, typed) in [(1, &at.city), (2, &at.street)] {
        if rows.iter().any(|r| same_name(&r[i], typed)) {
            rows.retain(|r| same_name(&r[i], typed));
        }
    }
    let mut names: Vec<(String, String)> = Vec::new();
    for r in &rows {
        let name = (r[1].clone(), if at.whole_place() { String::new() } else { r[2].clone() });
        if !names.contains(&name) {
            names.push(name);
        }
    }
    if names.len() > MAX_NAMES {
        names.clear();
    }
    let one = rows.first().filter(|f| rows.iter().all(|r| same_name(&r[0], &f[0])));
    Place { names, district: one.and_then(|r| district(&r[0])), city: at.whole_place() && rows.len() > VILLAGE_ROWS }
}

fn district(name: &str) -> Option<usize> {
    let name = plain(name);
    let endings = ["ий", "ого", "ому", "им"];
    DISTRICTS.iter().position(|d| name.strip_prefix(d).is_some_and(|end| endings.contains(&end)))
}

fn outages(http: &Http, at: &Address) -> Result<Vec<Row>, LookupError> {
    let body = format!("formCity={}&formStreet={}", form_encode(&at.city), form_encode(&at.street));
    let html = post(http, OUTAGES, OUTAGES, &body)?;
    parse_outages(&html).ok_or_else(|| LookupError::Other("неочікувана відповідь сайту".into()))
}

fn parse_outages(html: &str) -> Option<Vec<Row>> {
    if !html.contains("<table") && !html.contains("вимкнень не знайдено") {
        return None;
    }
    let time = |date: Option<&str>, clock: Option<&str>| parse_stamp(&format!("{} {}", date?, clock?)).map(minute_of);
    let rows = table_rows(html).into_iter().filter(|c| c.len() >= 7 && c[0] != "Район").filter_map(|c| {
        let mut words = c[6].split(' ');
        Some(Row {
            kind: kind(&c[4])?,
            since: time(words.next(), words.next()),
            until: time(words.next(), words.next()),
            city: c[1].clone(),
            street: c[2].clone(),
            houses: c[3].clone(),
        })
    });
    Some(rows.collect())
}

fn kind(name: &str) -> Option<Kind> {
    let name = plain(name);
    let has = |part: &str| name.contains(part);
    if has("перемик") {
        None
    } else if has("гпв") || has("погодинн") {
        Some(Kind::Schedule)
    } else if has("гав") || has("графік") {
        Some(Kind::Outage(Cause::Grid))
    } else if has("можлив") {
        Some(Kind::Outage(Cause::Likely))
    } else if has("аварійн") {
        Some(Kind::Outage(Cause::Emergency))
    } else if has("планов") {
        Some(Kind::Outage(Cause::Planned))
    } else if has("вимкнен") || has("відключен") {
        Some(Kind::Outage(Cause::Other))
    } else {
        None
    }
}

fn hours(html: &str, at: &Address, names: &[(String, String)]) -> Result<Found, LookupError> {
    let rows = table_rows(html);
    let answered = html.contains("у графіках не знайдено") || rows.iter().any(|c| c.len() >= 7 && c[0] == "Район");
    let Some(stamp) = page_stamp(html).filter(|_| answered) else {
        return Err(LookupError::Other("сайт не відповів на пошук".into()));
    };
    let mine = |c: &Vec<String>| {
        c.len() >= 7
            && at.holds(names, &c[1], &c[2])
            && (at.queue.is_none() || queue_index(&c[4]).is_none_or(|q| Some(q) == at.queue))
    };
    Ok(if rows.iter().any(mine) { Found::Hours(stamp) } else { Found::Nothing(stamp) })
}

fn page_stamp(html: &str) -> Option<i64> {
    let text = html.split("Оновлено:").nth(1)?.trim_start();
    let date = Date::parse_dmy(text)?;
    let clock = |from: usize| text.get(from..from + 2)?.parse::<u32>().ok();
    Some(minute_of((date, clock(11)? * 60 + clock(14)?)))
}

fn notices(html: &str, today: Date) -> Vec<String> {
    let mut live = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(i) = rest.find("<!--") {
        live.push_str(&rest[..i]);
        rest = rest[i..].find("-->").map_or("", |end| &rest[i + end + 3..]);
    }
    live.push_str(rest);
    let mut out: Vec<String> = Vec::new();
    let mut rest = live.as_str();
    while let Some(i) = rest.find('<') {
        rest = &rest[i + 1..];
        let Some(end) = rest.find('>') else { break };
        let tag = &rest[..end];
        if !tag.contains("text-danger") && !tag.contains("alert-danger") {
            continue;
        }
        let name: String = tag.chars().take_while(char::is_ascii_alphanumeric).collect();
        let body = &rest[end + 1..];
        let close = body.find(&format!("</{name}>")).unwrap_or(0);
        let text = html_text(&body[..close]);
        rest = &body[close..];
        let dates = dates_in(&text);
        let over = !dates.is_empty() && dates.iter().all(|&d| d < today);
        if text.chars().count() > 12 && !over && !out.contains(&text) {
            out.push(text);
        }
    }
    out
}

fn dates_in(text: &str) -> Vec<Date> {
    text.char_indices().filter_map(|(i, _)| Date::parse_dmy(&text[i..])).collect()
}

fn limited_to(notice: &str) -> Option<(Date, Vec<usize>)> {
    const BEFORE: [&str; 13] = [
        "будуть",
        "застосовуватись",
        "застосовуватися",
        "застосовуються",
        "застосовано",
        "заходи",
        "обмеження",
        "споживання",
        "електричної",
        "електроенергії",
        "енергії",
        "графіки",
        "гпв",
    ];
    const AFTER: [&str; 7] = ["волинської", "області", "для", "інших", "районів", "без", "обмежень"];
    let text = plain(notice);
    let date = Date::parse_dmy(&text)?;
    let words: Vec<&str> = text
        .split_whitespace()
        .skip(1)
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty())
        .collect();
    let only = words.iter().position(|w| matches!(*w, "лише" | "тільки"))?;
    let end = words.iter().position(|w| matches!(*w, "районі" | "районах"))?;
    if end < only + 3 || !matches!(words[only + 1], "у" | "в") {
        return None;
    }
    let known = words[..only].iter().all(|w| BEFORE.contains(w)) && words[end + 1..].iter().all(|w| AFTER.contains(w));
    let named: Option<Vec<usize>> =
        words[only + 2..end].iter().filter(|w| !matches!(**w, "та" | "і" | "й")).map(|w| district(w)).collect();
    named.filter(|n| known && !n.is_empty()).map(|n| (date, n))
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

pub fn parse_lookup(html: &str) -> Result<Vec<AddrRow>, String> {
    if !html.contains("<table") && !html.contains("Фільтр") && !html.contains("formCity") {
        return Err("неочікувана відповідь сайту".into());
    }
    let mut rows = Vec::new();
    for c in table_rows(html).iter().filter(|c| c.len() >= 5 && c[0] != "Район") {
        let row = AddrRow { city: c[1].clone(), street: c[2].clone(), houses: c[3].clone(), queue: queue_index(&c[4]) };
        if !rows.contains(&row) {
            rows.push(row);
        }
    }
    Ok(rows)
}

fn table_rows(html: &str) -> Vec<Vec<String>> {
    let cell = |td: &str| {
        let inner = td.split_once('>').map_or("", |x| x.1);
        html_text(inner.split("</td>").next().unwrap_or(""))
    };
    let tables = html.split("<table").skip(1).map(|t| t.split("</table>").next().unwrap_or(""));
    tables.flat_map(|t| t.split("<tr").skip(1)).map(|tr| tr.split("<td").skip(1).map(cell).collect()).collect()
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

    #[test]
    fn title_beats_the_slot() {
        let t = grid::recognize(include_bytes!("../../tests/fixtures/gpv-2026-12-17.png")).unwrap();
        let (made, day) = (Date::new(2026, 12, 16), Date::new(2026, 12, 17));
        assert_eq!(t.date, Some(day));
        assert_eq!(table_to_masks(&t).unwrap()[6], bits(&[(26, 32), (40, 47)]));
        let mut v = Volyn::default();
        assert_eq!(v.day_of("a", true, made, t.date), day);
        assert_eq!(v.day_of("b", true, made, None), made);
        assert_eq!(v.day_of("c", false, made, Some(Date::new(2062, 1, 1))), day);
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

    const OUTAGE_LIST: &str = "<table class='table'><tr class='fw-bold'><td>Район</td><td>Нас. пункт</td>\
        <td>Вулиця</td><td>Будинок</td><td>Вид</td><td>Причина</td><td>Час</td></tr>\
        <tr><td>Луцький</td><td>Луцьк</td><td>Івана Франка</td><td>1, 3, 9, <></td><td>Авар\u{69}йне вимкнення</td>\
        <td>Аварійний випадок в мережах</td><td>2026-12-30 10:10<hr class='m-0 p-0'>2026-12-30 16:00</td></tr>\
        <tr><td>Луцький</td><td>Прилуцьке</td><td>Івана Франка</td><td>7</td><td>Планове вимкнення</td>\
        <td>Ремонт</td><td>2026-12-30 09:00<hr class='m-0 p-0'>2026-12-30 17:00</td></tr>\
        <tr><td>Луцький</td><td>Луцьк</td><td>Івана Франка</td><td><></td><td>Оперативне перемиканя</td>\
        <td></td><td>2026-12-30 11:00<hr class='m-0 p-0'>2026-12-30 11:10</td></tr>\
        <tr><td>Луцький</td><td>Луцьк</td><td>Івана Франка</td><td>21</td><td>Застосування ГПВ</td>\
        <td>Встановлено ліміт споживання</td><td>2026-12-30 08:00<hr class='m-0 p-0'>2026-12-30 11:30</td></tr>\
        <tr><td>Луцький</td><td>Луцьк</td><td>Кравчука</td><td>5</td><td>Застосування ГАВ</td>\
        <td></td><td>2026-12-30 08:00<hr class='m-0 p-0'></td></tr></table>";

    fn lutsk(house: &str) -> Address {
        Address {
            city: "Луцьк".into(), street: "Івана Франка".into(), house: house.into(), queue: Some(8)
        }
    }

    #[test]
    fn reads_the_list_of_outages() {
        let rows = parse_outages(OUTAGE_LIST).unwrap();
        let kinds: Vec<Kind> = rows.iter().map(|r| r.kind).collect();
        let outage = Kind::Outage;
        assert_eq!(kinds, [outage(Cause::Emergency), outage(Cause::Planned), Kind::Schedule, outage(Cause::Grid)]);
        let day = Date::new(2026, 12, 30);
        assert_eq!(rows[0].since, Some(minute_of((day, 610))));
        assert_eq!(rows[0].until, Some(minute_of((day, 960))));
        assert_eq!(rows[3].until, None);

        let now = Now::at(day, 12, 0);
        let here = at_address(&rows, &lutsk(""), &[], &now).unwrap();
        assert_eq!((here.cause, here.places.join(" ")), (Cause::Emergency, "1 3 9".into()));
        assert!(at_address(&rows, &lutsk("3"), &[], &now).unwrap().sure());
        assert_eq!(at_address(&rows, &lutsk("7"), &[], &now), None);

        let nothing = "<p><center><strong>За вашим запитом станом на 30-12-2026 18:30 вимкнень не знайдено.</strong></center></p>";
        assert_eq!(parse_outages(nothing), Some(Vec::new()));
        assert_eq!(parse_outages("<html><body>502</body></html>"), None);
    }

    #[test]
    fn reads_the_answer_for_a_date() {
        let page = |body: &str| format!("<div>Оновлено: 30-12-2026 18:00</div><h4>Фільтр</h4>{body}");
        let head = "<table class='table'><tr class='fw-bold'><td>Район</td><td>Нас. пункт</td><td>Вулиця</td>\
            <td>Будинок</td><td>Черга</td><td>Дата<br>відключення</td><td>Години<br>відключення</td></tr>";
        let row = |street: &str, queue: &str| {
            format!(
                "{head}<tr><td>Луцький</td><td>Луцьк</td><td>{street}</td><td>1, 3</td><td>{queue}</td>\
                 <td>2026-12-30</td><td>16:00-20:00</td></tr></table>"
            )
        };
        let at = lutsk("");
        let ask = |body: &str| hours(&page(body), &at, &[]);
        let stamp = minute_of((Date::new(2026, 12, 30), 1080));
        let quiet = |f: Result<Found, LookupError>| matches!(f, Ok(Found::Nothing(s)) if s == stamp);
        assert!(quiet(ask("<p><strong>Вибраної адреси у графіках не знайдено.</strong></p>")));
        assert!(quiet(ask(&format!("{head}</table>"))));
        assert!(quiet(ask(&row("Кравчука", "5.1"))));
        assert!(quiet(ask(&row("Івана Франка", "2.1"))));
        assert!(matches!(ask(&row("Івана Франка", "5.1")), Ok(Found::Hours(s)) if s == stamp));
        assert!(matches!(ask(&row("Івана Франка", "")), Ok(Found::Hours(_))));
        assert!(ask("<a>Повернутись до форми пошуку</a>").is_err());
        assert!(hours("<p>Вибраної адреси у графіках не знайдено.</p>", &at, &[]).is_err());
    }

    #[test]
    fn reads_live_notices_only() {
        let page = "<div class='alert alert-warning'>екстрені відключення та скасування графіків</div>\
            <!-- <p class=\"text-danger\"><strong>29.12.2026 старе оголошення про обмеження</strong></p> -->\
            <p class=\"text-danger\"><strong>28.12.2026 обмеження лише у Ковельському районі</strong></p>\
            <p class=\"text-danger\"><strong>30.12.2026 графіки не застосовуються</strong></p>\
            <span class='text-danger'>*</span><p class=\"text-danger\">Графіки скасовано до окремого повідомлення</p>";
        let today = Date::new(2026, 12, 30);
        assert_eq!(
            notices(page, today),
            ["30.12.2026 графіки не застосовуються", "Графіки скасовано до окремого повідомлення"]
        );
        assert_eq!(notices(page, today.add_days(-2)).len(), 3);
        assert!(notices("<p class='text-danger'>обірвана сторінка без кінця", today).is_empty());
    }

    #[test]
    fn a_notice_names_the_districts() {
        let text = "28.12.2026 будуть застосовуватись заходи обмеження споживання лише у Камінь-Каширському та \
            Ковельському районах Волинської області (для інших районів області без обмежень).";
        let day = Date::new(2026, 12, 28);
        assert_eq!(limited_to(text), Some((day, vec![1, 2])));
        assert_eq!(limited_to("28.12.2026 графіки застосовуються тільки в Луцькому районі"), Some((day, vec![3])));
        for unclear in [
            "28.12.2026 обмеження споживання застосовуватись не будуть у Ковельському районі",
            "28.12.2026 будуть застосовуватись обмеження лише у Ковельському районах з 16:00 до 20:00",
            "28.12.2026 будуть застосовуватись обмеження лише у Рівненському районі",
            "28.12.2026 обмеження лише у Ковельському районі, крім міста Ковель",
            "Обмеження лише у Ковельському районі",
            "28.12.2026 обмеження не лише у Ковельському районі",
            "28.12.2026 лише у районах",
        ] {
            assert_eq!(limited_to(unclear), None, "{unclear}");
        }
    }

    #[test]
    fn two_quiet_pages_call_the_schedule_off() {
        let day = Exempt { date: Date::new(2026, 12, 30), queue: 8, mask: 1 };
        let doubt = || Doubt { day, from: 100, quiet: Vec::new(), elsewhere: false };
        let mut d = doubt();
        assert_eq!(d.weigh(Found::Nothing(90)), None);
        assert_eq!(d.weigh(Found::Nothing(110)), None);
        assert_eq!(d.weigh(Found::Nothing(110)), None);
        assert_eq!(d.weigh(Found::Nothing(170)), Some(false));
        assert_eq!(d.weigh(Found::Hours(230)), Some(true));
        assert_eq!(d.weigh(Found::Nothing(290)), None);
        assert_eq!(d.weigh(Found::Nothing(350)), Some(false));
        assert_eq!(doubt().weigh(Found::Nothing(219)), None);
        assert_eq!(doubt().weigh(Found::Nothing(220)), Some(false));

        let mut d = doubt();
        assert_eq!(d.weigh(Found::Notice(false)), Some(false));
        assert_eq!(d.weigh(Found::Nothing(110)), Some(true));
        assert_eq!(d.weigh(Found::Nothing(170)), Some(false));
        assert_eq!(d.weigh(Found::Notice(true)), Some(true));
    }

    #[test]
    fn finds_the_district_and_full_names() {
        let row =
            |district: &str, city: &str, street: &str| [district, city, street, "1", "5.1"].map(String::from).to_vec();
        let typed =
            |city: &str, street: &str| Address { city: city.into(), street: street.into(), ..Default::default() };
        let name = |c: &str, s: &str| (c.to_string(), s.to_string());
        let rows = [
            row("Район", "Нас. пункт", "Вулиця"),
            row("Луцький", "Луцьк", "Івана Франка"),
            row("Луцький", "Луцьк", "Івана Франка"),
            row("Луцький", "Прилуцьке", "Івана Франка"),
        ];
        let p = place_from(&rows, &typed("луцьк", "Франка"));
        assert_eq!((p.names, p.district), (vec![name("Луцьк", "Івана Франка")], Some(3)));
        let village = [row("Камінь-Каширський", "Видричі", "Миру"), row("Камінь-Каширський", "Видричі", "Лісова")];
        let p = place_from(&village, &typed("Видричі", ""));
        assert_eq!((p.names, p.district, p.city), (vec![name("Видричі", "")], Some(1), false));
        let city: Vec<Vec<String>> =
            (0..=VILLAGE_ROWS).map(|i| row("Луцький", "Луцьк", &format!("Вулиця {i}"))).collect();
        assert!(place_from(&city, &typed("Луцьк", "")).city);
        assert!(!place_from(&city, &typed("Луцьк", "Вулиця 7")).city);
        let twins = [row("Луцький", "Піддубці", "Миру"), row("Ковельський", "Піддубці", "Миру")];
        assert_eq!(place_from(&twins, &typed("Піддубці", "Миру")).district, None);
        assert_eq!(place_from(&[], &typed("Луцьк", "Франка")), Place::default());
        let many: Vec<Vec<String>> =
            ["Садова", "Садова 1", "Садова 2", "Садова 3"].iter().map(|s| row("Луцький", "Луцьк", s)).collect();
        assert!(place_from(&many, &typed("Луцьк", "Садов")).names.is_empty());
        assert_eq!(place_from(&many, &typed("Луцьк", "Садова")).names.len(), 1);
    }

    #[test]
    fn a_house_number_keeps_what_is_known_about_the_street() {
        let mut w = Watch { at: Some(lutsk("")), page_due: 7, ..Default::default() };
        w.move_to(Some(&lutsk("3")));
        assert_eq!((w.page_due, w.at.as_ref().unwrap().house.as_str()), (7, "3"));
        w.move_to(Some(&Address { queue: Some(1), ..lutsk("3") }));
        assert_eq!(w.page_due, 0);
        w.page_due = 7;
        w.move_to(None);
        assert_eq!((w.page_due, w.at.is_none()), (0, true));
    }

    #[test]
    #[ignore]
    fn live_check() {
        let http = Http::new().unwrap();
        let mut v = Volyn::default();
        let now = kyiv::now();
        v.poll(&http, false, &now).unwrap();
        let local = v.check(&http, Some(&lutsk("")), &now).map_err(|_| "the site did not answer").unwrap();
        println!("place {:?}", v.watch.place);
        println!("outage {:?}\nnotice {:?}\napplies {:?}", local.outage, local.notice, local.applies);
        println!("days {:?}, next page in {} s", v.watch.days, v.watch.page_due - now.unix);
        assert!(local.outage.is_some() && v.watch.place.as_ref().is_some_and(|p| p.district == Some(3)));
        assert!(v.watch.page_due > now.unix);
    }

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

    #[test]
    fn parses_a_village() {
        let html = include_str!("../../tests/fixtures/lookup-vydrychi-a.html");
        let rows = parse_lookup(html).unwrap();
        let q41 = queue_index("4.1");
        assert_eq!(rows.len(), 4);
        assert!(rows.iter().all(|r| r.city == "Видричі"));
        assert_eq!(rows.iter().filter(|r| r.queue == q41).count(), 3);
        assert_eq!((rows[3].houses.as_str(), rows[3].queue), ("59/А", None));
        assert_eq!(super::super::verdict(&rows, "", ""), super::super::Verdict::Queue(q41.unwrap()));
        assert_eq!(super::super::by_queue(&rows)[0].queue, q41);
        let twice = format!("{html}{html}");
        assert_eq!(parse_lookup(&twice).unwrap(), rows);
    }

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
