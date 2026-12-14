//! Outage schedule model: per day, per queue, 48 half-hour slots as a bit mask.

use crate::kyiv::{Date, Now};

pub const SLOTS: usize = 48;
pub const SLOT_MIN: u32 = 30;
const ALL: u64 = (1u64 << SLOTS) - 1;

/// Queue (черга.підчерга) labels in table order.
pub const QUEUES: [&str; 12] = ["1.1", "1.2", "2.1", "2.2", "3.1", "3.2", "4.1", "4.2", "5.1", "5.2", "6.1", "6.2"];

pub fn queue_index(name: &str) -> Option<usize> {
    let name = name.trim().replace(',', ".");
    QUEUES.iter().position(|q| *q == name)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayPlan {
    pub date: Date,
    /// One mask per queue; bit `i` set = no power during slot `i`.
    pub off: Vec<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub days: Vec<DayPlan>,
    /// When the provider last published the schedule (Kyiv date, minute of day).
    pub published: Option<(Date, u32)>,
    /// Free-form message from the grid operator (emergency orders etc.).
    pub notice: Option<String>,
}

impl Plan {
    pub fn day(&self, d: Date) -> Option<&DayPlan> {
        self.days.iter().find(|x| x.date == d)
    }

    pub fn mask(&self, d: Date, q: usize) -> Option<u64> {
        self.day(d).and_then(|x| x.off.get(q)).map(|m| m & ALL)
    }

    /// Drops days that can no longer matter (anything before yesterday).
    pub fn prune(&mut self, today: Date) {
        let keep_from = today.add_days(-1);
        self.days.retain(|d| d.date >= keep_from);
    }

    /// Takes a fresh answer from the provider. For today and later the provider is
    /// authoritative (a withdrawn day disappears); older days are kept for context.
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

/// Outage intervals of one day as `[start, end)` minutes.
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
    /// Wall-clock minute (`days*1440 + min`) when the current state began, if known.
    pub since: Option<i64>,
    /// When the current state ends; `None` if it lasts past the known data.
    pub until: Option<i64>,
    /// Whether the schedule is known right after `until`.
    pub until_known: bool,
    /// While powered: start of the next outage and its end (if known).
    pub next_off: Option<(i64, Option<i64>)>,
}

/// Schedule-based power state of queue `q` at `now`, looking from yesterday to tomorrow.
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

        // After the last outage of the day the next one is tomorrow at 08:30.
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
    fn merge_replaces_future_keeps_past() {
        let d = Date::new(2026, 12, 14);
        let old = plan(&[(d.add_days(-1), 1), (d, 2), (d.add_days(1), 3)]);
        let fresh = vec![DayPlan { date: d, off: vec![5; 12] }];
        let merged = old.merge(fresh, d);
        assert_eq!(merged.iter().map(|x| (x.date, x.off[0])).collect::<Vec<_>>(), vec![(d.add_days(-1), 1), (d, 5)]);
    }
}
