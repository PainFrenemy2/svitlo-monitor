use crate::config::Config;
use crate::fmt;
use crate::kyiv::{Date, Now};
use crate::outage::{Cause, Outage, Scope};
use crate::schedule::{Plan, Power, QUEUES, intervals, status};
use crate::tray::IconState;

#[derive(Debug, Clone, PartialEq)]
pub struct Toast {
    pub title: String,
    pub body: String,
    pub icon: IconState,
    pub url: Option<&'static str>,
}

type Baseline = Vec<(usize, Date, Option<u64>)>;

#[derive(Default)]
pub struct Notifier {
    last: Vec<(usize, Power)>,
    warned: Vec<(usize, i64)>,
    baseline: Option<Baseline>,
    told: Option<(Cause, Scope, Option<i64>)>,
}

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

fn day_news(plan: &Plan, date: Date, word: &str, changed: &[(usize, u64)]) -> Toast {
    let calm = changed.iter().all(|&(_, mask)| mask == 0);
    let (title, body) = if calm && changed.iter().all(|&(q, _)| plan.exempt(date, q)) {
        (format!("Графік на {word} вас не стосується"), "За вашою адресою обленерго його не застосовує".into())
    } else if calm {
        (format!("Відключення на {word} скасували"), summaries(changed))
    } else {
        (format!("Графік на {word} змінився"), summaries(changed))
    };
    Toast { title, body, icon: IconState::On, url: None }
}

pub fn announcement(text: &str) -> Toast {
    const MOST: usize = 200;
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let body = match line.char_indices().nth(MOST) {
        Some((end, _)) => format!("{}…", line[..end].rsplit_once(' ').map_or(&line[..end], |(head, _)| head)),
        None => line,
    };
    Toast { title: "Оголошення обленерго".into(), body, icon: IconState::On, url: None }
}

impl Notifier {
    pub fn outage_changed(&mut self, old: Option<&Outage>, plan: &Plan, cfg: &Config, now: &Now) -> Option<Toast> {
        let Some(o) = &plan.outage else {
            let o = old.filter(|o| self.told.is_some() && o.sure() && cfg.notify_return)?;
            let scheduled = |&q: &usize| o.covers(q, &cfg.queues) && status(plan, q, now).power == Power::Off;
            if cfg.queues.iter().any(scheduled) {
                return None;
            }
            return Some(Toast {
                title: "Світло мало повернутися".into(),
                body: format!("{} більше немає у списку відключень", cfg.address()),
                icon: IconState::On,
                url: None,
            });
        };
        let key = (o.cause, o.scope, o.since);
        if self.told.replace(key) == Some(key) || !cfg.warn {
            return None;
        }
        let place = o.affected(6).unwrap_or_else(|| cfg.address());
        Some(Toast {
            title: o.title(), body: format!("{place} · {}", o.returns(now)), icon: IconState::Off, url: None
        })
    }

    pub fn forget_outage(&mut self) {
        self.told = None;
    }

    pub fn reset(&mut self) {
        self.baseline = None;
    }

    pub fn tick(&mut self, plan: &Plan, cfg: &Config, now: &Now) -> Vec<Toast> {
        let mut out = Vec::new();
        let multi = cfg.queues.len() > 1;
        let titled = |q: usize, t: &str| if multi { format!("Черга {} · {t}", QUEUES[q]) } else { t.to_string() };
        let now_min = now.abs_min();
        let mut last = Vec::with_capacity(cfg.queues.len());
        for &q in &cfg.queues {
            let st = status(plan, q, now);
            let dark = plan.outage.as_ref().is_some_and(|o| o.covers(q, &cfg.queues));
            if cfg.warn
                && !dark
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
                && !dark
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
                out.push(day_news(plan, today, "сьогодні", &today_changed));
            }
            let off_today = cfg.queues.iter().any(|&q| plan.mask(today, q).is_some_and(|m| m != 0));
            let off_tomorrow = tomorrow_new.iter().any(|&(_, m)| m != 0);
            if off_tomorrow || (off_today && !tomorrow_new.is_empty()) {
                let title = if off_tomorrow {
                    format!("Графік на завтра, {}", fmt::day_month(tomorrow))
                } else {
                    "Завтра без відключень".into()
                };
                out.push(Toast { title, body: summaries(&tomorrow_new), icon: IconState::On, url: None });
            }
            if !tomorrow_changed.is_empty() {
                out.push(day_news(plan, tomorrow, "завтра", &tomorrow_changed));
            }
        }
        self.baseline = Some(cur);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outage::minute;
    use crate::schedule::{DayPlan, Exempt};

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
        let p = plan(d, 0b111 << 37, None);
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
        assert!(n.tick(&p, &cfg(), &Now::at(d, 19, 10)).is_empty());
    }

    #[test]
    fn reports_schedule_changes() {
        let d = Date::new(2026, 12, 14);
        let now = Now::at(d, 12, 0);
        let mut n = Notifier::default();
        assert!(n.plan_updated(&plan(d, 1 << 30, None), &cfg(), &now).is_empty());
        assert!(n.plan_updated(&plan(d, 1 << 30, None), &cfg(), &now).is_empty());
        let t = n.plan_updated(&plan(d, 1 << 31, Some(1 << 20)), &cfg(), &now);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].title, "Графік на сьогодні змінився");
        assert_eq!(t[0].body, "Черга 3.1: 15:30–16:00");
        assert_eq!(t[1].title, "Графік на завтра, 15 грудня");
        assert_eq!(t[1].body, "Черга 3.1: 10:00–10:30");
        let t = n.plan_updated(&plan(d, 0, Some(1 << 20)), &cfg(), &now);
        assert_eq!(t[0].title, "Відключення на сьогодні скасували");
    }

    #[test]
    fn a_calm_tomorrow_is_news_only_after_outages() {
        let d = Date::new(2026, 12, 14);
        let now = Now::at(d, 20, 0);
        let mut n = Notifier::default();
        n.plan_updated(&plan(d, 0, None), &cfg(), &now);
        assert!(n.plan_updated(&plan(d, 0, Some(0)), &cfg(), &now).is_empty());
        let mut n = Notifier::default();
        n.plan_updated(&plan(d, 1 << 30, None), &cfg(), &now);
        assert_eq!(n.plan_updated(&plan(d, 1 << 30, Some(0)), &cfg(), &now)[0].title, "Завтра без відключень");
    }

    #[test]
    fn announcements_fit_a_toast() {
        assert_eq!(announcement("Застосовано\nГАВ").body, "Застосовано ГАВ");
        let long = announcement(&"слово ".repeat(80)).body;
        assert!(long.ends_with("слово…") && long.chars().count() <= 201);
    }

    #[test]
    fn a_schedule_for_other_districts() {
        let d = Date::new(2026, 12, 14);
        let now = Now::at(d, 9, 0);
        let mut n = Notifier::default();
        let mut p = plan(d, 1 << 30, None);
        n.plan_updated(&p, &cfg(), &now);
        p.judge(Exempt { date: d, queue: 4, mask: 1 << 30 }, false);
        assert_eq!(n.plan_updated(&p, &cfg(), &now)[0].title, "Графік на сьогодні вас не стосується");
        assert!(n.tick(&p, &cfg(), &Now::at(d, 14, 45)).is_empty());
        p.judge(Exempt { date: d, queue: 4, mask: 1 << 30 }, true);
        assert_eq!(n.plan_updated(&p, &cfg(), &now)[0].title, "Графік на сьогодні змінився");
    }

    #[test]
    fn an_outage_is_told_once_and_so_is_its_end() {
        let d = Date::new(2026, 12, 14);
        let now = Now::at(d, 12, 0);
        let c = Config { city: "Луцьк".into(), street: "Шевченка".into(), house: "5".into(), ..cfg() };
        let o = Outage {
            cause: Cause::Emergency,
            scope: Scope::House,
            since: Some(minute(d, 11, 10)),
            until: Some(minute(d, 16, 0)),
            city: "Луцьк".into(),
            places: Vec::new(),
            queue: Some(4),
            checked: now.unix,
        };
        let mut n = Notifier::default();
        let with = |o: Option<&Outage>, mask: u64| Plan { outage: o.cloned(), ..plan(d, mask, None) };
        let t = n.outage_changed(None, &with(Some(&o), 0), &c, &now).unwrap();
        assert_eq!((t.title.as_str(), t.icon), ("Аварійне відключення", IconState::Off));
        assert_eq!(t.body, "Луцьк, Шевченка, 5 · світло обіцяють о 16:00");
        let later = Outage { until: Some(minute(d, 18, 0)), ..o.clone() };
        assert_eq!(n.outage_changed(Some(&o), &with(Some(&later), 0), &c, &now), None);
        assert_eq!(n.outage_changed(Some(&later), &with(None, 0), &c, &now).unwrap().title, "Світло мало повернутися");
        assert_eq!(n.outage_changed(None, &with(None, 0), &c, &now), None);
        assert_eq!(n.outage_changed(None, &with(Some(&o), 0), &c, &now), None);
        let next = Outage { since: Some(minute(d, 11, 50)), ..o.clone() };
        n.outage_changed(None, &with(Some(&next), 0), &c, &now).unwrap();
        assert_eq!(n.outage_changed(Some(&next), &with(None, 1 << 24), &c, &now), None);

        let mut n = Notifier::default();
        let soon = with(Some(&o), 1 << 25);
        assert!(n.tick(&soon, &c, &Now::at(d, 12, 10)).is_empty());
        assert!(n.tick(&soon, &c, &Now::at(d, 12, 30)).is_empty());
        assert_eq!(n.tick(&with(None, 1 << 25), &c, &Now::at(d, 12, 10)).len(), 1);

        let street = Outage { scope: Scope::Street, places: vec!["1".into(), "3".into()], ..o };
        let t = n.outage_changed(None, &with(Some(&street), 0), &c, &now).unwrap();
        assert_eq!(
            (t.title.as_str(), t.body.as_str()),
            ("Аварія на вашій вулиці", "буд. 1, 3 · світло обіцяють о 16:00")
        );
        assert_eq!(n.outage_changed(Some(&street), &with(None, 0), &c, &now), None);
    }

    #[test]
    fn several_queues_are_told_apart() {
        let d = Date::new(2026, 12, 14);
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
