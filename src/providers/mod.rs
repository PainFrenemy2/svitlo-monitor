//! Data providers: one per regional grid operator (обленерго).
//!
//! Adding a region = implementing [`Provider`] and flipping `supported` in [`REGIONS`].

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
    r("lviv", "Львівська область", "Львівщина", "Львівобленерго", false),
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
        _ => None,
    }
}

/// Official page with the schedule.
pub fn site_url(region_id: &str) -> &'static str {
    match region_id {
        "volyn" => volyn::SITE,
        _ => "https://www.ukrenergo.energy/",
    }
}

/// Official page where a person can look up their queue by address.
pub fn lookup_url(region_id: &str) -> &'static str {
    match region_id {
        "volyn" => volyn::LOOKUP,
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

pub fn verdict(rows: &[AddrRow], house: &str) -> Verdict {
    if rows.is_empty() {
        return Verdict::NotFound;
    }
    let by_house: Vec<&AddrRow> = rows.iter().filter(|r| house_matches(&r.houses, house)).collect();
    let pool: Vec<&AddrRow> = if by_house.is_empty() { rows.iter().collect() } else { by_house };
    let first = pool[0].queue;
    let streets_agree = pool.iter().all(|r| r.street == pool[0].street && r.city == pool[0].city);
    if pool.iter().all(|r| r.queue == first) && (streets_agree || !house.trim().is_empty()) {
        return match first {
            Some(q) => Verdict::Queue(q),
            None => Verdict::NotInvolved,
        };
    }
    Verdict::Ambiguous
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
        assert_eq!(verdict(&rows, "26а"), Verdict::Queue(4));
        assert_eq!(verdict(&rows, "3"), Verdict::Queue(0));
        assert_eq!(verdict(&rows, "5"), Verdict::NotInvolved);
        assert_eq!(verdict(&rows, ""), Verdict::Ambiguous);
        assert_eq!(verdict(&rows, "999"), Verdict::Ambiguous);
        assert_eq!(verdict(&[], "1"), Verdict::NotFound);
        let same = vec![row("Заводська", "1, 2", Some(4)), row("Заводська", "22", Some(4))];
        assert_eq!(verdict(&same, ""), Verdict::Queue(4));
    }

    #[test]
    fn html_entities() {
        assert_eq!(html_text("<b>Пере&shy;рви</b>&nbsp;у&#8209;ЦОК &amp; &laquo;ВОЕ&raquo;"), "Перерви у‑ЦОК & «ВОЕ»");
    }
}
