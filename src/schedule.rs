use crate::kyiv::{Date, Now};
use crate::outage::Outage;

pub const SLOTS: usize = 48;
pub const SLOT_MIN: u32 = 30;
const ALL: u64 = (1u64 << SLOTS) - 1;

pub const QUEUES: [&str; 12] = ["1.1", "1.2", "2.1", "2.2", "3.1", "3.2", "4.1", "4.2", "5.1", "5.2", "6.1", "6.2"];

pub fn queue_index(name: &str) -> Option<usize> {
    let name = name.trim().replace(',', ".");
    QUEUES.iter().position(|q| *q == name)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayPlan {
    pub date: Date,
    pub off: Vec<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exempt {
    pub date: Date,
    pub queue: usize,
    pub mask: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub days: Vec<DayPlan>,
    pub published: Option<(Date, u32)>,
    pub notice: Option<String>,
    pub site_notice: Option<String>,
    pub exempt: Vec<Exempt>,
    pub outage: Option<Outage>,
    pub heard: Vec<u64>,
}

impl Plan {
    pub fn day(&self, d: Date) -> Option<&DayPlan> {
        self.days.iter().find(|x| x.date == d)
    }

    pub fn known_from(&self, today: Date) -> bool {
        self.days.iter().any(|d| d.date >= today)
    }

    pub fn table(&self, d: Date, q: usize) -> Option<u64> {
        self.day(d).and_then(|x| x.off.get(q)).map(|m| m & ALL)
    }

    pub fn exempt(&self, d: Date, q: usize) -> bool {
        self.table(d, q).is_some_and(|mask| mask != 0 && self.exempt.contains(&Exempt { date: d, queue: q, mask }))
    }

    pub fn mask(&self, d: Date, q: usize) -> Option<u64> {
        if self.exempt(d, q) { Some(0) } else { self.table(d, q) }
    }

    pub fn judge(&mut self, day: Exempt, applies: bool) -> bool {
        let known = self.exempt.contains(&day);
        if known != applies {
            return false;
        }
        self.exempt.retain(|e| (e.date, e.queue) != (day.date, day.queue));
        if !applies {
            self.exempt.push(day);
        }
        true
    }

    pub fn news(&mut self) -> Vec<String> {
        const KEEP: usize = 6;
        let hash = |text: &str| {
            text.bytes().fold(0xcbf2_9ce4_8422_2325, |h: u64, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3))
        };
        let mut fresh = Vec::new();
        for text in [&self.notice, &self.site_notice].into_iter().flatten() {
            let id = hash(text);
            let known = self.heard.len();
            self.heard.retain(|&h| h != id);
            if self.heard.len() == known {
                fresh.push(text.clone());
            }
            self.heard.push(id);
        }
        self.heard.drain(..self.heard.len().saturating_sub(KEEP));
        fresh
    }

    pub fn prune(&mut self, today: Date) {
        let keep_from = today.add_days(-1);
        self.days.retain(|d| d.date >= keep_from);
        self.exempt.retain(|e| e.date >= keep_from);
    }

    pub fn merge(&self, fresh: Vec<DayPlan>, today: Date) -> Vec<DayPlan> {
        let mut days: Vec<DayPlan> = self.days.iter().filter(|d| d.date < today).cloned().collect();
        for d in fresh {
            days.retain(|x| x.date != d.date);
            days.push(d);
        }
        days.sort_by_key(|d| d.date);
        days
    }
}

pub fn intervals(mask: u64) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut s = 0;
    while s < SLOTS {
        if mask >> s & 1 == 1 {
            let start = s;
            while s < SLOTS && mask >> s & 1 == 1 {
                s += 1;
            }
            out.push((start as u32 * SLOT_MIN, s as u32 * SLOT_MIN));
        } else {
            s += 1;
        }
    }
    out
}

pub fn off_minutes(mask: u64) -> u32 {
    (mask & ALL).count_ones() * SLOT_MIN
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Power {
    On,
    Off,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub power: Power,
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub until_known: bool,
    pub next_off: Option<(i64, Option<i64>)>,
}

pub fn status(plan: &Plan, q: usize, now: &Now) -> Status {
    let first = now.date.add_days(-1);
    let base = first.days() * 1440;
    let n = SLOTS * 3;
    let mut st = Vec::with_capacity(n);
    for di in 0..3 {
        let mask = plan.mask(first.add_days(di), q);
        for s in 0..SLOTS {
            st.push(match mask {
                Some(m) if m >> s & 1 == 1 => Power::Off,
                Some(_) => Power::On,
                None => Power::Unknown,
            });
        }
    }
    let at = |i: usize| base + i as i64 * SLOT_MIN as i64;
    let cur = ((now.abs_min() - base) / SLOT_MIN as i64).clamp(0, n as i64 - 1) as usize;
    let power = st[cur];
    if power == Power::Unknown {
        return Status { power, since: None, until: None, until_known: false, next_off: None };
    }
    let mut b = cur;
    while b > 0 && st[b - 1] == power {
        b -= 1;
    }
    let mut e = cur + 1;
    while e < n && st[e] == power {
        e += 1;
    }
    let since = (b > 0 && st[b - 1] != Power::Unknown).then(|| at(b));
    let (until, until_known) = if e >= n { (None, false) } else { (Some(at(e)), st[e] != Power::Unknown) };
    let mut next_off = None;
    if power == Power::On && e < n && st[e] == Power::Off {
        let mut j = e;
        while j < n && st[j] == Power::Off {
            j += 1;
        }
        let end = (j < n && st[j] != Power::Unknown).then(|| at(j));
        next_off = Some((at(e), end));
    }
    Status { power, since, until, until_known, next_off }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(ranges: &[(usize, usize)]) -> u64 {
        let mut m = 0;
        for &(a, b) in ranges {
            for s in a..=b {
                m |= 1 << s;
            }
        }
        m
    }

    fn plan(days: &[(Date, u64)]) -> Plan {
        Plan { days: days.iter().map(|&(date, m)| DayPlan { date, off: vec![m; 12] }).collect(), ..Default::default() }
    }

    #[test]
    fn intervals_merge_slots() {
        let m = bits(&[(23, 29), (37, 43)]);
        assert_eq!(intervals(m), vec![(690, 900), (1110, 1320)]);
        assert_eq!(off_minutes(m), 420);
        assert_eq!(intervals(0), vec![]);
        assert_eq!(intervals(bits(&[(45, 47)])), vec![(1350, 1440)]);
    }

    #[test]
    fn status_before_and_during_outage() {
        let d = Date::new(2026, 12, 14);
        let p = plan(&[(d, bits(&[(23, 29), (37, 43)])), (d.add_days(1), bits(&[(17, 23)]))]);
        let base = d.days() * 1440;

        let s = status(&p, 4, &Now::at(d, 18, 4));
        assert_eq!(s.power, Power::On);
        assert_eq!(s.since, Some(base + 900));
        assert_eq!(s.until, Some(base + 1110));
        assert_eq!(s.next_off, Some((base + 1110, Some(base + 1320))));

        let s = status(&p, 4, &Now::at(d, 19, 10));
        assert_eq!(s.power, Power::Off);
        assert_eq!((s.since, s.until, s.until_known), (Some(base + 1110), Some(base + 1320), true));

        let s = status(&p, 4, &Now::at(d, 23, 0));
        assert_eq!(s.power, Power::On);
        assert_eq!(s.next_off, Some((base + 1440 + 510, Some(base + 1440 + 720))));
    }

    #[test]
    fn status_with_unknown_tomorrow() {
        let d = Date::new(2026, 12, 14);
        let p = plan(&[(d, bits(&[(45, 47)]))]);
        let s = status(&p, 0, &Now::at(d, 23, 10));
        assert_eq!(s.power, Power::Off);
        assert_eq!(s.until, Some(d.add_days(1).days() * 1440));
        assert!(!s.until_known);

        let s = status(&p, 0, &Now::at(d, 12, 0));
        assert_eq!(s.next_off.map(|x| x.1), Some(None));

        let s = status(&plan(&[]), 0, &Now::at(d, 12, 0));
        assert_eq!(s.power, Power::Unknown);
    }

    #[test]
    fn a_table_that_does_not_apply_here() {
        let d = Date::new(2026, 12, 29);
        let evening = bits(&[(34, 40)]);
        let mut p = plan(&[(d, evening)]);
        let here = Exempt { date: d, queue: 8, mask: evening };
        let noon = Now::at(d, 12, 0);
        assert!(p.judge(here, false));
        assert!(!p.judge(here, false));
        assert_eq!((p.mask(d, 8), p.table(d, 8), p.mask(d, 7)), (Some(0), Some(evening), Some(evening)));
        assert_eq!((status(&p, 8, &noon).next_off, status(&p, 8, &noon).power), (None, Power::On));

        p.days[0].off[8] = bits(&[(36, 42)]);
        assert_eq!(p.mask(d, 8), Some(bits(&[(36, 42)])));
        p.days[0].off[8] = evening;
        assert!(p.judge(here, true));
        assert_eq!(p.mask(d, 8), Some(evening));
        assert!(!p.judge(here, true));

        p.judge(here, false);
        p.prune(d.add_days(2));
        assert!(p.exempt.is_empty() && !p.known_from(d));
    }

    #[test]
    fn a_notice_is_news_once() {
        let mut p = Plan { notice: Some("Застосовано ГАВ".into()), ..Default::default() };
        assert_eq!(p.news(), ["Застосовано ГАВ"]);
        p.site_notice = p.notice.clone();
        assert!(p.news().is_empty());
        p.notice = None;
        p.site_notice = Some("Графіки скасовано".into());
        assert_eq!(p.news(), ["Графіки скасовано"]);
        for i in 0..9 {
            p.notice = Some(format!("Оголошення {i}"));
            assert_eq!(p.news().len(), 1);
        }
        assert_eq!(p.heard.len(), 6);
    }

    #[test]
    fn merge_replaces_future_keeps_past() {
        let d = Date::new(2026, 12, 14);
        let old = plan(&[(d.add_days(-1), 1), (d, 2), (d.add_days(1), 3)]);
        let fresh = vec![DayPlan { date: d, off: vec![5; 12] }];
        let merged = old.merge(fresh, d);
        assert_eq!(merged.iter().map(|x| (x.date, x.off[0])).collect::<Vec<_>>(), vec![(d.add_days(-1), 1), (d, 5)]);
    }
}
