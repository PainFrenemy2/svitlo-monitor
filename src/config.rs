use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::kyiv::Date;
use crate::outage::Address;
use crate::providers::place_name;
use crate::schedule::{DayPlan, Exempt, Plan, QUEUES, queue_index};

pub const MAX_QUEUES: usize = 6;

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum LabelOn {
    Off,
    #[default]
    Main,
    Monitor(String),
    All,
}

impl LabelOn {
    fn parse(v: &str) -> LabelOn {
        match v {
            "0" | "off" => LabelOn::Off,
            "" | "1" | "main" => LabelOn::Main,
            "all" => LabelOn::All,
            device => LabelOn::Monitor(device.to_string()),
        }
    }

    fn ini(&self) -> &str {
        match self {
            LabelOn::Off => "off",
            LabelOn::Main => "main",
            LabelOn::All => "all",
            LabelOn::Monitor(device) => device,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub region: String,
    pub queues: Vec<usize>,
    pub city: String,
    pub street: String,
    pub house: String,
    pub addr_queue: Option<usize>,
    pub addr_pending: bool,
    pub address_checked: String,
    pub warn: bool,
    pub warn_min: u32,
    pub notify_return: bool,
    pub notify_changes: bool,
    pub monitor: String,
    pub taskbar_label: LabelOn,
    pub auto_update: bool,
    pub update_offered: String,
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
            addr_pending: false,
            address_checked: String::new(),
            warn: true,
            warn_min: 30,
            notify_return: true,
            notify_changes: true,
            monitor: "auto".into(),
            taskbar_label: LabelOn::Main,
            auto_update: true,
            update_offered: String::new(),
            tray_promoted: false,
        }
    }
}

pub const WARN_CHOICES: [u32; 4] = [5, 15, 30, 60];

fn base_dir(var: &str) -> PathBuf {
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".")).join("SvitloMonitor")
}

pub struct Dirs {
    pub settings: PathBuf,
    pub cache: PathBuf,
}

pub fn dirs() -> &'static Dirs {
    static DIRS: OnceLock<Dirs> = OnceLock::new();
    DIRS.get_or_init(|| match crate::setup::home().filter(|h| crate::setup::writable(h)) {
        Some(home) => Dirs { settings: home.clone(), cache: home },
        None => Dirs { settings: roaming_dir(), cache: local_dir() },
    })
}

fn settings_path() -> PathBuf {
    dirs().settings.join("settings.ini")
}

pub fn roaming_dir() -> PathBuf {
    base_dir("APPDATA")
}

pub fn local_dir() -> PathBuf {
    base_dir("LOCALAPPDATA")
}

fn plan_path() -> PathBuf {
    dirs().cache.join("plan.txt")
}

pub fn adopt_file(name: &str, from: &Path, to: &Path) {
    let (old, new) = (from.join(name), to.join(name));
    if old == new || !old.exists() || new.exists() {
        return;
    }
    if std::fs::rename(&old, &new).is_err() && std::fs::copy(&old, &new).is_ok() {
        let _ = std::fs::remove_file(&old);
    }
}

pub fn adopt_old_files() {
    let d = dirs();
    if d.settings == roaming_dir() {
        return;
    }
    adopt_file("settings.ini", &roaming_dir(), &d.settings);
    adopt_file("plan.txt", &local_dir(), &d.cache);
    if local_dir().exists() {
        crate::sys::remove_tree(&local_dir());
    }
    if roaming_dir().exists() && d.settings.join("settings.ini").exists() {
        crate::sys::remove_tree(&roaming_dir());
    }
}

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
    pub fn load() -> Option<Config> {
        std::fs::read_to_string(settings_path()).ok().map(|t| Config::parse(&t))
    }

    pub fn save(&self) {
        let _ = write_atomic(&settings_path(), &self.to_ini());
    }

    pub fn parse(text: &str) -> Config {
        let mut c = Config::default();
        let mut legacy_from_address = false;
        let mut saw_pending = false;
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
                "queue" => {
                    if let Some(q) = queue_index(v)
                        && !c.queues.contains(&q)
                    {
                        c.queues.insert(0, q);
                    }
                }
                "queue_from_address" => legacy_from_address = flag(v),
                "addr_queue" => c.addr_queue = queue_index(v),
                "addr_pending" => {
                    c.addr_pending = flag(v);
                    saw_pending = true;
                }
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
                "taskbar_label" => c.taskbar_label = LabelOn::parse(&clean(v)),
                "auto_update" => c.auto_update = flag(v),
                "update_offered" => c.update_offered = v.into(),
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
        if !saw_pending && c.addr_queue.is_none() && !c.city.is_empty() && !c.street.is_empty() {
            c.addr_pending = true;
        }
        c
    }

    pub fn to_ini(&self) -> String {
        let b = |x: bool| if x { "1" } else { "0" };
        let queues: Vec<&str> = self.queues.iter().map(|&q| QUEUES[q]).collect();
        format!(
            "; Світло - налаштування\nregion={}\nqueues={}\ncity={}\nstreet={}\nhouse={}\naddr_queue={}\naddr_pending={}\n\
             address_checked={}\nwarn={}\nwarn_min={}\nnotify_return={}\nnotify_changes={}\nmonitor={}\n\
             taskbar_label={}\nauto_update={}\nupdate_offered={}\ntray_promoted={}\n",
            clean(&self.region),
            queues.join(","),
            clean(&self.city),
            clean(&self.street),
            clean(&self.house),
            self.addr_queue.map_or("", |q| QUEUES[q]),
            b(self.addr_pending),
            clean(&self.address_checked),
            b(self.warn),
            self.warn_min,
            b(self.notify_return),
            b(self.notify_changes),
            clean(&self.monitor),
            clean(self.taskbar_label.ini()),
            b(self.auto_update),
            clean(&self.update_offered),
            b(self.tray_promoted),
        )
    }

    pub fn address(&self) -> String {
        let parts = [self.city.trim(), self.street.trim(), self.house.trim()];
        parts.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ")
    }

    pub fn watched(&self) -> Option<Address> {
        let at = Address {
            city: place_name(&self.city),
            street: self.street.trim().to_string(),
            house: self.house.trim().to_string(),
            queue: self.addr_queue,
        };
        (!at.city.is_empty() && (!at.whole_place() || at.queue.is_some())).then_some(at)
    }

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
    Selected,
    Added,
    Replaced(usize),
    Already,
}

fn plan_text(plan: &Plan, region: &str) -> String {
    let mut text = format!("region={region}\n");
    if let Some((d, m)) = plan.published {
        text.push_str(&format!("published={} {m}\n", d.iso()));
    }
    for d in &plan.days {
        let masks: Vec<String> = d.off.iter().map(|m| format!("{m:x}")).collect();
        text.push_str(&format!("day={} {}\n", d.date.iso(), masks.join(",")));
    }
    for e in &plan.exempt {
        text.push_str(&format!("exempt={} {} {:x}\n", e.date.iso(), QUEUES[e.queue], e.mask));
    }
    for id in &plan.heard {
        text.push_str(&format!("heard={id:x}\n"));
    }
    text
}

pub fn save_plan(plan: &Plan, region: &str) {
    let _ = write_atomic(&plan_path(), &plan_text(plan, region));
}

pub fn load_plan(region: &str) -> Option<Plan> {
    parse_plan(&std::fs::read_to_string(plan_path()).ok()?, region)
}

fn parse_plan(text: &str, region: &str) -> Option<Plan> {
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
            "heard" => plan.heard.extend(u64::from_str_radix(v, 16)),
            "exempt" => {
                let mut v = v.split(' ');
                let (date, queue) = (Date::parse(v.next()?)?, queue_index(v.next()?)?);
                plan.exempt.push(Exempt { date, queue, mask: u64::from_str_radix(v.next()?, 16).ok()? });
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
        assert_eq!(c.taskbar_label, LabelOn::Main);
    }

    #[test]
    fn round_trips() {
        let c = Config {
            queues: vec![0, 4, 9],
            addr_queue: Some(9),
            city: "Луцьк".into(),
            taskbar_label: LabelOn::Monitor(r"\\.\DISPLAY2".into()),
            auto_update: false,
            ..Config::default()
        };
        assert_eq!(Config::parse(&c.to_ini()), c);
    }

    #[test]
    fn plan_round_trips() {
        let d = Date::new(2026, 12, 29);
        let day = |date, mask| DayPlan { date, off: vec![mask; 12] };
        let plan = Plan {
            days: vec![day(d, 0b111 << 37), day(d.add_days(1), 0)],
            published: Some((d, 820)),
            exempt: vec![Exempt { date: d, queue: 8, mask: 0b111 << 37 }],
            heard: vec![7, u64::MAX],
            ..Default::default()
        };
        let text = plan_text(&plan, "volyn");
        assert_eq!(parse_plan(&text, "volyn"), Some(plan));
        assert_eq!(parse_plan(&text, "lviv"), None);
    }

    #[test]
    fn watches_an_address_it_can_place() {
        let c = |city: &str, street: &str, q| Config {
            city: city.into(),
            street: street.into(),
            addr_queue: q,
            ..Config::default()
        };
        assert_eq!(c("", "", None).watched(), None);
        assert_eq!(c("Луцьк", "", None).watched(), None);
        assert_eq!(c("м. Луцьк", " Шевченка ", None).watched().unwrap().city, "Луцьк");
        let village = c("с. Видричі", "", Some(6)).watched().unwrap();
        assert!(village.whole_place() && village.queue == Some(6));
    }

    #[test]
    fn address_queue_is_added_replaced_or_kept() {
        let mut c = Config::default();
        assert_eq!(c.apply_address_queue(4), AddrOutcome::Selected);
        assert_eq!(c.queues, vec![4]);
        c.queues.push(0);
        assert_eq!(c.apply_address_queue(9), AddrOutcome::Replaced(4));
        assert_eq!(c.queues, vec![0, 9]);
        c.addr_queue = None;
        assert_eq!(c.apply_address_queue(2), AddrOutcome::Added);
        assert_eq!(c.queues, vec![0, 2, 9]);
        assert_eq!(c.apply_address_queue(2), AddrOutcome::Already);
    }

    #[test]
    fn taskbar_text_place_of_1_1_and_now() {
        assert_eq!(Config::parse("taskbar_label=1").taskbar_label, LabelOn::Main);
        assert_eq!(Config::parse("taskbar_label=0").taskbar_label, LabelOn::Off);
        assert_eq!(Config::parse("taskbar_label=all").taskbar_label, LabelOn::All);
        let c = Config::parse(r"taskbar_label=\\.\DISPLAY2");
        assert_eq!(c.taskbar_label, LabelOn::Monitor(r"\\.\DISPLAY2".into()));
        assert_eq!(Config::parse(&c.to_ini()), c);
    }

    #[test]
    fn address_that_did_not_get_through_is_retried() {
        let c = Config::parse("queues=5.1\ncity=Луцьк\nstreet=Шевченка\nhouse=26\naddr_queue=\n");
        assert!(c.addr_pending);
        let c = Config::parse("queues=5.1\ncity=Луцьк\nstreet=Шевченка\naddr_queue=5.1\n");
        assert!(!c.addr_pending);
        assert!(!Config::parse("queues=5.1\n").addr_pending);
        let c = Config { city: "Луцьк".into(), street: "Шевченка".into(), ..Config::default() };
        assert!(!Config::parse(&c.to_ini()).addr_pending);
    }
}
