//! User settings (`%APPDATA%\SvitloMonitor\settings.ini`) and the last known schedule
//! (`%LOCALAPPDATA%\SvitloMonitor\plan.txt`, shown instantly at start-up before the first sync).

use std::path::{Path, PathBuf};

use crate::kyiv::Date;
use crate::schedule::{DayPlan, Plan, QUEUES, queue_index};

/// Queues that can be watched at once: each gets a row in the panel and a line on the
/// taskbar, and more would not fit on a laptop screen.
pub const MAX_QUEUES: usize = 6;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub region: String,
    /// Watched queues (indexes into `QUEUES`), in queue order.
    pub queues: Vec<usize>,
    pub city: String,
    pub street: String,
    pub house: String,
    /// The watched queue found for the saved address: re-checked daily in the background.
    pub addr_queue: Option<usize>,
    /// Last day the address was re-checked (ISO date).
    pub address_checked: String,
    /// Notify before an outage.
    pub warn: bool,
    /// How many minutes before an outage to warn (also when the tray icon turns orange).
    pub warn_min: u32,
    pub notify_return: bool,
    pub notify_changes: bool,
    /// `auto` or a GDI monitor device name such as `\\.\DISPLAY2`.
    pub monitor: String,
    /// State in words on the taskbar, next to the notification area.
    pub taskbar_label: bool,
    pub tray_promoted: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            region: "volyn".into(),
            queues: Vec::new(),
            city: String::new(),
            street: String::new(),
            house: String::new(),
            addr_queue: None,
            address_checked: String::new(),
            warn: true,
            warn_min: 30,
            notify_return: true,
            notify_changes: true,
            monitor: "auto".into(),
            taskbar_label: true,
            tray_promoted: false,
        }
    }
}

pub const WARN_CHOICES: [u32; 4] = [5, 15, 30, 60];

fn base_dir(var: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".")).join("SvitloMonitor")
}

fn settings_path() -> PathBuf {
    base_dir("APPDATA").join("settings.ini")
}

fn plan_path() -> PathBuf {
    base_dir("LOCALAPPDATA").join("plan.txt")
}

/// Writes through a temporary file so a crash or power cut never leaves a torn file.
fn write_atomic(path: &Path, data: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)
}

fn flag(v: &str) -> bool {
    matches!(v, "1" | "true" | "yes")
}

fn clean(v: &str) -> String {
    v.replace(['\r', '\n'], " ").trim().to_string()
}

impl Config {
    /// `None` on the very first run.
    pub fn load() -> Option<Config> {
        std::fs::read_to_string(settings_path()).ok().map(|t| Config::parse(&t))
    }

    pub fn save(&self) {
        let _ = write_atomic(&settings_path(), &self.to_ini());
    }

    pub fn parse(text: &str) -> Config {
        let mut c = Config::default();
        let mut legacy_from_address = false;
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let v = v.trim();
            match k.trim() {
                "region" if !v.is_empty() => c.region = v.into(),
                "queues" => {
                    c.queues.clear();
                    for q in v.split(',').filter_map(queue_index) {
                        if !c.queues.contains(&q) {
                            c.queues.push(q);
                        }
                    }
                }
                // Up to 1.0: a single queue.
                "queue" => {
                    if let Some(q) = queue_index(v)
                        && !c.queues.contains(&q)
                    {
                        c.queues.insert(0, q);
                    }
                }
                "queue_from_address" => legacy_from_address = flag(v),
                "addr_queue" => c.addr_queue = queue_index(v),
                "city" => c.city = v.into(),
                "street" => c.street = v.into(),
                "house" => c.house = v.into(),
                "address_checked" => c.address_checked = v.into(),
                "warn" => c.warn = flag(v),
                "warn_min" => {
                    if let Ok(n) = v.parse::<u32>() {
                        c.warn_min = n.clamp(1, 180);
                    }
                }
                "notify_return" => c.notify_return = flag(v),
                "notify_changes" => c.notify_changes = flag(v),
                "monitor" if !v.is_empty() => c.monitor = v.into(),
                "taskbar_label" => c.taskbar_label = flag(v),
                "tray_promoted" => c.tray_promoted = flag(v),
                _ => {}
            }
        }
        if legacy_from_address && c.addr_queue.is_none() {
            c.addr_queue = c.queues.first().copied();
        }
        c.queues.sort_unstable();
        if c.addr_queue.is_some_and(|q| !c.queues.contains(&q)) {
            c.addr_queue = None;
        }
        c
    }

    pub fn to_ini(&self) -> String {
        let b = |x: bool| if x { "1" } else { "0" };
        let queues: Vec<&str> = self.queues.iter().map(|&q| QUEUES[q]).collect();
        format!(
            "; Світло — налаштування\nregion={}\nqueues={}\ncity={}\nstreet={}\nhouse={}\naddr_queue={}\n\
             address_checked={}\nwarn={}\nwarn_min={}\nnotify_return={}\nnotify_changes={}\nmonitor={}\n\
             taskbar_label={}\ntray_promoted={}\n",
            clean(&self.region),
            queues.join(","),
            clean(&self.city),
            clean(&self.street),
            clean(&self.house),
            self.addr_queue.map_or("", |q| QUEUES[q]),
            clean(&self.address_checked),
            b(self.warn),
            self.warn_min,
            b(self.notify_return),
            b(self.notify_changes),
            clean(&self.monitor),
            b(self.taskbar_label),
            b(self.tray_promoted),
        )
    }

    /// A queue was found for the saved address. The address's previous queue is replaced
    /// (the operator moved the street); otherwise the queue joins the watched ones.
    /// Returns what happened, for the message next to the search.
    pub fn apply_address_queue(&mut self, q: usize) -> AddrOutcome {
        let outcome = match self.addr_queue {
            Some(old) if old != q && self.queues.contains(&old) => {
                let i = self.queues.iter().position(|&x| x == old).unwrap();
                if self.queues.contains(&q) {
                    self.queues.remove(i);
                } else {
                    self.queues[i] = q;
                }
                AddrOutcome::Replaced(old)
            }
            _ if self.queues.contains(&q) => AddrOutcome::Already,
            _ if self.queues.is_empty() => {
                self.queues.push(q);
                AddrOutcome::Selected
            }
            _ => {
                self.queues.push(q);
                AddrOutcome::Added
            }
        };
        self.addr_queue = Some(q);
        self.queues.sort_unstable();
        outcome
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddrOutcome {
    /// It is the only watched queue now.
    Selected,
    /// Joined the queues already watched.
    Added,
    /// Took the place of the address's previous queue.
    Replaced(usize),
    /// Was watched already.
    Already,
}

pub fn save_plan(plan: &Plan, region: &str) {
    let mut text = format!("region={region}\n");
    if let Some((d, m)) = plan.published {
        text.push_str(&format!("published={} {m}\n", d.iso()));
    }
    for d in &plan.days {
        let masks: Vec<String> = d.off.iter().map(|m| format!("{m:x}")).collect();
        text.push_str(&format!("day={} {}\n", d.date.iso(), masks.join(",")));
    }
    let _ = write_atomic(&plan_path(), &text);
}

pub fn load_plan(region: &str) -> Option<Plan> {
    let text = std::fs::read_to_string(plan_path()).ok()?;
    let mut plan = Plan::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        match k {
            "region" if v != region => return None,
            "published" => {
                let (d, m) = v.split_once(' ')?;
                plan.published = Some((Date::parse(d)?, m.parse().ok()?));
            }
            "day" => {
                let (d, masks) = v.split_once(' ')?;
                let off: Vec<u64> = masks.split(',').filter_map(|m| u64::from_str_radix(m, 16).ok()).collect();
                if off.len() == QUEUES.len() {
                    plan.days.push(DayPlan { date: Date::parse(d)?, off });
                }
            }
            _ => {}
        }
    }
    Some(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_single_queue_settings_of_1_0() {
        let c = Config::parse("region=volyn\nqueue=3.1\nqueue_from_address=1\nwarn_min=15\n");
        assert_eq!(c.queues, vec![4]);
        assert_eq!(c.addr_queue, Some(4));
        assert_eq!(c.warn_min, 15);
        assert!(c.taskbar_label);
    }

    #[test]
    fn round_trips() {
        let c = Config {
            queues: vec![0, 4, 9],
            addr_queue: Some(9),
            city: "Луцьк".into(),
            taskbar_label: false,
            ..Config::default()
        };
        assert_eq!(Config::parse(&c.to_ini()), c);
    }

    #[test]
    fn address_queue_is_added_replaced_or_kept() {
        let mut c = Config::default();
        assert_eq!(c.apply_address_queue(4), AddrOutcome::Selected);
        assert_eq!(c.queues, vec![4]);
        // The operator moved the address to another queue: it takes the old one's place.
        c.queues.push(0);
        assert_eq!(c.apply_address_queue(9), AddrOutcome::Replaced(4));
        assert_eq!(c.queues, vec![0, 9]);
        // A new address (the old link is dropped before searching) adds its queue.
        c.addr_queue = None;
        assert_eq!(c.apply_address_queue(2), AddrOutcome::Added);
        assert_eq!(c.queues, vec![0, 2, 9]);
        assert_eq!(c.apply_address_queue(2), AddrOutcome::Already);
    }
}
