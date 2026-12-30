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
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Programs, FOLDERID_UserProgramFiles, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST,
    FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellItem, IShellLinkW, KNOWN_FOLDER_FLAG,
    SHCreateItemFromParsingName, SHGetKnownFolderPath, SIGDN_FILESYSPATH, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{GUID, HSTRING, Interface, PCWSTR, PWSTR, w};

use crate::app::{self, HOST_CLASS};
use crate::config;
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
const FOLDER: &str = "Svitlo";
const VERSION: &str = env!("CARGO_PKG_VERSION");

const FILES: [&str; 7] = [
    EXE,
    "SvitloMonitor.exe.old",
    "SvitloMonitor.update-check",
    "settings.ini",
    "settings.tmp",
    "plan.txt",
    "plan.tmp",
];
const SUBDIRS: [&str; 2] = ["update", "web"];

pub const W: f32 = 460.0;

fn known_folder(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s.map(PathBuf::from)
    }
}

pub fn default_dir() -> Option<PathBuf> {
    known_folder(&FOLDERID_UserProgramFiles).map(|d| d.join(FOLDER))
}

pub fn install_dir() -> Option<PathBuf> {
    sys::reg_string(HKEY_CURRENT_USER, UNINSTALL_KEY, w!("InstallLocation"))
        .filter(|d| !d.trim().is_empty())
        .map(PathBuf::from)
        .or_else(default_dir)
}

pub fn installed_exe() -> Option<PathBuf> {
    install_dir().map(|d| d.join(EXE))
}

fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.as_os_str().to_string_lossy().trim_end_matches('\\').to_lowercase();
    norm(a) == norm(b)
}

pub fn is_installed_copy() -> bool {
    match (std::env::current_exe(), installed_exe()) {
        (Ok(me), Some(inst)) => same_path(&me, &inst),
        _ => false,
    }
}

pub fn home() -> Option<PathBuf> {
    if !is_installed_copy() {
        return None;
    }
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}

pub fn installed_elsewhere() -> bool {
    installed_exe().is_some_and(|e| e.exists()) && !is_installed_copy()
}

fn is_dev_build() -> bool {
    std::env::current_exe()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .is_ok_and(|e| e.contains("\\target\\debug\\") || e.contains("\\target\\release\\"))
}

pub fn wanted(args: &[String]) -> bool {
    args.is_empty() && !is_installed_copy() && !is_dev_build()
}

pub fn target_for(picked: &Path) -> PathBuf {
    let name = picked.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let own = name == "svitlo" || name == "світло";
    let empty = picked.parent().is_some() && std::fs::read_dir(picked).is_ok_and(|mut d| d.next().is_none());
    if own || empty { picked.to_path_buf() } else { picked.join(FOLDER) }
}

pub fn writable(dir: &Path) -> bool {
    let mut d = dir;
    while !d.is_dir() {
        match d.parent() {
            Some(p) => d = p,
            None => return false,
        }
    }
    let probe = d.join(format!(".svitlo-{}.tmp", std::process::id()));
    let ok = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

fn dir_problem(dir: &Path) -> Option<String> {
    (!writable(dir)).then(|| "Сюди можна писати лише з правами адміністратора. Оберіть іншу папку".to_string())
}

fn pick_folder(owner: HWND, start: &Path) -> Option<PathBuf> {
    unsafe {
        let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dlg.GetOptions().ok()?;
        dlg.SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST).ok()?;
        let _ = dlg.SetTitle(w!("Куди встановити Світло"));
        let _ = dlg.SetOkButtonLabel(w!("Обрати папку"));
        let mut at = start;
        while !at.is_dir() {
            at = at.parent()?;
        }
        if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(at.as_os_str()), None) {
            let _ = dlg.SetFolder(&item);
        }
        dlg.Show(Some(owner)).ok()?;
        let name = dlg.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = name.to_string().ok();
        CoTaskMemFree(Some(name.0 as _));
        path.map(PathBuf::from)
    }
}

fn installed_version() -> Option<String> {
    installed_exe().filter(|e| e.exists())?;
    sys::reg_string(HKEY_CURRENT_USER, UNINSTALL_KEY, w!("DisplayVersion"))
}

fn write_entry(dir: &Path) {
    let exe = dir.join(EXE);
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

pub fn register_entry() {
    if let Some(home) = home() {
        write_entry(&home);
    }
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

fn remove_install(dir: &Path) {
    for f in FILES {
        let _ = std::fs::remove_file(dir.join(f));
    }
    for d in SUBDIRS {
        let p = dir.join(d);
        if p.exists() {
            sys::remove_tree(&p);
        }
    }
    let _ = std::fs::remove_dir(dir);
}

fn install(dir: &Path, autostart: bool, desktop: bool) -> Result<PathBuf, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = dir.join(EXE);
    let before = installed_exe().filter(|e| e.exists()).and_then(|e| e.parent().map(Path::to_path_buf));
    close_running();
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    if !same_path(&me, &exe) {
        if exe.exists() {
            update::swap(&exe, &me)?;
        } else {
            std::fs::copy(&me, &exe).map_err(|e| e.to_string())?;
        }
    }
    let sources: Vec<PathBuf> = before.iter().cloned().chain([config::roaming_dir(), config::local_dir()]).collect();
    for name in ["settings.ini", "plan.txt"] {
        for from in &sources {
            config::adopt_file(name, from, dir);
        }
    }
    if let Some(old) = before.filter(|b| !same_path(b, dir)) {
        remove_install(&old);
    }
    if config::local_dir().exists() {
        sys::remove_tree(&config::local_dir());
    }
    if config::roaming_dir().exists() && dir.join("settings.ini").exists() {
        sys::remove_tree(&config::roaming_dir());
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
    write_entry(dir);
    sys::set_autostart_to(&exe.to_string_lossy(), autostart);
    Ok(exe)
}

fn uninstall() {
    let dir = install_dir();
    close_running();
    sys::forget_autostart();
    for l in [start_menu_link(), desktop_link()].into_iter().flatten() {
        let _ = std::fs::remove_file(l);
    }
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, UNINSTALL_KEY);
    }
    if let Some(dir) = dir {
        REMOVE.store(Box::into_raw(Box::new(dir)), Ordering::Release);
    }
}

static REMOVE: AtomicPtr<PathBuf> = AtomicPtr::new(std::ptr::null_mut());

fn remove_later(dir: &Path) {
    let Ok(system) = std::env::var("SystemRoot") else { return };
    let cmd = format!("{system}\\System32\\cmd.exe");
    let d = dir.display();
    let mut line = format!("\"{cmd}\" /d /c ping -n 4 127.0.0.1 >nul & del /f /q");
    for f in FILES {
        line.push_str(&format!(" \"{d}\\{f}\""));
    }
    for sub in SUBDIRS {
        line.push_str(&format!(" & rmdir /s /q \"{d}\\{sub}\""));
    }
    line.push_str(&format!(" & rmdir \"{d}\""));
    for old in [config::local_dir(), config::roaming_dir()] {
        line.push_str(&format!(" & rmdir /s /q \"{}\"", old.display()));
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
    Folder,
    Autostart,
    Desktop,
    Go,
    Second,
}

pub struct View<'a> {
    pub mode: Mode,
    pub installed: Option<&'a str>,
    pub dir: &'a str,
    pub problem: Option<&'a str>,
    pub form: bool,
    pub autostart: bool,
    pub desktop: bool,
    pub stage: &'a Stage,
}

impl View<'_> {
    fn open_only(&self) -> bool {
        self.mode == Mode::Install
            && !self.form
            && self.installed.and_then(update::parse_version) >= update::parse_version(VERSION)
    }

    pub fn height(&self) -> f32 {
        match self.mode {
            Mode::Install if self.open_only() => 262.0,
            Mode::Install => 452.0,
            Mode::Uninstall => 262.0,
        }
    }
}

fn fit_path(ui: &Ui<Hit>, path: &str, f: Font, width: f32) -> String {
    if ui.measure(path, f).0 <= width {
        return path.to_string();
    }
    let parts: Vec<&str> = path.split('\\').collect();
    for keep in (1..parts.len().saturating_sub(1)).rev() {
        let short = format!("{}\\…\\{}", parts[0], parts[parts.len() - keep..].join("\\"));
        if ui.measure(&short, f).0 <= width {
            return short;
        }
    }
    format!("…\\{}", parts.last().unwrap_or(&""))
}

fn toggle_row(ui: &mut Ui<Hit>, y: f32, label: &str, note: &str, on: bool, hit: Hit) {
    let p = ui.p;
    ui.zone(Rect::new(26.0, y - 8.0, W - 52.0, 48.0), hit);
    ui.text(label, Rect::new(32.0, y - 2.0, W - 120.0, 22.0), BODY, p.text, Align::Start);
    ui.text(note, Rect::new(32.0, y + 19.0, W - 120.0, 16.0), CAPTION, p.text3, Align::Start);
    ui.toggle(W - 32.0 - 40.0, y + 6.0, on, hit);
}

fn folder_row(ui: &mut Ui<Hit>, v: &View, y: f32, enabled: bool) {
    let p = ui.p;
    ui.text("Папка встановлення", Rect::new(32.0, y, W - 64.0, 18.0), SMALL, p.text2, Align::Start);
    let bw = 108.0;
    let field = Rect::new(32.0, y + 24.0, W - 64.0 - bw - 10.0, 38.0);
    ui.round(field, 6.0, p.input);
    ui.stroke(field, 6.0, if v.problem.is_some() { p.orange } else { p.stroke }, 1.0);
    let shown = fit_path(ui, v.dir, SMALL, field.w - 24.0);
    ui.text(&shown, Rect::new(field.x + 12.0, field.y, field.w - 24.0, field.h), SMALL, p.text, Align::Start);
    ui.button(Rect::new(field.r() + 10.0, field.y, bw, field.h), "Змінити…", Btn::Subtle, Hit::Folder, enabled);
    let (note, color) = match v.problem {
        Some(problem) => (problem, p.orange),
        None => ("Тут буде все: програма, налаштування й кеш графіка", p.text3),
    };
    ui.text(note, Rect::new(32.0, field.b() + 6.0, W - 64.0, 16.0), CAPTION, color, Align::Start);
}

pub fn paint(ui: &mut Ui<Hit>, v: &View) {
    let p = ui.p;
    ui.fill(Rect::new(0.0, 0.0, 4000.0, 4000.0), p.bg);
    if let Some(c) = ui.canvas() {
        c.logo(32.0, 30.0, 52.0);
    }
    let open_only = v.open_only();
    let (title, caption) = match (v.mode, v.stage) {
        (Mode::Install, Stage::Done) => ("Світло встановлено".to_string(), "Запускаю…".to_string()),
        (Mode::Install, _) => (
            "Світло".to_string(),
            match v.installed {
                Some(old) if open_only => format!("Версія {old} уже встановлена"),
                Some(old) if update::parse_version(old) >= update::parse_version(VERSION) => {
                    format!("Перевстановлення {VERSION}")
                }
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
    let note = match (v.mode, v.stage) {
        (_, Stage::Failed(e)) => Some((format!("Не вдалося: {e}"), p.orange)),
        (Mode::Install, _) if open_only => Some((
            format!(
                "Встановлено в {}. Відкривається з меню «Пуск», видаляється в «Установлених програмах» Windows.",
                v.dir
            ),
            p.text3,
        )),
        (Mode::Install, _) if !done => Some((
            "Без прав адміністратора. Світло з’явиться в меню «Пуск» і в «Установлених програмах», звідки його й видаляють."
                .to_string(),
            p.text3,
        )),
        (Mode::Uninstall, Stage::Ask | Stage::Busy) => Some((
            format!("Буде видалено папку {} з усіма файлами Світла, ярлики й автозапуск.", v.dir),
            p.text3,
        )),
        _ => None,
    };
    if v.mode == Mode::Install && !open_only && !done {
        folder_row(ui, v, 108.0, !busy);
        toggle_row(
            ui,
            214.0,
            "Запускати разом із Windows",
            "Можна змінити в налаштуваннях або в Диспетчері завдань",
            v.autostart,
            Hit::Autostart,
        );
        toggle_row(ui, 268.0, "Ярлик на робочому столі", "У меню «Пуск» він буде завжди", v.desktop, Hit::Desktop);
    }
    if let Some((text, color)) = note {
        let y = match v.mode {
            Mode::Install if open_only => 112.0,
            Mode::Install => 330.0,
            Mode::Uninstall => 112.0,
        };
        ui.para(&text, 32.0, y, W - 64.0, SMALL, color);
    }

    let by = v.height() - 32.0 - 38.0;
    let main = Rect::new(W - 32.0 - 150.0, by, 150.0, 38.0);
    let second = Rect::new(main.x - 12.0 - 150.0, by, 150.0, 38.0);
    let label = match (v.mode, v.stage) {
        (_, Stage::Done) => "Закрити",
        (Mode::Install, Stage::Busy) => "Встановлюю…",
        (Mode::Install, _) if open_only => "Відкрити",
        (Mode::Install, _) if v.installed.and_then(update::parse_version) >= update::parse_version(VERSION) => {
            "Перевстановити"
        }
        (Mode::Install, _) if v.installed.is_some() => "Оновити",
        (Mode::Install, _) => "Встановити",
        (Mode::Uninstall, Stage::Busy) => "Видаляю…",
        (Mode::Uninstall, _) => "Видалити",
    };
    if !(v.mode == Mode::Install && done) {
        let ok = !busy && (v.mode != Mode::Install || open_only || v.problem.is_none());
        ui.button(main, label, Btn::Accent, Hit::Go, ok);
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
    dir: PathBuf,
    problem: Option<String>,
    form: bool,
    autostart: bool,
    desktop: bool,
    stage: Stage,
}

static STATE: AtomicPtr<Setup> = AtomicPtr::new(std::ptr::null_mut());

fn state() -> Option<&'static mut Setup> {
    unsafe { STATE.load(Ordering::Acquire).as_mut() }
}

impl Setup {
    fn paint(&mut self) {
        let dir = self.dir.to_string_lossy().into_owned();
        let v = View {
            mode: self.mode,
            installed: self.installed.as_deref(),
            dir: &dir,
            problem: self.problem.as_deref(),
            form: self.form,
            autostart: self.autostart,
            desktop: self.desktop,
            stage: &self.stage,
        };
        let Setup { s, gfx, pal, .. } = self;
        s.paint(gfx, pal, |ui| paint(ui, &v));
    }

    fn view_height(&self) -> f32 {
        let dir = String::new();
        View {
            mode: self.mode,
            installed: self.installed.as_deref(),
            dir: &dir,
            problem: None,
            form: self.form,
            autostart: false,
            desktop: false,
            stage: &self.stage,
        }
        .height()
    }

    fn fit(&self) {
        unsafe {
            let hwnd = self.s.hwnd;
            let dpi = GetDpiForWindow(hwnd).max(96);
            let k = dpi as f32 / 96.0;
            let style = WINDOW_STYLE(GetWindowLongW(hwnd, GWL_STYLE) as u32);
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: (W * k).round() as i32,
                bottom: (self.view_height() * k).round() as i32,
            };
            let _ = AdjustWindowRectExForDpi(&mut rc, style, false, WINDOW_EX_STYLE(0), dpi);
            let mut now = RECT::default();
            let _ = GetWindowRect(hwnd, &mut now);
            let h = rc.bottom - rc.top;
            let y = now.top + (now.bottom - now.top - h) / 2;
            let _ = SetWindowPos(hwnd, None, now.left, y, rc.right - rc.left, h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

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

    fn open_only(&self) -> bool {
        self.mode == Mode::Install
            && !self.form
            && self.installed.as_deref().and_then(update::parse_version) >= update::parse_version(VERSION)
    }

    fn click(&mut self, hit: Hit) {
        let open_only = self.open_only();
        match (hit, &self.stage) {
            (_, Stage::Busy) => {}
            (Hit::Autostart, _) => self.autostart = !self.autostart,
            (Hit::Desktop, _) => self.desktop = !self.desktop,
            (Hit::Folder, _) => {
                if let Some(picked) = pick_folder(self.s.hwnd, &self.dir) {
                    self.dir = target_for(&picked);
                    self.problem = dir_problem(&self.dir);
                    self.stage = Stage::Ask;
                }
            }
            (Hit::Go, Stage::Done) => self.close(),
            (Hit::Go, _) if open_only => {
                if let Some(exe) = installed_exe() {
                    let _ = update::start(&exe, "");
                }
                self.close();
            }
            (Hit::Second, _) if open_only => {
                self.form = true;
                self.fit();
            }
            (Hit::Second, _) => self.close(),
            (Hit::Go, _) => match self.mode {
                Mode::Install => {
                    if self.problem.is_some() {
                        return;
                    }
                    self.show(Stage::Busy);
                    match install(&self.dir, self.autostart, self.desktop) {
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
                    uninstall();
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
        let dir = install_dir().unwrap_or_else(|| PathBuf::from("C:\\Svitlo"));
        let ask = Stage::Ask;
        let first = View {
            mode,
            installed: installed.as_deref(),
            dir: "",
            problem: None,
            form: false,
            autostart: false,
            desktop: false,
            stage: &ask,
        };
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
        let problem = if mode == Mode::Install { dir_problem(&dir) } else { None };
        let st = Box::new(Setup {
            s: Surface::new(hwnd),
            gfx,
            pal,
            mode,
            installed,
            dir,
            problem,
            form: false,
            autostart: fresh || sys::autostart_enabled(),
            desktop: desktop_link().is_some_and(|l| l.exists()),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("svitlo-setup-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn picks_a_folder_of_its_own() {
        let base = temp("pick");
        std::fs::write(base.join("other.txt"), "not ours").unwrap();
        assert_eq!(target_for(&base), base.join("Svitlo"));
        let own = base.join("Svitlo");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("settings.ini"), "").unwrap();
        assert_eq!(target_for(&own), own);
        let empty = base.join("Нова папка");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(target_for(&empty), empty);
        assert_eq!(target_for(Path::new("D:\\")), PathBuf::from("D:\\Svitlo"));
        assert!(writable(&base.join("Svitlo").join("deeper")));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn removes_only_its_own_files() {
        let dir = temp("remove");
        for f in FILES {
            std::fs::write(dir.join(f), "x").unwrap();
        }
        for d in SUBDIRS {
            std::fs::create_dir_all(dir.join(d).join("deep")).unwrap();
            std::fs::write(dir.join(d).join("deep").join("f.bin"), "x").unwrap();
        }
        std::fs::write(dir.join("my notes.txt"), "keep me").unwrap();
        remove_install(&dir);
        let left: Vec<String> =
            std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(left, ["my notes.txt"]);
        std::fs::remove_file(dir.join("my notes.txt")).unwrap();
        remove_install(&dir);
        assert!(!dir.exists(), "an emptied folder goes too");
    }

    #[test]
    fn paths_shorten_in_the_middle() {
        assert!(same_path(Path::new("C:\\A\\Svitlo\\"), Path::new("c:\\a\\svitlo")));
    }
}
