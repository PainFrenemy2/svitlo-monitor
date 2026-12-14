//! Decides when to notify: before an outage, when it starts, when power should return,
//! and when the operator changes the schedule. Pure logic, driven by the app's ticks.

use crate::config::Config;
use crate::fmt;
use crate::kyiv::{Date, Now};
use crate::schedule::{Plan, Power, QUEUES, intervals, status};
use crate::tray::IconState;

#[derive(Debug, Clone, PartialEq)]
pub struct Toast {
    pub title: String,
    pub body: String,
    pub icon: IconState,
}

/// Queue and per-day masks the change toasts compare against.
type Baseline = (usize, Vec<(Date, Option<u64>)>);

#[derive(Default)]
pub struct Notifier {
    /// Power state and its start at the previous tick.
    last: Option<(usize, Power)>,
    /// Start of the outage we already warned about.
    warned: Option<i64>,
    /// The user's masks as of the previous schedule update.
    baseline: Option<Baseline>,
}

/// A transition counts only if it happened within the last few minutes, so waking the PC
/// from sleep in the middle of an outage does not report a stale "outage started".
const FRESH_MIN: i64 = 3;

fn day_summary(q: usize, mask: u64) -> String {
    let iv = intervals(mask);
    if iv.is_empty() {
        format!("Черга {}: відключень не заплановано", QUEUES[q])
    } else {
        format!("Черга {}: {}", QUEUES[q], fmt::intervals(&iv))
    }
}

impl Notifier {
    /// Forget history (queue changed): the next calls only set a new baseline.
    pub fn reset(&mut self) {
        *self = Notifier::default();
    }

    pub fn tick(&mut self, plan: &Plan, cfg: &Config, now: &Now) -> Vec<Toast> {
        let mut out = Vec::new();
        let Some(q) = cfg.queue else {
            self.last = None;
            return out;
        };
        let st = status(plan, q, now);
        let now_min = now.abs_min();

        if cfg.warn
            && st.power == Power::On
            && let Some((start, end)) = st.next_off
        {
            let secs = start * 60 - now.abs_sec();
            if secs > 0 && secs <= cfg.warn_min as i64 * 60 && self.warned != Some(start) {
                self.warned = Some(start);
                let mins = (secs + 59) / 60;
                let body = match end {
                    Some(e) => format!(
                        "Черга {} · {}–{} ({})",
                        QUEUES[q],
                        fmt::when(start, now.date),
                        fmt::when(e, now.date),
                        fmt::span((e - start) as u32)
                    ),
                    None => format!("Черга {} · з {}", QUEUES[q], fmt::when(start, now.date)),
                };
                out.push(Toast {
                    title: format!("Через {} вимкнуть світло", fmt::countdown_min(mins)),
                    body,
                    icon: IconState::Soon { min: mins as u32, alert: false },
                });
            }
        }

        if let Some((lq, prev)) = self.last
            && lq == q
            && prev != st.power
            && st.since.is_some_and(|s| now_min - s < FRESH_MIN)
        {
            match (prev, st.power) {
                (Power::On, Power::Off) if cfg.warn => {
                    let body = match (st.until, st.until_known) {
                        (Some(u), true) => format!("Світло має повернутися о {}", fmt::when(u, now.date)),
                        _ => "Час повернення ще невідомий — стежте за графіком".to_string(),
                    };
                    out.push(Toast {
                        title: "Вимкнення світла за графіком".into(), body, icon: IconState::Off
                    });
                }
                (Power::Off, Power::On) if cfg.notify_return => {
                    let body = match st.next_off {
                        Some((s, _)) => format!("Наступне вимкнення — {}", fmt::when(s, now.date)),
                        None => "Наступних вимкнень у графіку немає".to_string(),
                    };
                    out.push(Toast {
                        title: "Світло має повернутися".into(), body, icon: IconState::On
                    });
                }
                _ => {}
            }
        }
        self.last = Some((q, st.power));
        out
    }

    /// Call after every schedule update; reports changes of the user's own queue.
    pub fn plan_updated(&mut self, plan: &Plan, cfg: &Config, now: &Now) -> Vec<Toast> {
        let mut out = Vec::new();
        let Some(q) = cfg.queue else {
            self.baseline = None;
            return out;
        };
        let (today, tomorrow) = (now.date, now.date.add_days(1));
        let cur = vec![(today, plan.mask(today, q)), (tomorrow, plan.mask(tomorrow, q))];
        if let Some((bq, base)) = &self.baseline
            && *bq == q
            && cfg.notify_changes
        {
            let before = |d: Date| base.iter().find(|(x, _)| *x == d).and_then(|(_, m)| *m);
            if let (Some(old), Some(new)) = (before(today), plan.mask(today, q))
                && old != new
            {
                out.push(Toast {
                    title: "Графік на сьогодні змінився".into(),
                    body: day_summary(q, new),
                    icon: IconState::On,
                });
            }
            match (before(tomorrow), plan.mask(tomorrow, q)) {
                (None, Some(new)) => out.push(Toast {
                    title: format!("Графік на завтра, {}", fmt::day_month(tomorrow)),
                    body: day_summary(q, new),
                    icon: IconState::On,
                }),
                (Some(old), Some(new)) if old != new => out.push(Toast {
                    title: "Графік на завтра змінився".into(),
                    body: day_summary(q, new),
                    icon: IconState::On,
                }),
                _ => {}
            }
        }
        self.baseline = Some((q, cur));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedule::DayPlan;

    fn cfg() -> Config {
        Config { queue: Some(4), ..Config::default() }
    }

    fn plan(d: Date, m: u64, tomorrow: Option<u64>) -> Plan {
        let mut days = vec![DayPlan { date: d, off: vec![m; 12] }];
        if let Some(t) = tomorrow {
            days.push(DayPlan { date: d.add_days(1), off: vec![t; 12] });
        }
        Plan { days, ..Default::default() }
    }

    #[test]
    fn warns_once_then_reports_start_and_return() {
        let d = Date::new(2026, 12, 14);
        let p = plan(d, 0b111 << 37, None); // 18:30–20:00
        let mut n = Notifier::default();
        assert!(n.tick(&p, &cfg(), &Now::at(d, 17, 0)).is_empty());
        let t = n.tick(&p, &cfg(), &Now::at(d, 18, 5));
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].title, "Через 25 хв вимкнуть світло");
        assert_eq!(t[0].body, "Черга 3.1 · 18:30–20:00 (1,5 год)");
        assert!(n.tick(&p, &cfg(), &Now::at(d, 18, 10)).is_empty());
        let t = n.tick(&p, &cfg(), &Now::at(d, 18, 30));
        assert_eq!(t[0].title, "Вимкнення світла за графіком");
        assert!(n.tick(&p, &cfg(), &Now::at(d, 19, 0)).is_empty());
        let t = n.tick(&p, &cfg(), &Now::at(d, 20, 1));
        assert_eq!(t[0].title, "Світло має повернутися");
    }

    #[test]
    fn stale_transitions_are_silent() {
        let d = Date::new(2026, 12, 14);
        let p = plan(d, 0b111 << 37, None);
        let mut n = Notifier::default();
        n.tick(&p, &cfg(), &Now::at(d, 17, 0));
        // Woke from sleep at 19:10, deep inside the outage.
        assert!(n.tick(&p, &cfg(), &Now::at(d, 19, 10)).is_empty());
    }

    #[test]
    fn reports_schedule_changes() {
        let d = Date::new(2026, 12, 14);
        let now = Now::at(d, 12, 0);
        let mut n = Notifier::default();
        assert!(n.plan_updated(&plan(d, 1 << 30, None), &cfg(), &now).is_empty());
        assert!(n.plan_updated(&plan(d, 1 << 30, None), &cfg(), &now).is_empty());
        let t = n.plan_updated(&plan(d, 1 << 31, Some(0)), &cfg(), &now);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].title, "Графік на сьогодні змінився");
        assert_eq!(t[0].body, "Черга 3.1: 15:30–16:00");
        assert_eq!(t[1].title, "Графік на завтра, 15 грудня");
        assert_eq!(t[1].body, "Черга 3.1: відключень не заплановано");
    }
}
