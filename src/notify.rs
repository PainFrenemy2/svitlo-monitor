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
    /// Opened by a click on the notification instead of the panel.
    pub url: Option<&'static str>,
}

/// Masks of the watched queues for today and tomorrow, as of the previous update.
type Baseline = Vec<(usize, Date, Option<u64>)>;

#[derive(Default)]
pub struct Notifier {
    /// Power state of each watched queue at the previous tick.
    last: Vec<(usize, Power)>,
    /// Outages already warned about: (queue, start).
    warned: Vec<(usize, i64)>,
    /// What the change notifications compare against.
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

fn summaries(list: &[(usize, u64)]) -> String {
    list.iter().map(|&(q, m)| day_summary(q, m)).collect::<Vec<_>>().join("\n")
}

impl Notifier {
    /// The watched queues changed: the next schedule update only sets a new baseline.
    /// (Warnings already shown are remembered, so they are not repeated.)
    pub fn reset(&mut self) {
        self.baseline = None;
    }

    pub fn tick(&mut self, plan: &Plan, cfg: &Config, now: &Now) -> Vec<Toast> {
        let mut out = Vec::new();
        let multi = cfg.queues.len() > 1;
        // With several queues the title says which one, so toasts are told apart at a glance.
        let titled = |q: usize, t: &str| if multi { format!("Черга {} · {t}", QUEUES[q]) } else { t.to_string() };
        let now_min = now.abs_min();
        let mut last = Vec::with_capacity(cfg.queues.len());
        for &q in &cfg.queues {
            let st = status(plan, q, now);
            if cfg.warn
                && st.power == Power::On
                && let Some((start, end)) = st.next_off
            {
                let secs = start * 60 - now.abs_sec();
                if secs > 0 && secs <= cfg.warn_min as i64 * 60 && !self.warned.contains(&(q, start)) {
                    self.warned.retain(|&(wq, _)| wq != q);
                    self.warned.push((q, start));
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
                        title: titled(q, &format!("Через {} вимкнуть світло", fmt::countdown_min(mins))),
                        body,
                        icon: IconState::Soon { min: mins as u32, alert: false },
                        url: None,
                    });
                }
            }

            let prev = self.last.iter().find(|(lq, _)| *lq == q).map(|&(_, p)| p);
            if let Some(prev) = prev
                && prev != st.power
                && st.since.is_some_and(|s| now_min - s < FRESH_MIN)
            {
                match (prev, st.power) {
                    (Power::On, Power::Off) if cfg.warn => {
                        let body = match (st.until, st.until_known) {
                            (Some(u), true) => {
                                format!("Черга {} · світло має повернутися о {}", QUEUES[q], fmt::when(u, now.date))
                            }
                            _ => format!("Черга {} · час повернення ще невідомий", QUEUES[q]),
                        };
                        out.push(Toast {
                            title: titled(q, "Вимкнення світла за графіком"),
                            body,
                            icon: IconState::Off,
                            url: None,
                        });
                    }
                    (Power::Off, Power::On) if cfg.notify_return => {
                        let body = match st.next_off {
                            Some((s, _)) => {
                                format!("Черга {} · наступне вимкнення {}", QUEUES[q], fmt::when(s, now.date))
                            }
                            None => format!("Черга {} · наступних вимкнень у графіку немає", QUEUES[q]),
                        };
                        out.push(Toast {
                            title: titled(q, "Світло має повернутися"),
                            body,
                            icon: IconState::On,
                            url: None,
                        });
                    }
                    _ => {}
                }
            }
            last.push((q, st.power));
        }
        self.last = last;
        out
    }

    /// Call after every schedule update; reports changes for the watched queues.
    pub fn plan_updated(&mut self, plan: &Plan, cfg: &Config, now: &Now) -> Vec<Toast> {
        let mut out = Vec::new();
        if cfg.queues.is_empty() {
            self.baseline = None;
            return out;
        }
        let (today, tomorrow) = (now.date, now.date.add_days(1));
        let cur: Baseline = cfg
            .queues
            .iter()
            .flat_map(|&q| [(q, today, plan.mask(today, q)), (q, tomorrow, plan.mask(tomorrow, q))])
            .collect();
        if let Some(base) = &self.baseline
            && cfg.notify_changes
        {
            let before =
                |q: usize, d: Date| base.iter().find(|(bq, bd, _)| *bq == q && *bd == d).and_then(|(_, _, m)| *m);
            let (mut today_changed, mut tomorrow_new, mut tomorrow_changed) = (vec![], vec![], vec![]);
            for &q in &cfg.queues {
                if let (Some(old), Some(new)) = (before(q, today), plan.mask(today, q))
                    && old != new
                {
                    today_changed.push((q, new));
                }
                match (before(q, tomorrow), plan.mask(tomorrow, q)) {
                    (None, Some(new)) => tomorrow_new.push((q, new)),
                    (Some(old), Some(new)) if old != new => tomorrow_changed.push((q, new)),
                    _ => {}
                }
            }
            if !today_changed.is_empty() {
                out.push(Toast {
                    title: "Графік на сьогодні змінився".into(),
                    body: summaries(&today_changed),
                    icon: IconState::On,
                    url: None,
                });
            }
            if !tomorrow_new.is_empty() {
                out.push(Toast {
                    title: format!("Графік на завтра, {}", fmt::day_month(tomorrow)),
                    body: summaries(&tomorrow_new),
                    icon: IconState::On,
                    url: None,
                });
            }
            if !tomorrow_changed.is_empty() {
                out.push(Toast {
                    title: "Графік на завтра змінився".into(),
                    body: summaries(&tomorrow_changed),
                    icon: IconState::On,
                    url: None,
                });
            }
        }
        self.baseline = Some(cur);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedule::DayPlan;

    fn cfg() -> Config {
        Config { queues: vec![4], ..Config::default() }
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

    #[test]
    fn several_queues_are_told_apart() {
        let d = Date::new(2026, 12, 14);
        // Queue 3.1 (index 4) goes off at 18:30, 5.2 (index 9) at 19:00.
        let mut off = vec![0u64; 12];
        off[4] = 0b111 << 37;
        off[9] = 0b11 << 38;
        let p = Plan { days: vec![DayPlan { date: d, off }], ..Default::default() };
        let c = Config { queues: vec![4, 9], ..Config::default() };
        let mut n = Notifier::default();
        assert!(n.tick(&p, &c, &Now::at(d, 17, 0)).is_empty());
        let t = n.tick(&p, &c, &Now::at(d, 18, 31));
        let titles: Vec<&str> = t.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, ["Черга 3.1 · Вимкнення світла за графіком", "Черга 5.2 · Через 29 хв вимкнуть світло"]);
        assert_eq!(t[1].body, "Черга 5.2 · 19:00–20:00 (1 год)");
    }
}
