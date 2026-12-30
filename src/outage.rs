use crate::fmt;
use crate::kyiv::{Date, Now};
use crate::providers::{abc_key, house_matches, same_name};

const EARLY_MIN: i64 = 5;
const STALE_MIN: i64 = 6 * 60;
const FRESH_SECS: i64 = 100 * 60;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Cause {
    Other,
    Planned,
    Likely,
    Grid,
    Emergency,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    House,
    Street,
    Place,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Outage(Cause),
    Schedule,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Row {
    pub city: String,
    pub street: String,
    pub houses: String,
    pub kind: Kind,
    pub since: Option<i64>,
    pub until: Option<i64>,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Address {
    pub city: String,
    pub street: String,
    pub house: String,
    pub queue: Option<usize>,
}

impl Address {
    pub fn whole_place(&self) -> bool {
        self.street.is_empty()
    }

    pub fn same_street(&self, other: &Address) -> bool {
        self.city == other.city && self.street == other.street && self.queue == other.queue
    }

    pub fn holds(&self, names: &[(String, String)], city: &str, street: &str) -> bool {
        let same = |c: &str, s: &str| same_name(c, city) && (self.whole_place() || same_name(s, street));
        if names.is_empty() { same(&self.city, &self.street) } else { names.iter().any(|(c, s)| same(c, s)) }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Outage {
    pub cause: Cause,
    pub scope: Scope,
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub city: String,
    pub places: Vec<String>,
    pub queue: Option<usize>,
    pub checked: i64,
}

impl Outage {
    pub fn sure(&self) -> bool {
        self.scope == Scope::House && self.cause != Cause::Likely
    }

    pub fn covers(&self, q: usize, queues: &[usize]) -> bool {
        self.sure() && (self.queue == Some(q) || (self.queue.is_none() && queues.len() == 1))
    }

    pub fn fresh(&self, now: &Now) -> bool {
        now.unix - self.checked < FRESH_SECS
    }

    pub fn promised(&self, now: &Now) -> Option<i64> {
        self.until.filter(|&u| u > now.abs_min())
    }

    pub fn title(&self) -> String {
        if self.scope == Scope::House {
            return match self.cause {
                Cause::Emergency => "Аварійне відключення",
                Cause::Grid => "Екстрене відключення",
                Cause::Likely => "Можлива аварія",
                Cause::Planned => "Планове відключення",
                Cause::Other => "Відключення світла",
            }
            .into();
        }
        let what = match self.cause {
            Cause::Emergency => "Аварія",
            Cause::Likely => "Можлива аварія",
            Cause::Planned => "Ремонт",
            Cause::Grid | Cause::Other => "Відключення",
        };
        match self.scope {
            Scope::Place => format!("{what}: {}", self.city),
            _ => format!("{what} на вашій вулиці"),
        }
    }

    pub fn returns(&self, now: &Now) -> String {
        match (self.promised(now), self.until) {
            (Some(u), _) => format!("світло обіцяють {}", fmt::at(u, now.date)),
            (None, Some(_)) => "час повернення уточнюють".into(),
            (None, None) => "час повернення невідомий".into(),
        }
    }

    pub fn affected(&self, most: usize) -> Option<String> {
        let n = self.places.len();
        match self.scope {
            Scope::House => None,
            _ if n == 0 => None,
            Scope::Street if n <= most => Some(format!("буд. {}", self.places.join(", "))),
            Scope::Street => Some(fmt::count(n, "будинок", "будинки", "будинків")),
            Scope::Place if n <= most => Some(self.places.join(", ")),
            Scope::Place => Some(fmt::count(n, "вулиця", "вулиці", "вулиць")),
        }
    }

    pub fn short(&self, now: &Now) -> String {
        let what = match self.cause {
            Cause::Emergency => "аварія",
            Cause::Likely => "можлива аварія",
            Cause::Planned => "ремонт",
            Cause::Grid | Cause::Other => "без світла",
        };
        let place = if self.scope == Scope::Street { " на вулиці" } else { "" };
        match self.promised(now) {
            Some(u) => format!("{what}{place} до {}", fmt::until(u, now.date)),
            None => format!("{what}{place}"),
        }
    }
}

pub fn at_address(rows: &[Row], a: &Address, names: &[(String, String)], now: &Now) -> Option<Outage> {
    let min = now.abs_min();
    let by_house = !a.whole_place() && !a.house.trim().is_empty();
    let hits: Vec<(&Row, Cause)> = rows
        .iter()
        .filter(|r| a.holds(names, &r.city, &r.street))
        .filter(|r| r.since.is_none_or(|s| s <= min + EARLY_MIN) && r.until.is_none_or(|u| u > min - STALE_MIN))
        .filter(|r| !by_house || house_matches(&r.houses, &a.house))
        .filter_map(|r| match r.kind {
            Kind::Outage(cause) => Some((r, cause)),
            Kind::Schedule => None,
        })
        .collect();
    let cause = hits.iter().map(|&(_, c)| c).max()?;
    let hits: Vec<&Row> = hits.into_iter().filter(|&(_, c)| c == cause).map(|(r, _)| r).collect();
    let (scope, places) = match (by_house, a.whole_place()) {
        (true, _) => (Scope::House, Vec::new()),
        (_, true) => (Scope::Place, sorted(hits.iter().map(|r| r.street.as_str()))),
        _ => (Scope::Street, sorted(hits.iter().flat_map(|r| r.houses.split(',')))),
    };
    Some(Outage {
        cause,
        scope,
        since: hits.iter().filter_map(|r| r.since).min(),
        until: hits.iter().filter_map(|r| r.until).max(),
        city: hits[0].city.clone(),
        places,
        queue: a.queue,
        checked: now.unix,
    })
}

fn sorted<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for n in names.map(str::trim).filter(|n| !matches!(*n, "" | "<>")) {
        if !out.iter().any(|o| same_name(o, n)) {
            out.push(n.to_string());
        }
    }
    out.sort_by_cached_key(|n| {
        let digits: String = n.chars().take_while(char::is_ascii_digit).collect();
        (digits.parse::<u32>().unwrap_or(u32::MAX), abc_key(n))
    });
    out
}

pub fn minute(date: Date, hh: u32, mm: u32) -> i64 {
    date.days() * 1440 + (hh * 60 + mm) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: Date = Date::new(2026, 12, 30);

    fn row(street: &str, houses: &str, kind: Kind, from: u32, to: u32) -> Row {
        Row {
            city: "Луцьк".into(),
            street: street.into(),
            houses: houses.into(),
            kind,
            since: Some(minute(DAY, from, 10)),
            until: Some(minute(DAY, to, 0)),
        }
    }

    fn at(street: &str, house: &str) -> Address {
        Address { city: "Луцьк".into(), street: street.into(), house: house.into(), queue: Some(8) }
    }

    fn rows() -> Vec<Row> {
        vec![
            row("Івана Франка", "10, 1, 3а, <>", Kind::Outage(Cause::Emergency), 10, 16),
            row("Івана Франка", "21", Kind::Outage(Cause::Planned), 9, 17),
            row("Івана Франка", "30, 32", Kind::Schedule, 9, 13),
            row("Шевченка", "5", Kind::Outage(Cause::Emergency), 10, 18),
        ]
    }

    #[test]
    fn a_house_on_the_list_is_certain() {
        let now = Now::at(DAY, 12, 0);
        let o = at_address(&rows(), &at("Івана Франка", "3А"), &[], &now).unwrap();
        assert!(o.sure() && o.covers(8, &[4, 8]) && !o.covers(4, &[4, 8]));
        assert_eq!((o.title().as_str(), o.returns(&now).as_str()), ("Аварійне відключення", "світло обіцяють о 16:00"));
        assert_eq!(o.short(&now), "аварія до 16:00");
        let o = at_address(&rows(), &at("Івана Франка", "21"), &[], &now).unwrap();
        assert_eq!((o.title().as_str(), o.short(&now).as_str()), ("Планове відключення", "ремонт до 17:00"));
        assert_eq!(at_address(&rows(), &at("Івана Франка", "7"), &[], &now), None);
        assert_eq!(at_address(&rows(), &at("Івана Франка", "30"), &[], &now), None);
    }

    #[test]
    fn a_street_without_a_house_is_a_hint() {
        let now = Now::at(DAY, 12, 0);
        let o = at_address(&rows(), &at("івана франка", ""), &[], &now).unwrap();
        assert!(!o.sure() && !o.covers(8, &[8]));
        assert_eq!(o.title(), "Аварія на вашій вулиці");
        assert_eq!(o.places, ["1", "3а", "10"]);
        assert_eq!(o.affected(3).unwrap(), "буд. 1, 3а, 10");
        assert_eq!(o.affected(2).unwrap(), "3 будинки");
        assert_eq!(o.short(&now), "аварія на вулиці до 16:00");
    }

    #[test]
    fn a_village_names_its_streets() {
        let now = Now::at(DAY, 12, 0);
        let o = at_address(&rows(), &at("", ""), &[], &now).unwrap();
        assert_eq!((o.scope, o.title().as_str()), (Scope::Place, "Аварія: Луцьк"));
        assert_eq!(o.affected(3).unwrap(), "Івана Франка, Шевченка");
        assert_eq!(o.until, Some(minute(DAY, 18, 0)));
    }

    #[test]
    fn a_missed_promise_and_old_rows() {
        let a = at("Івана Франка", "1");
        let late = Now::at(DAY, 17, 30);
        let o = at_address(&rows(), &a, &[], &late).unwrap();
        assert_eq!((o.returns(&late).as_str(), o.short(&late).as_str()), ("час повернення уточнюють", "аварія"));
        assert_eq!(at_address(&rows(), &a, &[], &Now::at(DAY, 23, 0)), None);
        assert_eq!(at_address(&rows(), &a, &[], &Now::at(DAY, 9, 0)), None);
    }

    #[test]
    fn full_street_names_come_from_the_lookup() {
        let now = Now::at(DAY, 12, 0);
        let a = at("Франка", "1");
        assert_eq!(at_address(&rows(), &a, &[], &now), None);
        let names = [("Луцьк".to_string(), "Івана Франка".to_string())];
        assert!(at_address(&rows(), &a, &names, &now).is_some());
    }
}
