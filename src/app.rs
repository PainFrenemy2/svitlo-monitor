//! Application state and the hidden host window that owns the tray icon, timers and the
//! connection to the sync thread.
//!
//! Everything runs on the UI thread. Handlers can be re-entered through synchronous Win32
//! calls (showing a window activates another, etc.), so windows are never freed inside a
//! handler: they are hidden, destroyed via posted messages and reaped from the message loop.

use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::mpsc::Sender;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::NIN_BALLOONUSERCLICK;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use crate::config::{self, AddrOutcome, Config};
use crate::flyout::{self, Flyout};
use crate::gfx::Gfx;
use crate::kyiv::{self, Now};
use crate::label::{self, ClockFinder, Label};
use crate::notify::{Notifier, Toast};
use crate::providers::{self, AddrRow, LookupError, Verdict};
use crate::schedule::{Plan, Power, QUEUES, status};
use crate::settings::{self, Settings};
use crate::setup;
use crate::sys;
use crate::theme::{self, Palette};
use crate::tray::{IconState, Tray, WM_TRAY};
use crate::update::{self, Found, Update};
use crate::worker::{self, Cmd, Event, WM_WORKER};

pub const HOST_CLASS: PCWSTR = w!("SvitloMonitorHost");
pub const WM_SHOW_PANEL: u32 = WM_APP + 3;
pub const WM_REAP: u32 = WM_APP + 4;
/// The taskbar was rearranged; posted by the label's event hook.
pub const WM_LABEL_LAYOUT: u32 = WM_APP + 5;
/// UI Automation found the clock on a taskbar: wParam the taskbar, lParam pixels from its
/// right edge (0: not found).
pub const WM_LABEL_CLOCK: u32 = WM_APP + 6;

const TIMER_TICK: usize = 1;
const TIMER_PROMOTE: usize = 2;
const TIMER_TOAST: usize = 3;

const NIN_SELECT: u32 = 0x400;
const NIN_KEYSELECT: u32 = 0x401;

#[derive(Default)]
pub struct SyncState {
    /// A user-visible refresh is running (initial load or the refresh button).
    pub busy: bool,
    pub last_ok: Option<i64>,
    pub error: Option<String>,
    pub retry_at: Option<i64>,
}

pub struct App {
    pub instance: HINSTANCE,
    pub host: HWND,
    pub cfg: Config,
    pub plan: Plan,
    pub sync: SyncState,
    pub worker: Sender<Cmd>,
    pub tray: Tray,
    pub gfx: Gfx,
    pub pal: &'static Palette,
    pub flyout: Option<Box<Flyout>>,
    pub settings: Option<Box<Settings>>,
    /// The address search going on in a browser window, with its id.
    pub web: Option<(u32, crate::web::Search)>,
    /// The state in words, on each chosen taskbar.
    pub labels: Vec<Label>,
    /// Finds the clock on other monitors' taskbars while labels sit there.
    pub clock: Option<ClockFinder>,
    /// A newer version: downloaded and waiting for the windows to close, or one this copy
    /// cannot put in place itself.
    pub upgrade: Option<Upgrade>,
    /// When to ask GitHub for a new version next (Unix seconds).
    next_update: i64,
    /// What a click on the last notification opens, if not the panel.
    toast_url: Option<&'static str>,
    toast_at: u64,
    pub flyout_hidden_at: u64,
    pub lookup_seq: u32,
    notifier: Notifier,
    toasts: Vec<Toast>,
    taskbar_created: u32,
    started: u64,
    promote_tries: u32,
    background_lookup: bool,
    trimmed: bool,
}

/// A version newer than this one.
pub enum Upgrade {
    Ready(Update),
    /// The exe could not be replaced (a write-protected folder): the user gets it from GitHub.
    Manual(String),
}

impl Upgrade {
    pub fn version(&self) -> &str {
        match self {
            Upgrade::Ready(u) => &u.version,
            Upgrade::Manual(v) => v,
        }
    }
}

static APP: AtomicPtr<App> = AtomicPtr::new(std::ptr::null_mut());

pub fn try_app() -> Option<&'static mut App> {
    let p = APP.load(Ordering::Acquire);
    // SAFETY: set once before the message loop, never freed; UI thread only.
    (!p.is_null()).then(|| unsafe { &mut *p })
}

pub fn register_class(instance: HINSTANCE, name: PCWSTR, proc: WNDPROC, icon: bool) {
    unsafe {
        let (big, small) = if icon {
            (
                LoadImageW(Some(instance), PCWSTR(1 as _), IMAGE_ICON, 0, 0, LR_DEFAULTSIZE).ok().map(|h| HICON(h.0)),
                LoadImageW(
                    Some(instance),
                    PCWSTR(1 as _),
                    IMAGE_ICON,
                    GetSystemMetrics(SM_CXSMICON),
                    GetSystemMetrics(SM_CYSMICON),
                    LR_DEFAULTCOLOR,
                )
                .ok()
                .map(|h| HICON(h.0)),
            )
        } else {
            (None, None)
        };
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: proc,
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: big.unwrap_or_default(),
            hIconSm: small.unwrap_or_default(),
            lpszClassName: name,
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }
}

/// Runs the tray app until the user quits.
/// `autostart`: started with Windows (no panel); `updated`: started by the previous version;
/// `installed`: started by the installer, which already set up autostart as the user chose.
pub fn run(autostart: bool, updated: bool, installed: bool) {
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
        register_class(instance, HOST_CLASS, Some(host_proc), true);
        register_class(instance, flyout::CLASS, Some(flyout::proc), true);
        register_class(instance, settings::CLASS, Some(settings::proc), true);
        register_class(instance, label::CLASS, Some(label::proc), false);
        register_class(instance, crate::web::CLASS, Some(crate::web::proc), true);
        sys::allow_dark_menus();

        let Ok(host) = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            HOST_CLASS,
            w!("Світло"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        ) else {
            return;
        };
        let Ok(gfx) = Gfx::new() else { return };

        let (cfg, first_run) = match Config::load() {
            Some(c) => (c, false),
            None => (Config::default(), true),
        };
        let now = kyiv::now();
        let mut plan = config::load_plan(&cfg.region).unwrap_or_default();
        plan.prune(now.date);

        let app = Box::new(App {
            instance,
            host,
            plan,
            sync: SyncState { busy: true, ..Default::default() },
            worker: std::sync::mpsc::channel().0,
            tray: Tray::new(host),
            gfx,
            pal: theme::app_palette(),
            flyout: None,
            settings: None,
            web: None,
            labels: Vec::new(),
            clock: None,
            upgrade: None,
            next_update: now.unix + update::FIRST_CHECK.as_secs() as i64,
            toast_url: None,
            toast_at: 0,
            flyout_hidden_at: 0,
            lookup_seq: 0,
            notifier: Notifier::default(),
            toasts: Vec::new(),
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            started: GetTickCount64(),
            promote_tries: 0,
            background_lookup: false,
            trimmed: false,
            cfg,
        });
        APP.store(Box::into_raw(app), Ordering::Release);
        let app = try_app().unwrap();
        app.worker = worker::spawn(host, &app.cfg.region);

        if first_run {
            app.cfg.save();
            if !installed && !setup::installed_elsewhere() {
                sys::set_autostart(true);
            }
        } else if !setup::installed_elsewhere() {
            sys::refresh_autostart_path();
        }
        if setup::is_installed_copy() {
            setup::register_entry();
        }
        // Baselines, so start-up itself never produces notifications.
        app.notifier.plan_updated(&app.plan, &app.cfg, &now);
        app.notifier.tick(&app.plan, &app.cfg, &now);
        app.tick();
        if updated {
            app.queue_toast(Toast {
                title: format!("Світло оновлено до {}", env!("CARGO_PKG_VERSION")),
                body: "Черги й налаштування збережено. Що нового — на GitHub".into(),
                icon: IconState::On,
                url: Some(update::RELEASES),
            });
        }
        if !app.cfg.tray_promoted {
            SetTimer(Some(host), TIMER_PROMOTE, 3000, None);
        }
        if first_run {
            app.open_settings();
        } else if !autostart {
            app.show_flyout(None, false);
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

impl App {
    pub fn anim_time(&self) -> f32 {
        (unsafe { GetTickCount64() }.saturating_sub(self.started)) as f32 / 1000.0
    }

    /// Tray icon of one queue.
    fn queue_icon(&self, q: usize, now: &Now) -> IconState {
        let st = status(&self.plan, q, now);
        match st.power {
            Power::Unknown => IconState::Idle,
            Power::Off => IconState::Off,
            Power::On => match st.next_off {
                Some((start, _)) => {
                    let secs = start * 60 - now.abs_sec();
                    let min = ((secs + 59) / 60).max(1) as u32;
                    if secs <= self.cfg.warn_min as i64 * 60 {
                        // The last five minutes blink between orange and red, in step with
                        // the taskbar text.
                        let alert = secs <= label::ALERT_SECS && now.unix % 2 == 1;
                        IconState::Soon { min, alert }
                    } else {
                        IconState::On
                    }
                }
                None => IconState::On,
            },
        }
    }

    /// The most urgent state among the watched queues: an outage about to start comes first
    /// (something to act on), then an outage in progress.
    fn icon_state(&self, now: &Now) -> IconState {
        let states: Vec<IconState> = self.cfg.queues.iter().map(|&q| self.queue_icon(q, now)).collect();
        let soonest = states
            .iter()
            .filter_map(|s| match *s {
                IconState::Soon { min, alert } => Some((min, alert)),
                _ => None,
            })
            .min_by_key(|&(min, _)| min);
        if let Some((min, alert)) = soonest {
            IconState::Soon { min, alert }
        } else if states.contains(&IconState::Off) {
            IconState::Off
        } else if states.contains(&IconState::On) {
            IconState::On
        } else {
            IconState::Idle
        }
    }

    fn tooltip(&self, now: &Now) -> String {
        let warn = self.cfg.warn_min;
        let mut tip = match self.cfg.queues.as_slice() {
            [] => "Світло — оберіть свою чергу".to_string(),
            _ if self.plan.days.is_empty() => "Світло — завантаження графіка…".to_string(),
            [q] => {
                let l = label::describe(&self.plan, *q, now, warn);
                format!("Світло · черга {}\n{} · {}", QUEUES[*q], l.title, l.detail)
            }
            qs => {
                let mut s = "Світло".to_string();
                for &q in qs {
                    s.push_str(&format!("\n{} — {}", QUEUES[q], label::describe(&self.plan, q, now, warn).short));
                }
                s
            }
        };
        if self.sync.error.is_some() {
            tip.push_str("\nНемає зв'язку з сервером графіків");
        }
        tip
    }

    pub fn update_tray(&mut self) {
        let now = kyiv::now();
        self.update_tray_at(&now);
    }

    fn update_tray_at(&mut self, now: &Now) {
        let state = self.icon_state(now);
        let tip = self.tooltip(now);
        let dpi = sys::dpi_of(sys::primary_monitor());
        self.tray.show(&self.gfx, state, &tip, dpi);
        self.update_label(now);
    }

    /// Minute tick (faster while the icon blinks): tray, notifications, daily chores.
    pub fn tick(&mut self) {
        let now = kyiv::now();
        let toasts = self.notifier.tick(&self.plan, &self.cfg, &now);
        for t in toasts {
            self.queue_toast(t);
        }
        self.update_tray_at(&now);
        self.recheck_address(&now);
        self.check_update(&now);
        // The last ten minutes count down in seconds (and the last five blink): tick every
        // second then, otherwise once a minute on the minute.
        let close = self.cfg.queues.iter().any(|&q| {
            let st = status(&self.plan, q, &now);
            st.power == Power::On && st.next_off.is_some_and(|(start, _)| start * 60 - now.abs_sec() <= 600)
        });
        let unix_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let ms = if close { (1000 - unix_ms % 1000) as u32 + 5 } else { (60_000 - unix_ms % 60_000) as u32 + 25 };
        unsafe {
            SetTimer(Some(self.host), TIMER_TICK, ms, None);
        }
    }

    pub fn show_toast(&mut self, t: &Toast) {
        self.toast_url = t.url;
        self.toast_at = unsafe { GetTickCount64() };
        let dpi = sys::dpi_of(sys::primary_monitor());
        self.tray.toast(&self.gfx, &t.title, &t.body, t.icon, dpi);
    }

    /// Notifications are shown one by one, a few seconds apart.
    fn queue_toast(&mut self, t: Toast) {
        self.toasts.push(t);
        if self.toasts.len() == 1 {
            self.next_toast();
        }
    }

    fn next_toast(&mut self) {
        if self.toasts.is_empty() {
            return;
        }
        let t = self.toasts.remove(0);
        self.show_toast(&t);
        if !self.toasts.is_empty() {
            unsafe {
                SetTimer(Some(self.host), TIMER_TOAST, 6000, None);
            }
        }
    }

    pub fn refresh_now(&mut self) {
        self.sync.busy = true;
        let _ = self.worker.send(Cmd::Refresh);
        self.refresh_flyout();
    }

    /// Replaces the watched queues.
    pub fn set_queues(&mut self, mut qs: Vec<usize>) {
        qs.sort_unstable();
        qs.dedup();
        self.cfg.queues = qs;
        if self.cfg.addr_queue.is_some_and(|q| !self.cfg.queues.contains(&q)) {
            self.cfg.addr_queue = None;
        }
        self.cfg.save();
        self.queues_changed();
    }

    /// A queue was found for the saved address (search or the daily re-check).
    pub fn apply_address_queue(&mut self, q: usize) -> AddrOutcome {
        let outcome = self.cfg.apply_address_queue(q);
        self.cfg.address_checked = kyiv::now().date.iso();
        self.cfg.save();
        if outcome != AddrOutcome::Already {
            self.queues_changed();
        }
        outcome
    }

    fn queues_changed(&mut self) {
        let now = kyiv::now();
        self.notifier.reset();
        self.notifier.plan_updated(&self.plan, &self.cfg, &now);
        self.tick();
        self.refresh_flyout();
        self.refresh_settings();
    }

    fn on_worker(&mut self, ev: Event) {
        let now = kyiv::now();
        match ev {
            Event::Synced(f) => {
                self.sync = SyncState { busy: false, last_ok: Some(now.unix), error: None, retry_at: None };
                let days = self.plan.merge(f.days, now.date);
                let changed =
                    days != self.plan.days || f.notice != self.plan.notice || f.published != self.plan.published;
                if changed {
                    self.plan.days = days;
                    self.plan.notice = f.notice;
                    self.plan.published = f.published;
                    self.plan.prune(now.date);
                    config::save_plan(&self.plan, &self.cfg.region);
                    for t in self.notifier.plan_updated(&self.plan, &self.cfg, &now) {
                        self.queue_toast(t);
                    }
                }
                self.tick();
                self.refresh_flyout();
                if changed {
                    self.refresh_settings();
                }
                if !self.trimmed && self.flyout.is_none() && self.settings.is_none() {
                    self.trimmed = true;
                    sys::trim_memory();
                }
            }
            Event::Failed { error, retry_secs } => {
                self.sync.busy = false;
                self.sync.error = Some(error);
                self.sync.retry_at = (retry_secs > 0).then_some(now.unix + retry_secs as i64);
                self.update_tray_at(&now);
                self.refresh_flyout();
            }
            Event::Update(result) => self.update_checked(result),
            Event::Lookup { id: 0, result } => self.background_lookup_done(result),
            Event::Lookup { id, result } => self.lookup_done(id, result),
        }
    }

    /// Queues found by address are re-checked once a day: the operator sometimes moves
    /// streets between queues.
    fn recheck_address(&mut self, now: &Now) {
        let c = &self.cfg;
        if (c.addr_queue.is_none() && !c.addr_pending)
            || c.city.is_empty()
            || c.street.is_empty()
            || self.background_lookup
            || c.address_checked == now.date.iso()
            || self.sync.last_ok.is_none()
            || self.anim_time() < 120.0
        {
            return;
        }
        self.background_lookup = true;
        self.cfg.address_checked = now.date.iso();
        self.cfg.save();
        let _ = self.worker.send(Cmd::Lookup { id: 0, city: self.cfg.city.clone(), street: self.cfg.street.clone() });
    }

    fn background_lookup_done(&mut self, result: Result<Vec<AddrRow>, LookupError>) {
        self.background_lookup = false;
        let Ok(rows) = result else { return };
        let verdict = providers::verdict(&rows, &self.cfg.house);
        if self.cfg.addr_pending {
            // The search the site turned away went through at last.
            self.cfg.addr_pending = false;
            self.cfg.save();
            if let Verdict::Queue(q) = verdict {
                let outcome = self.apply_address_queue(q);
                if outcome != AddrOutcome::Already {
                    let what = if outcome == AddrOutcome::Selected {
                        "стежимо за нею"
                    } else {
                        "додали до ваших черг"
                    };
                    self.queue_toast(Toast {
                        title: format!("За вашою адресою — черга {}", QUEUES[q]),
                        body: format!("{}, {}: {what}", self.cfg.city, self.cfg.street),
                        icon: IconState::On,
                        url: None,
                    });
                }
            }
            return;
        }
        if let Verdict::Queue(q) = verdict
            && let Some(old) = self.cfg.addr_queue
            && old != q
            && let AddrOutcome::Replaced(_) = self.apply_address_queue(q)
        {
            self.queue_toast(Toast {
                title: format!("Ваша черга тепер {}", QUEUES[q]),
                body: format!(
                    "За даними обленерго для адреси {}, {} (раніше — {})",
                    self.cfg.city, self.cfg.street, QUEUES[old]
                ),
                icon: IconState::On,
                url: None,
            });
        }
    }

    fn reap(&mut self) {
        unsafe {
            if self.flyout.as_ref().is_some_and(|f| !IsWindow(Some(f.s.hwnd)).as_bool()) {
                self.flyout = None;
            }
            if self.settings.as_ref().is_some_and(|s| !IsWindow(Some(s.s.hwnd)).as_bool()) {
                self.settings = None;
            }
        }
        if self.flyout.is_none() && self.settings.is_none() {
            sys::trim_memory();
            self.install_update();
        }
    }

    /// Twice a day: is there a newer version? The answer comes back as `Event::Update`.
    fn check_update(&mut self, now: &Now) {
        if let Some(Upgrade::Ready(_)) = self.upgrade {
            return self.install_update();
        }
        if !self.cfg.auto_update || now.unix < self.next_update {
            return;
        }
        self.next_update = now.unix + update::CHECK_EVERY.as_secs() as i64;
        let _ = self.worker.send(Cmd::CheckUpdate);
    }

    fn update_checked(&mut self, result: Result<Option<Found>, String>) {
        match result {
            Ok(Some(Found::Ready(u))) => {
                self.upgrade = Some(Upgrade::Ready(u));
                self.install_update();
                self.paint_settings();
            }
            Ok(Some(Found::Manual(version))) => self.offer_update(version),
            Ok(None) => {}
            // No network yet, or GitHub is down: again in an hour.
            Err(_) => self.next_update = kyiv::now().unix + 3600,
        }
    }

    /// A newer version this copy cannot put in place: one notification per version, and a
    /// download link in the settings.
    fn offer_update(&mut self, version: String) {
        if self.cfg.update_offered != version {
            self.cfg.update_offered = version.clone();
            self.cfg.save();
            self.queue_toast(Toast {
                title: format!("Вийшла нова версія Світла — {version}"),
                body: "Оновіть її вручну: натисніть, щоб завантажити з GitHub".into(),
                icon: IconState::On,
                url: Some(update::RELEASES),
            });
        }
        self.upgrade = Some(Upgrade::Manual(version));
        self.paint_settings();
    }

    /// Nothing of the app is in use: no panel, settings, menu or fresh notification.
    fn idle(&self) -> bool {
        let mut gti = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        let menu = unsafe { GetGUIThreadInfo(GetCurrentThreadId(), &mut gti) }.is_ok()
            && (gti.flags & (GUI_INMENUMODE | GUI_POPUPMENUMODE)).0 != 0;
        let toast = unsafe { GetTickCount64() }.saturating_sub(self.toast_at) < 60_000;
        !menu && !toast && self.toasts.is_empty() && !self.flyout_visible() && self.settings.is_none()
    }

    /// Puts a downloaded version in place and hands over to it, once nothing is in use.
    fn install_update(&mut self) {
        let Some(Upgrade::Ready(u)) = &self.upgrade else { return };
        if !self.idle() {
            return;
        }
        match update::install(u) {
            Ok(()) => self.quit(),
            Err(_) => {
                let version = u.version.clone();
                self.offer_update(version);
            }
        }
    }

    fn theme_changed(&mut self) {
        let pal = theme::app_palette();
        if !std::ptr::eq(pal, self.pal) {
            self.pal = pal;
            sys::flush_menu_themes();
            if self.flyout_visible() {
                self.hide_flyout();
            }
            self.settings_theme_changed();
        }
        self.update_tray();
    }

    pub fn context_menu(&mut self, pt: POINT) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let items: [(usize, PCWSTR); 7] = [
                (1, w!("Відкрити панель")),
                (2, w!("Оновити графік")),
                (0, PCWSTR::null()),
                (3, w!("Налаштування…")),
                (4, w!("Графік на сайті обленерго")),
                (0, PCWSTR::null()),
                (5, w!("Вийти")),
            ];
            for (id, label) in items {
                let flags = if id == 0 { MF_SEPARATOR } else { MF_STRING };
                let _ = AppendMenuW(menu, flags, id, label);
            }
            let _ = SetMenuDefaultItem(menu, 1, 0);
            let _ = SetForegroundWindow(self.host);
            let cmd = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, pt.x, pt.y, self.host, None);
            let _ = PostMessageW(Some(self.host), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            match cmd.0 {
                1 => self.show_flyout(Some(pt), false),
                2 => self.refresh_now(),
                3 => self.open_settings(),
                4 => sys::open_url(providers::site_url(&self.cfg.region)),
                5 => self.quit(),
                _ => {}
            }
        }
    }

    fn quit(&mut self) {
        self.cfg.save();
        let _ = self.worker.send(Cmd::Quit);
        self.drop_labels();
        self.tray.remove();
        unsafe {
            if let Some(s) = self.settings.as_ref() {
                let _ = DestroyWindow(s.s.hwnd);
            }
            if let Some(f) = self.flyout.as_ref() {
                let _ = DestroyWindow(f.s.hwnd);
            }
            PostQuitMessage(0);
        }
    }

    fn on_tray(&mut self, wp: WPARAM, lp: LPARAM) {
        let event = (lp.0 & 0xFFFF) as u32;
        let pt = POINT { x: (wp.0 & 0xFFFF) as i16 as i32, y: ((wp.0 >> 16) & 0xFFFF) as i16 as i32 };
        match event {
            NIN_SELECT | NIN_KEYSELECT => self.toggle_flyout(Some(pt)),
            WM_CONTEXTMENU => self.context_menu(pt),
            NIN_BALLOONUSERCLICK => match self.toast_url {
                Some(url) => sys::open_url(url),
                None => self.show_flyout(None, false),
            },
            _ => {}
        }
    }

    fn host_msg(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_TRAY => self.on_tray(wp, lp),
            WM_TIMER => match wp.0 {
                TIMER_TICK => self.tick(),
                TIMER_PROMOTE => {
                    self.promote_tries += 1;
                    if sys::promote_tray_icon() || self.promote_tries >= 10 {
                        self.cfg.tray_promoted = true;
                        self.cfg.save();
                        unsafe {
                            let _ = KillTimer(Some(self.host), TIMER_PROMOTE);
                        }
                    }
                }
                TIMER_TOAST => {
                    unsafe {
                        let _ = KillTimer(Some(self.host), TIMER_TOAST);
                    }
                    self.next_toast();
                }
                _ => {}
            },
            WM_SHOW_PANEL => self.show_flyout(None, false),
            WM_REAP => self.reap(),
            WM_LABEL_LAYOUT => self.label_layout(),
            WM_LABEL_CLOCK => self.label_clock(HWND(wp.0 as _), lp.0 as i32),
            WM_POWERBROADCAST => {
                // Resumed from sleep: the schedule may have changed meanwhile.
                if wp.0 as u32 == PBT_APMRESUMEAUTOMATIC || wp.0 == 7 {
                    let _ = self.worker.send(Cmd::Refresh);
                    self.tick();
                }
                return Some(LRESULT(1));
            }
            WM_SETTINGCHANGE => {
                let what = PCWSTR(lp.0 as *const u16);
                if !what.is_null() && unsafe { what.to_string() }.is_ok_and(|s| s == "ImmersiveColorSet") {
                    self.theme_changed();
                } else {
                    // Taskbar size or alignment may have changed.
                    self.label_layout();
                }
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => self.update_tray(),
            WM_ENDSESSION => self.cfg.save(),
            // `taskkill` without /F, installers: leave cleanly, without a ghost tray icon.
            WM_CLOSE => self.quit(),
            m if m == self.taskbar_created && m != 0 => {
                // Explorer restarted: the icon and the taskbar text are gone with it.
                self.tray.reset();
                self.drop_labels();
                self.update_tray();
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

unsafe extern "system" fn host_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_WORKER {
            let ev = Box::from_raw(lp.0 as *mut Event);
            if let Some(app) = try_app() {
                app.on_worker(*ev);
            }
            return LRESULT(0);
        }
        if let Some(app) = try_app()
            && let Some(r) = app.host_msg(msg, wp, lp)
        {
            return r;
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}
