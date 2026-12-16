//! Data providers: one per regional grid operator (обленерго).
//!
//! Adding a region = implementing [`Provider`] and flipping `supported` in [`REGIONS`].

pub mod lviv;
pub mod volyn;

use crate::kyiv::Now;
use crate::net::Http;
use crate::schedule::DayPlan;

pub struct Region {
    pub id: &'static str,
    pub name: &'static str,
    /// Short form for tight places: "Волинь".
    pub short: &'static str,
    pub company: &'static str,
    pub supported: bool,
}

const fn r(
    id: &'static str,
    name: &'static str,
    short: &'static str,
    company: &'static str,
    supported: bool,
) -> Region {
    Region { id, name, short, company, supported }
}

pub const REGIONS: &[Region] = &[
    r("vinnytsia", "Вінницька область", "Вінниччина", "Вінницяобленерго", false),
    r("volyn", "Волинська область", "Волинь", "Волиньобленерго", true),
    r("dnipro", "Дніпропетровська область", "Дніпропетровщина", "ДТЕК Дніпровські ЕМ", false),
    r("donetsk", "Донецька область", "Донеччина", "ДТЕК Донецькі ЕМ", false),
    r("zhytomyr", "Житомирська область", "Житомирщина", "Житомиробленерго", false),
    r("zakarpattia", "Закарпатська область", "Закарпаття", "Закарпаттяобленерго", false),
    r("zaporizhzhia", "Запорізька область", "Запоріжжя", "Запоріжжяобленерго", false),
    r("ivano-frankivsk", "Івано-Франківська область", "Прикарпаття", "Прикарпаттяобленерго", false),
    r("kyiv-oblast", "Київська область", "Київщина", "ДТЕК Київські регіональні ЕМ", false),
    r("kirovohrad", "Кіровоградська область", "Кіровоградщина", "Кіровоградобленерго", false),
    r("lviv", "Львівська область", "Львівщина", "Львівобленерго", true),
    r("mykolaiv", "Миколаївська область", "Миколаївщина", "Миколаївобленерго", false),
    r("odesa", "Одеська область", "Одещина", "ДТЕК Одеські ЕМ", false),
    r("poltava", "Полтавська область", "Полтавщина", "Полтаваобленерго", false),
    r("rivne", "Рівненська область", "Рівненщина", "Рівнеобленерго", false),
    r("sumy", "Сумська область", "Сумщина", "Сумиобленерго", false),
    r("ternopil", "Тернопільська область", "Тернопільщина", "Тернопільобленерго", false),
    r("kharkiv", "Харківська область", "Харківщина", "Харківобленерго", false),
    r("kherson", "Херсонська область", "Херсонщина", "Херсонобленерго", false),
    r("khmelnytskyi", "Хмельницька область", "Хмельниччина", "Хмельницькобленерго", false),
    r("cherkasy", "Черкаська область", "Черкащина", "Черкасиобленерго", false),
    r("chernivtsi", "Чернівецька область", "Буковина", "Чернівціобленерго", false),
    r("chernihiv", "Чернігівська область", "Чернігівщина", "Чернігівобленерго", false),
    r("kyiv", "м. Київ", "Київ", "ДТЕК Київські електромережі", false),
];

pub fn region(id: &str) -> &'static Region {
    REGIONS.iter().find(|r| r.id == id).unwrap_or(&REGIONS[1])
}

pub struct Fetched {
    pub days: Vec<DayPlan>,
    pub published: Option<(crate::kyiv::Date, u32)>,
    pub notice: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddrRow {
    pub city: String,
    pub street: String,
    pub houses: String,
    /// `None` when the address is not part of the hourly schedules ("Не залучено").
    pub queue: Option<usize>,
}

#[derive(Debug)]
pub enum LookupError {
    /// The site answered with an anti-bot check that only a browser can pass.
    Blocked,
    Other(String),
}

pub trait Provider: Send {
    fn poll(&mut self, http: &Http, force: bool, now: &Now) -> Result<Fetched, String>;
    fn lookup(&self, http: &Http, city: &str, street: &str) -> Result<Vec<AddrRow>, LookupError>;
}

pub fn make(region_id: &str) -> Option<Box<dyn Provider>> {
    match region_id {
        "volyn" => Some(Box::new(volyn::Volyn::default())),
        "lviv" => Some(Box::new(lviv::Lviv::default())),
        _ => None,
    }
}

/// Official page with the schedule.
pub fn site_url(region_id: &str) -> &'static str {
    match region_id {
        "volyn" => volyn::SITE,
        "lviv" => lviv::SITE,
        _ => "https://www.ukrenergo.energy/",
    }
}

/// Official page where a person can look up their queue by address.
pub fn lookup_url(region_id: &str) -> &'static str {
    match region_id {
        "volyn" => volyn::LOOKUP,
        "lviv" => lviv::SITE,
        _ => site_url(region_id),
    }
}

fn norm_house(s: &str) -> String {
    s.to_lowercase()
        .trim_start_matches("буд.")
        .trim_start_matches("буд")
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '"' && *c != '\'')
        .map(|c| match c {
            // Latin look-alikes typed by mistake
            'a' => 'а',
            'e' => 'е',
            'o' => 'о',
            'c' => 'с',
            'p' => 'р',
            'x' => 'х',
            'i' => 'і',
            'b' => 'б',
            _ => c,
        })
        .collect()
}

/// Whether `house` (as typed by the user) is in a comma-separated house list from the site.
pub fn house_matches(houses: &str, house: &str) -> bool {
    let h = norm_house(house);
    !h.is_empty() && houses.split(',').any(|tok| norm_house(tok) == h)
}

/// The oblenergo site finds streets by any part of their name and will not search without
/// one. A place searched by its name alone is asked for the streets with each of these
/// vowels: every street name has at least one, so together they list the whole place.
pub const STREET_PARTS: [&str; 6] = ["а", "о", "и", "е", "і", "у"];

/// A place with more rows than this is a town, on many queues: its search stops early and
/// is never settled without a street.
pub const VILLAGE_ROWS: usize = 300;

/// The place's name as the site lists it: "с. Видричі" and "село Видричі" are "Видричі".
pub fn place_name(typed: &str) -> String {
    let t = typed.trim();
    let lower = t.to_lowercase();
    for prefix in ["село ", "селище ", "місто ", "смт. ", "смт ", "смт.", "с. ", "с.", "с ", "м. ", "м.", "м "]
    {
        if lower.starts_with(prefix) {
            return t[prefix.len()..].trim().to_string();
        }
    }
    t.to_string()
}

/// Adds the rows of one more search, each row once.
pub fn merge_rows(rows: &mut Vec<AddrRow>, more: Vec<AddrRow>) {
    for r in more {
        if !rows.contains(&r) {
            rows.push(r);
        }
    }
}

/// Places and streets in the order of the Ukrainian alphabet; rows of one street keep the
/// site's order.
pub fn sort_rows(rows: &mut [AddrRow]) {
    rows.sort_by_cached_key(|r| (abc_key(&r.city), abc_key(&r.street)));
}

fn abc_key(s: &str) -> Vec<u32> {
    const ABC: &str = "абвгґдеєжзиіїйклмнопрстуфхцчшщьюя";
    s.chars()
        .flat_map(char::to_lowercase)
        .map(|c| ABC.chars().position(|a| a == c).map_or(c as u32, |i| 0x11_0000 + i as u32))
        .collect()
}

/// What the address search tells about the user's queue.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Every matching row agrees.
    Queue(usize),
    /// The matching rows are not part of the schedules.
    NotInvolved,
    /// The user has to pick a row.
    Ambiguous,
    NotFound,
}

/// What the rows say about the address: rows of the typed house when it is among them,
/// else all of them. Rows that all agree settle it, whatever their streets: a village
/// searched by its name alone is often on a single queue. Houses outside the schedules
/// ("Не залучено", never cut off) do not stand in the way: if the user's house is one of
/// them, the queue only warns about cuts that do not come. Without a street the house
/// number says nothing, and a town is never settled.
pub fn verdict(rows: &[AddrRow], street: &str, house: &str) -> Verdict {
    if rows.is_empty() {
        return Verdict::NotFound;
    }
    let by_street = !street.trim().is_empty();
    if !by_street && rows.len() > VILLAGE_ROWS {
        return Verdict::Ambiguous;
    }
    let house = if by_street { house } else { "" };
    let by_house: Vec<&AddrRow> = rows.iter().filter(|r| house_matches(&r.houses, house)).collect();
    let pool: Vec<&AddrRow> = if by_house.is_empty() { rows.iter().collect() } else { by_house };
    let mut scheduled = pool.iter().filter_map(|r| r.queue);
    let Some(first) = scheduled.next() else {
        return Verdict::NotInvolved;
    };
    if scheduled.all(|q| q == first) {
        return Verdict::Queue(first);
    }
    Verdict::Ambiguous
}

/// The rows of one queue in a search without a street.
#[derive(Debug, PartialEq, Eq)]
pub struct QueueGroup {
    pub queue: Option<usize>,
    /// Its first row: picking the group picks that row's queue.
    pub first: usize,
    pub rows: usize,
    /// Streets (with the place when the search found several places), in table order.
    pub places: Vec<String>,
}

/// Rows gathered by queue, the most common first: a village is mostly on one queue, with
/// a few streets on another.
pub fn by_queue(rows: &[AddrRow]) -> Vec<QueueGroup> {
    let several = rows.iter().any(|r| r.city != rows[0].city);
    let mut groups: Vec<QueueGroup> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        let place = match (several, r.street.is_empty()) {
            (_, true) => r.city.clone(),
            (true, false) => format!("{}, {}", r.city, r.street),
            (false, false) => r.street.clone(),
        };
        match groups.iter_mut().find(|g| g.queue == r.queue) {
            Some(g) => {
                g.rows += 1;
                if !g.places.contains(&place) {
                    g.places.push(place);
                }
            }
            None => groups.push(QueueGroup { queue: r.queue, first: i, rows: 1, places: vec![place] }),
        }
    }
    groups.sort_by(|a, b| b.rows.cmp(&a.rows).then(a.first.cmp(&b.first)));
    groups
}

/// Strips tags and decodes the common HTML entities; collapses whitespace.
pub fn html_text(s: &str) -> String {
    let mut plain = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                plain.push(' ');
            }
            _ if !in_tag => plain.push(c),
            _ => {}
        }
    }
    let mut out = String::with_capacity(plain.len());
    let mut rest = plain.as_str();
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest.find(';').filter(|&e| e <= 10);
        let Some(e) = end else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..e];
        let decoded = match ent {
            "nbsp" => Some(' '),
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "rsquo" | "lsquo" => Some('’'),
            "laquo" => Some('«'),
            "raquo" => Some('»'),
            "mdash" => Some('—'),
            "ndash" => Some('–'),
            "shy" => Some('\u{AD}'),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
            }
            _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match decoded {
            Some('\u{AD}') => {}
            Some(c) => out.push(c),
            None => out.push_str(&rest[..=e]),
        }
        rest = &rest[e + 1..];
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(street: &str, houses: &str, q: Option<usize>) -> AddrRow {
        AddrRow { city: "Луцьк".into(), street: street.into(), houses: houses.into(), queue: q }
    }

    #[test]
    fn house_matching() {
        assert!(house_matches("-Чернишевського, 11, 26, 26 Б, 26а, 30, 34", "26а"));
        assert!(house_matches("-Чернишевського, 11, 26, 26 Б, 26а, 30, 34", "26 б"));
        assert!(house_matches("1, 3", "буд. 3"));
        assert!(house_matches("13, 13  А, 13А", "13a"));
        assert!(!house_matches("13, 13  А, 13А", "1"));
        assert!(!house_matches("1, 3", ""));
    }

    #[test]
    fn verdicts() {
        let rows = vec![
            row("Шевченка", "-Чернишевського, 11, 26, 26 Б, 26а, 30, 34", Some(4)),
            row("Шевченка", "1, 3", Some(0)),
            row("Шевченка", "10, 2, 4, 5, 6", None),
            row("Шевченка", "12", Some(3)),
        ];
        let s = "Шевченка";
        assert_eq!(verdict(&rows, s, "26а"), Verdict::Queue(4));
        assert_eq!(verdict(&rows, s, "3"), Verdict::Queue(0));
        assert_eq!(verdict(&rows, s, "5"), Verdict::NotInvolved);
        assert_eq!(verdict(&rows, s, ""), Verdict::Ambiguous);
        assert_eq!(verdict(&rows, s, "999"), Verdict::Ambiguous);
        assert_eq!(verdict(&[], s, "1"), Verdict::NotFound);
        // Without a street a house number matches houses of every street: it is ignored.
        assert_eq!(verdict(&rows, "", "3"), Verdict::Ambiguous);
        let same = vec![row("Заводська", "1, 2", Some(4)), row("Заводська", "22", Some(4))];
        assert_eq!(verdict(&same, "Заводська", ""), Verdict::Queue(4));
        // A village by its name alone: different streets, one queue.
        let village = vec![row("Миру", "1, 2", Some(6)), row("Садова", "3", Some(6)), row("", "5", Some(6))];
        assert_eq!(verdict(&village, "", ""), Verdict::Queue(6));
        assert_eq!(verdict(&village, "", "3"), Verdict::Queue(6));
        // Houses outside the schedules do not stand in the way of the street's one queue.
        let mostly = vec![row("Центральна", "1, 2", Some(3)), row("Центральна", "59/А", None)];
        assert_eq!(verdict(&mostly, "Центральна", ""), Verdict::Queue(3));
        assert_eq!(verdict(&mostly, "Центральна", "59/а"), Verdict::NotInvolved);
        assert_eq!(verdict(&mostly, "", ""), Verdict::Queue(3));
        assert_eq!(verdict(&[row("Центральна", "59/А", None)], "", ""), Verdict::NotInvolved);
        // A town is never settled by its name alone, even when the rows so far agree.
        let town: Vec<AddrRow> = (0..=VILLAGE_ROWS).map(|i| row("Миру", &i.to_string(), Some(6))).collect();
        assert_eq!(verdict(&town, "", ""), Verdict::Ambiguous);
        assert_eq!(verdict(&town, "Миру", "7"), Verdict::Queue(6));
    }

    #[test]
    fn place_names() {
        assert_eq!(place_name("  Видричі "), "Видричі");
        assert_eq!(place_name("с. Видричі"), "Видричі");
        assert_eq!(place_name("с.Видричі"), "Видричі");
        assert_eq!(place_name("Село Видричі"), "Видричі");
        assert_eq!(place_name("смт Колки"), "Колки");
        assert_eq!(place_name("м. Луцьк"), "Луцьк");
        // Names that only start with the letters of a prefix stay whole.
        assert_eq!(place_name("Світязь"), "Світязь");
        assert_eq!(place_name("Мар’янівка"), "Мар’янівка");
        assert_eq!(place_name("Смідин"), "Смідин");
    }

    #[test]
    fn every_street_has_a_part() {
        for street in
            ["Миру", "Будівельників", "Енергетиків", "Лесі Українки", "Січових Стрільців", "Петлюри", "Юності"]
        {
            let lower = street.to_lowercase();
            assert!(STREET_PARTS.iter().any(|p| lower.contains(p)), "{street}");
        }
    }

    #[test]
    fn rows_merge_once_in_abc_order() {
        let mut rows = vec![row("Центральна", "1", Some(6)), row("Лісова", "2", Some(6))];
        merge_rows(&mut rows, vec![row("Лісова", "2", Some(6)), row("Іванова", "3", Some(6)), row("Ясна", "4", None)]);
        merge_rows(&mut rows, vec![row("Абрикосова", "5", Some(6)), row("Ґанкова", "6", Some(6))]);
        sort_rows(&mut rows);
        let streets: Vec<&str> = rows.iter().map(|r| r.street.as_str()).collect();
        assert_eq!(streets, ["Абрикосова", "Ґанкова", "Іванова", "Лісова", "Центральна", "Ясна"]);
    }

    #[test]
    fn a_village_on_two_queues() {
        let mut rows = vec![
            row("Миру", "1, 2", Some(6)),
            row("Садова", "3", Some(9)),
            row("Миру", "4", Some(6)),
            row("Лісова", "1", Some(6)),
        ];
        let g = by_queue(&rows);
        assert_eq!(g.len(), 2);
        assert_eq!((g[0].queue, g[0].first, g[0].rows, g[0].places.join(", ")), (Some(6), 0, 3, "Миру, Лісова".into()));
        assert_eq!((g[1].queue, g[1].first, g[1].places.join(", ")), (Some(9), 1, "Садова".into()));
        // Several places found: each street says where it is.
        rows[1].city = "Боголюби".into();
        assert_eq!(by_queue(&rows)[1].places, ["Боголюби, Садова"]);
    }

    #[test]
    fn html_entities() {
        assert_eq!(html_text("<b>Пере&shy;рви</b>&nbsp;у&#8209;ЦОК &amp; &laquo;ВОЕ&raquo;"), "Перерви у‑ЦОК & «ВОЕ»");
    }
}
