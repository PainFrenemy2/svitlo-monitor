//! Installer and uninstaller, built into the app itself: the downloaded exe, started by
//! hand from anywhere but its install folder, shows a small window and puts itself into
//! `%LOCALAPPDATA%\Programs\Svitlo` (no administrator rights), with a Start menu shortcut,
//! an entry in "Installed apps" and the autostart the user chose. The same exe started with
//! `--uninstall` (from "Installed apps") removes all of it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicPtr, Ordering};

use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::UpdateWindow;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IPersistFile};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteTreeW};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessW, OpenProcess, PROCESS_INFORMATION, PROCESS_SYNCHRONIZE, STARTUPINFOW,
    WaitForSingleObject,
};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, FOLDERID_UserProgramFiles, IShellLinkW, KNOWN_FOLDER_FLAG,
    SHGetKnownFolderPath, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{GUID, HSTRING, Interface, PCWSTR, PWSTR, w};

use crate::app::{self, HOST_CLASS};
use crate::gfx::{Align, Font, Gfx, Rect};
use crate::sys;
use crate::theme::{self, Palette};
use crate::ui::{BODY, Btn, CAPTION, SMALL, Ui};
use crate::update;
use crate::win::Surface;

const CLASS: PCWSTR = w!("SvitloMonitorSetup");
const UNINSTALL_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\SvitloMonitor");
const EXE: &str = "SvitloMonitor.exe";
const LINK: &str = "Світло.lnk";
const VERSION: &str = env!("CARGO_PKG_VERSION");

pub const W: f32 = 460.0;

// ---------------------------------------------------------------- where things go

fn known_folder(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s.map(PathBuf::from)
    }
}

/// `%LOCALAPPDATA%\Programs\Svitlo`.
pub fn install_dir() -> Option<PathBuf> {
    known_folder(&FOLDERID_UserProgramFiles).map(|d| d.join("Svitlo"))
}

pub fn installed_exe() -> Option<PathBuf> {
    install_dir().map(|d| d.join(EXE))
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.as_os_str().to_string_lossy().eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
}

/// This process runs from the install folder.
pub fn is_installed_copy() -> bool {
    match (std::env::current_exe(), installed_exe()) {
        (Ok(me), Some(inst)) => same_path(&me, &inst),
        _ => false,
    }
}

/// Another copy is installed: the autostart entry belongs to it, not to this one.
pub fn installed_elsewhere() -> bool {
    installed_exe().is_some_and(|e| e.exists()) && !is_installed_copy()
}

/// A build run from the source tree is never treated as a download to install.
fn is_dev_build() -> bool {
    std::env::current_exe()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .is_ok_and(|e| e.contains("\\target\\debug\\") || e.contains("\\target\\release\\"))
}

/// Started by hand (no arguments) from a downloaded copy: show the installer.
pub fn wanted(args: &[String]) -> bool {
    args.is_empty() && !is_installed_copy() && !is_dev_build()
}

fn installed_version() -> Option<String> {
    installed_exe().filter(|e| e.exists())?;
    sys::reg_string(HKEY_CURRENT_USER, UNINSTALL_KEY, w!("DisplayVersion"))
}

/// The entry in "Installed apps". Rewritten by the installed copy at every start, so the
/// version shown follows self-updates.
pub fn register_entry() {
    let (Some(dir), Some(exe)) = (install_dir(), installed_exe()) else { return };
    let (dir, exe) = (dir.to_string_lossy().into_owned(), exe.to_string_lossy().into_owned());
    let size_kb = std::fs::metadata(&exe).map_or(1000, |m| (m.len() / 1024) as u32);
    let k = UNINSTALL_KEY;
    sys::reg_set_string(HKEY_CURRENT_USER, k, w!("DisplayName"), "Світло");
    sys::reg_set_string(HKEY_CURRENT_USER, k, w!("DisplayVersion"), VERSION);
    sys::reg_set_string(HKEY_CURRENT_USER, k, w!("Publisher"), "PainFrenemy2");
    sys::reg_set_string(HKEY_CURRENT_USER, k, w!("DisplayIcon"), &format!("{exe},0"));
    sys::reg_set_string(HKEY_CURRENT_USER, k, w!("InstallLocation"), &dir);
    sys::reg_set_string(HKEY_CURRENT_USER, k, w!("UninstallString"), &format!("\"{exe}\" --uninstall"));
    sys::reg_set_string(HKEY_CURRENT_USER, k, w!("URLInfoAbout"), crate::settings::REPO);
    sys::reg_set_dword(HKEY_CURRENT_USER, k, w!("EstimatedSize"), size_kb);
    sys::reg_set_dword(HKEY_CURRENT_USER, k, w!("NoModify"), 1);
    sys::reg_set_dword(HKEY_CURRENT_USER, k, w!("NoRepair"), 1);
}

fn shortcut(lnk: &Path, target: &Path) -> Result<(), String> {
    let dir = target.parent().unwrap_or(target);
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|e| e.message())?;
        link.SetPath(&HSTRING::from(target.as_os_str())).map_err(|e| e.message())?;
        link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str())).map_err(|e| e.message())?;
        link.SetDescription(w!("Графік відключень світла на панелі завдань")).map_err(|e| e.message())?;
        link.SetIconLocation(&HSTRING::from(target.as_os_str()), 0).map_err(|e| e.message())?;
        let file: IPersistFile = link.cast().map_err(|e| e.message())?;
        file.Save(&HSTRING::from(lnk.as_os_str()), true).map_err(|e| e.message())
    }
}

fn start_menu_link() -> Option<PathBuf> {
    known_folder(&FOLDERID_Programs).map(|d| d.join(LINK))
}

fn desktop_link() -> Option<PathBuf> {
    known_folder(&FOLDERID_Desktop).map(|d| d.join(LINK))
}

/// Asks a running copy (installed or not) to quit, and waits for it.
fn close_running() {
    unsafe {
        let Ok(h) = FindWindowW(HOST_CLASS, PCWSTR::null()) else { return };
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let process = OpenProcess(PROCESS_SYNCHRONIZE, false, pid);
        let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
        if let Ok(p) = process {
            WaitForSingleObject(p, 10_000);
            let _ = CloseHandle(p);
        }
    }
}

fn install(autostart: bool, desktop: bool) -> Result<PathBuf, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = install_dir().ok_or("не знайшлася папка програм")?;
    let exe = dir.join(EXE);
    close_running();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    if !same_path(&me, &exe) {
        if exe.exists() {
            // A copy that did not quit still holds its file: move it aside.
            update::swap(&exe, &me)?;
        } else {
            std::fs::copy(&me, &exe).map_err(|e| e.to_string())?;
        }
    }
    if let Some(l) = start_menu_link() {
        shortcut(&l, &exe)?;
    }
    if let Some(l) = desktop_link() {
        if desktop {
            shortcut(&l, &exe)?;
        } else {
            let _ = std::fs::remove_file(l);
        }
    }
    register_entry();
    sys::set_autostart_to(&exe.to_string_lossy(), autostart);
    Ok(exe)
}

fn uninstall(wipe: bool) {
    close_running();
    sys::forget_autostart();
    for l in [start_menu_link(), desktop_link()].into_iter().flatten() {
        let _ = std::fs::remove_file(l);
    }
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, UNINSTALL_KEY);
    }
    // The folders go once this process has quit (it runs from one of them): see `run`.
    let mut dirs: Vec<PathBuf> = install_dir().into_iter().collect();
    dirs.push(crate::config::local_dir());
    if wipe {
        dirs.push(crate::config::roaming_dir());
    }
    REMOVE.store(Box::into_raw(Box::new(dirs)), Ordering::Release);
}

static REMOVE: AtomicPtr<Vec<PathBuf>> = AtomicPtr::new(std::ptr::null_mut());

/// Deletes folders after this process quits, with a hidden `cmd` that waits two seconds.
fn remove_later(dirs: &[PathBuf]) {
    let Ok(system) = std::env::var("SystemRoot") else { return };
    let cmd = format!("{system}\\System32\\cmd.exe");
    let mut line = format!("\"{cmd}\" /d /c ping -n 3 127.0.0.1 >nul");
    for d in dirs {
        line.push_str(&format!(" & rmdir /s /q \"{}\"", d.display()));
    }
    let app: Vec<u16> = cmd.encode_utf16().chain([0]).collect();
    let cwd: Vec<u16> = system.encode_utf16().chain([0]).collect();
    let mut line: Vec<u16> = line.encode_utf16().chain([0]).collect();
    let si = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut pi = PROCESS_INFORMATION::default();
    unsafe {
        if CreateProcessW(
            PCWSTR(app.as_ptr()),
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NO_WINDOW,
            None,
            PCWSTR(cwd.as_ptr()),
            &si,
            &mut pi,
        )
        .is_ok()
        {
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
        }
    }
}

// ---------------------------------------------------------------- the window

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Install,
    Uninstall,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Stage {
    Ask,
    Busy,
    Done,
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    Autostart,
    Desktop,
    Wipe,
    Go,
    Second,
}

/// Everything the window shows.
pub struct View<'a> {
    pub mode: Mode,
    /// Version already installed, if any.
    pub installed: Option<&'a str>,
    pub autostart: bool,
    pub desktop: bool,
    pub wipe: bool,
    pub stage: &'a Stage,
}

impl View<'_> {
    /// The same or a newer version is installed: offer to open it.
    fn up_to_date(&self) -> bool {
        self.installed.and_then(update::parse_version) >= update::parse_version(VERSION)
    }

    /// The window's height for what it shows: the whole form to install, less to open or
    /// to remove.
    pub fn height(&self) -> f32 {
        match self.mode {
            Mode::Install if self.up_to_date() => 240.0,
            Mode::Install => 350.0,
            Mode::Uninstall => 290.0,
        }
    }
}

fn toggle_row(ui: &mut Ui<Hit>, y: f32, label: &str, note: &str, on: bool, hit: Hit) {
    let p = ui.p;
    ui.zone(Rect::new(26.0, y - 8.0, W - 52.0, 48.0), hit);
    ui.text(label, Rect::new(32.0, y - 2.0, W - 120.0, 22.0), BODY, p.text, Align::Start);
    ui.text(note, Rect::new(32.0, y + 19.0, W - 120.0, 16.0), CAPTION, p.text3, Align::Start);
    ui.toggle(W - 32.0 - 40.0, y + 6.0, on, hit);
}

pub fn paint(ui: &mut Ui<Hit>, v: &View) {
    let p = ui.p;
    ui.fill(Rect::new(0.0, 0.0, 4000.0, 4000.0), p.bg);
    if let Some(c) = ui.canvas() {
        c.logo(32.0, 30.0, 52.0);
    }
    let (title, caption) = match (v.mode, v.stage) {
        (Mode::Install, Stage::Done) => ("Світло встановлено".to_string(), "Запускаю…".to_string()),
        (Mode::Install, _) => (
            "Світло".to_string(),
            match v.installed {
                Some(old) if v.up_to_date() => format!("Версія {old} уже встановлена"),
                Some(old) => format!("Оновлення {old} → {VERSION}"),
                None => format!("Графік відключень на панелі завдань · {VERSION}"),
            },
        ),
        (Mode::Uninstall, Stage::Done) => ("Світло видалено".to_string(), "Дякуємо, що користувалися!".to_string()),
        (Mode::Uninstall, _) => ("Видалити Світло?".to_string(), format!("Версія {VERSION}")),
    };
    ui.text(&title, Rect::new(100.0, 30.0, W - 132.0, 30.0), Font::display(22.0, 600), p.text, Align::Start);
    ui.text(&caption, Rect::new(100.0, 62.0, W - 132.0, 18.0), SMALL, p.text2, Align::Start);

    let busy = *v.stage == Stage::Busy;
    let done = *v.stage == Stage::Done;
    let open_only = v.mode == Mode::Install && v.up_to_date();
    let note = match (v.mode, v.stage) {
        (_, Stage::Failed(e)) => Some((format!("Не вдалося: {e}"), p.orange)),
        (Mode::Install, _) if open_only => Some((
            "Світло відкривається з меню «Пуск», а видаляється в «Установлених програмах» Windows.".to_string(),
            p.text3,
        )),
        (Mode::Install, _) if !done => Some((
            "Без прав адміністратора. Світло з’явиться в меню «Пуск» і в «Установлених програмах».".to_string(),
            p.text3,
        )),
        (Mode::Uninstall, Stage::Ask | Stage::Busy) => {
            Some(("Програму, ярлики й автозапуск буде видалено.".to_string(), p.text3))
        }
        _ => None,
    };
    if !done {
        match v.mode {
            Mode::Install if !open_only => {
                toggle_row(
                    ui,
                    112.0,
                    "Запускати разом із Windows",
                    "Можна змінити в налаштуваннях або в Диспетчері завдань",
                    v.autostart,
                    Hit::Autostart,
                );
                toggle_row(
                    ui,
                    166.0,
                    "Ярлик на робочому столі",
                    "У меню «Пуск» він буде завжди",
                    v.desktop,
                    Hit::Desktop,
                );
            }
            Mode::Uninstall => {
                toggle_row(
                    ui,
                    112.0,
                    "Видалити також налаштування",
                    "Черги, адресу й інші параметри",
                    v.wipe,
                    Hit::Wipe,
                );
            }
            Mode::Install => {}
        }
    }
    if let Some((text, color)) = note {
        let y = match v.mode {
            Mode::Install if open_only => 116.0,
            Mode::Install => 226.0,
            Mode::Uninstall => 170.0,
        };
        ui.para(&text, 32.0, y, W - 64.0, SMALL, color);
    }

    let by = v.height() - 32.0 - 38.0;
    let main = Rect::new(W - 32.0 - 150.0, by, 150.0, 38.0);
    let second = Rect::new(main.x - 12.0 - 140.0, by, 140.0, 38.0);
    let label = match (v.mode, v.stage) {
        (_, Stage::Done) => "Закрити",
        (Mode::Install, Stage::Busy) => "Встановлюю…",
        (Mode::Install, _) if open_only => "Відкрити",
        (Mode::Install, _) if v.installed.is_some() => "Оновити",
        (Mode::Install, _) => "Встановити",
        (Mode::Uninstall, Stage::Busy) => "Видаляю…",
        (Mode::Uninstall, _) => "Видалити",
    };
    if !(v.mode == Mode::Install && done) {
        ui.button(main, label, Btn::Accent, Hit::Go, !busy);
    }
    if !done {
        let second_label = if open_only { "Перевстановити" } else { "Скасувати" };
        ui.button(second, second_label, Btn::Subtle, Hit::Second, !busy);
    }
}

struct Setup {
    s: Surface<Hit>,
    gfx: Gfx,
    pal: &'static Palette,
    mode: Mode,
    installed: Option<String>,
    autostart: bool,
    desktop: bool,
    wipe: bool,
    stage: Stage,
}

static STATE: AtomicPtr<Setup> = AtomicPtr::new(std::ptr::null_mut());

fn state() -> Option<&'static mut Setup> {
    // SAFETY: set once before the window is shown, freed after the message loop; UI thread only.
    unsafe { STATE.load(Ordering::Acquire).as_mut() }
}

impl Setup {
    fn paint(&mut self) {
        let v = View {
            mode: self.mode,
            installed: self.installed.as_deref(),
            autostart: self.autostart,
            desktop: self.desktop,
            wipe: self.wipe,
            stage: &self.stage,
        };
        let Setup { s, gfx, pal, .. } = self;
        s.paint(gfx, pal, |ui| paint(ui, &v));
    }

    /// Shows the new stage right away (the work that follows blocks the message loop).
    fn show(&mut self, stage: Stage) {
        self.stage = stage;
        self.s.invalidate();
        unsafe {
            let _ = UpdateWindow(self.s.hwnd);
        }
    }

    fn close(&self) {
        unsafe {
            let _ = PostMessageW(Some(self.s.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }

    fn click(&mut self, hit: Hit) {
        let open_only = self.mode == Mode::Install
            && self.installed.as_deref().and_then(update::parse_version) >= update::parse_version(VERSION);
        match (hit, &self.stage) {
            (_, Stage::Busy) => {}
            (Hit::Autostart, _) => self.autostart = !self.autostart,
            (Hit::Desktop, _) => self.desktop = !self.desktop,
            (Hit::Wipe, _) => self.wipe = !self.wipe,
            (Hit::Go, Stage::Done) => self.close(),
            (Hit::Go, _) if open_only => {
                if let Some(exe) = installed_exe() {
                    let _ = update::start(&exe, "");
                }
                self.close();
            }
            (Hit::Second, _) if !open_only => self.close(),
            (Hit::Go | Hit::Second, _) => match self.mode {
                Mode::Install => {
                    self.show(Stage::Busy);
                    match install(self.autostart, self.desktop) {
                        Ok(exe) => {
                            self.show(Stage::Done);
                            let _ = update::start(&exe, "--installed");
                            self.close();
                        }
                        Err(e) => self.show(Stage::Failed(e)),
                    }
                }
                Mode::Uninstall => {
                    self.show(Stage::Busy);
                    uninstall(self.wipe);
                    self.show(Stage::Done);
                }
            },
        }
        self.s.invalidate();
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let Some(st) = state() else { return DefWindowProcW(hwnd, msg, wp, lp) };
        match msg {
            WM_PAINT => st.paint(),
            WM_MOUSEMOVE => {
                if st.s.mouse_move(lp, false) {
                    st.s.invalidate();
                }
            }
            WM_MOUSELEAVE => st.s.mouse_leave(),
            WM_LBUTTONDOWN => st.s.button_down(lp),
            WM_LBUTTONUP => {
                if let Some(h) = st.s.button_up(lp) {
                    st.click(h);
                }
            }
            WM_SETCURSOR if (lp.0 & 0xFFFF) as u32 == HTCLIENT => {
                st.s.set_cursor();
                return LRESULT(1);
            }
            WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => st.close(),
            WM_KEYDOWN if wp.0 == VK_RETURN.0 as usize => st.click(Hit::Go),
            WM_DPICHANGED => {
                st.s.set_dpi((wp.0 >> 16) as u32);
                let r = &*(lp.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            WM_SIZE => st.s.resized(),
            WM_DESTROY => PostQuitMessage(0),
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        LRESULT(0)
    }
}

/// Runs the installer or the uninstaller until its window closes.
pub fn run(mode: Mode) {
    let Ok(gfx) = Gfx::new() else { return };
    unsafe {
        let instance = GetModuleHandleW(None).map(Into::into).unwrap_or_default();
        app::register_class(instance, CLASS, Some(proc), true);
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let mons = sys::monitors();
        let handle = sys::monitor_at(pt);
        let Some(mon) = mons.iter().find(|m| m.handle == handle).or(mons.first()).cloned() else { return };
        let dpi = mon.dpi();
        let k = dpi as f32 / 96.0;
        let installed = installed_version();
        let ask = Stage::Ask;
        let first =
            View { mode, installed: installed.as_deref(), autostart: false, desktop: false, wipe: false, stage: &ask };
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let height = first.height();
        let mut rc = RECT { left: 0, top: 0, right: (W * k).round() as i32, bottom: (height * k).round() as i32 };
        let _ = AdjustWindowRectExForDpi(&mut rc, style, false, WINDOW_EX_STYLE(0), dpi);
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        let work = mon.work;
        let x = work.left + (work.right - work.left - w) / 2;
        let y = work.top + (work.bottom - work.top - h) / 2;
        let title = if mode == Mode::Install {
            w!("Встановлення Світла")
        } else {
            w!("Видалення Світла")
        };
        let Ok(hwnd) =
            CreateWindowExW(WINDOW_EX_STYLE(0), CLASS, title, style, x, y, w, h, None, None, Some(instance), None)
        else {
            return;
        };
        let pal = theme::app_palette();
        crate::settings::set_caption_colors(hwnd, pal);
        let fresh = installed.is_none();
        let st = Box::new(Setup {
            s: Surface::new(hwnd),
            gfx,
            pal,
            mode,
            installed,
            autostart: fresh || sys::autostart_enabled(),
            desktop: desktop_link().is_some_and(|l| l.exists()),
            wipe: false,
            stage: Stage::Ask,
        });
        STATE.store(Box::into_raw(st), Ordering::Release);
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        drop(Box::from_raw(STATE.swap(std::ptr::null_mut(), Ordering::AcqRel)));
        let remove = REMOVE.swap(std::ptr::null_mut(), Ordering::AcqRel);
        if !remove.is_null() {
            remove_later(&Box::from_raw(remove));
        }
    }
}
