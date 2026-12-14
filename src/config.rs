//! User settings (`%APPDATA%\SvitloMonitor\settings.ini`) and the last known schedule
//! (`%LOCALAPPDATA%\SvitloMonitor\plan.txt`, shown instantly at start-up before the first sync).

use std::path::{Path, PathBuf};

use crate::kyiv::Date;
use crate::schedule::{DayPlan, Plan, QUEUES, queue_index};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub region: String,
    pub queue: Option<usize>,
    pub city: String,
    pub street: String,
    pub house: String,
    /// The queue came from the address search: re-check it daily in the background.
    pub queue_from_address: bool,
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
    pub tray_promoted: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            region: "volyn".into(),
            queue: None,
            city: String::new(),
            street: String::new(),
            house: String::new(),
            queue_from_address: false,
            address_checked: String::new(),
            warn: true,
            warn_min: 30,
            notify_return: true,
            notify_changes: true,
            monitor: "auto".into(),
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
        let text = std::fs::read_to_string(settings_path()).ok()?;
        let mut c = Config::default();
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let v = v.trim();
            match k.trim() {
                "region" if !v.is_empty() => c.region = v.into(),
                "queue" => c.queue = queue_index(v),
                "city" => c.city = v.into(),
                "street" => c.street = v.into(),
                "house" => c.house = v.into(),
                "queue_from_address" => c.queue_from_address = flag(v),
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
                "tray_promoted" => c.tray_promoted = flag(v),
                _ => {}
            }
        }
        Some(c)
    }

    pub fn save(&self) {
        let b = |x: bool| if x { "1" } else { "0" };
        let text = format!(
            "; Світло — налаштування\nregion={}\nqueue={}\ncity={}\nstreet={}\nhouse={}\nqueue_from_address={}\n\
             address_checked={}\nwarn={}\nwarn_min={}\nnotify_return={}\nnotify_changes={}\nmonitor={}\ntray_promoted={}\n",
            clean(&self.region),
            self.queue.map_or("", |q| QUEUES[q]),
            clean(&self.city),
            clean(&self.street),
            clean(&self.house),
            b(self.queue_from_address),
            clean(&self.address_checked),
            b(self.warn),
            self.warn_min,
            b(self.notify_return),
            b(self.notify_changes),
            clean(&self.monitor),
            b(self.tray_promoted),
        );
        let _ = write_atomic(&settings_path(), &text);
    }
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
