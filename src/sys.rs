//! Windows integration: autostart, monitors, tray promotion, dark menus, memory trimming.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;

use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
    MONITORINFO, MONITORINFOEXW, MonitorFromPoint,
};
use windows::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::{
    FO_DELETE, FOF_NO_UI, FOF_NOCONFIRMATION, SHFILEOPSTRUCTW, SHFileOperationW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{MONITORINFOF_PRIMARY, SW_SHOWNORMAL};
use windows::core::{BOOL, HSTRING, PCSTR, PCWSTR, PWSTR, w};

pub fn exe_path() -> String {
    let mut buf = vec![0u16; 1024];
    let n = unsafe { GetModuleFileNameW(None, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n.min(buf.len())])
}

pub fn open_url(url: &str) {
    unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(url), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

/// Returns the pages this process touched to the OS. Called after windows close, so the
/// idle app keeps only a sliver of memory resident.
/// Deletes a folder with everything in it, for good (not to the Recycle Bin), quietly.
/// Files in use stay; what can go goes.
pub fn remove_tree(dir: &std::path::Path) {
    // The shell wants a list of paths, each ended by a NUL, and the list by another NUL.
    let from: Vec<u16> = dir.as_os_str().encode_wide().chain([0, 0]).collect();
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_NO_UI.0 | FOF_NOCONFIRMATION.0) as u16,
        ..Default::default()
    };
    unsafe {
        let _ = SHFileOperationW(&mut op);
    }
}

pub fn trim_memory() {
    unsafe {
        let _ = EmptyWorkingSet(GetCurrentProcess());
    }
}

// ---------------------------------------------------------------- registry helpers

pub fn reg_string(root: HKEY, key: PCWSTR, value: PCWSTR) -> Option<String> {
    reg_string_in(root, key, value, RRF_RT_REG_SZ)
}

/// A string from the 32-bit view of the registry, where 32-bit installers (EdgeUpdate)
/// keep their entries.
pub fn reg_string_32(root: HKEY, key: PCWSTR, value: PCWSTR) -> Option<String> {
    reg_string_in(root, key, value, RRF_RT_REG_SZ | RRF_SUBKEY_WOW6432KEY)
}

fn reg_string_in(root: HKEY, key: PCWSTR, value: PCWSTR, flags: REG_ROUTINE_FLAGS) -> Option<String> {
    unsafe {
        let mut size = 0u32;
        if RegGetValueW(root, key, value, flags, None, None, Some(&mut size)).is_err() || size == 0 {
            return None;
        }
        let mut buf = vec![0u16; size as usize / 2 + 1];
        let mut size = (buf.len() * 2) as u32;
        RegGetValueW(root, key, value, flags, None, Some(buf.as_mut_ptr() as *mut c_void), Some(&mut size))
            .is_ok()
            .then(|| {
                let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                String::from_utf16_lossy(&buf[..n])
            })
    }
}

pub fn reg_set_string(root: HKEY, key: PCWSTR, value: PCWSTR, data: &str) -> bool {
    let wide: Vec<u16> = data.encode_utf16().chain([0]).collect();
    unsafe {
        RegSetKeyValueW(root, key, value, REG_SZ.0, Some(wide.as_ptr() as *const c_void), (wide.len() * 2) as u32)
            .is_ok()
    }
}

pub fn reg_set_dword(root: HKEY, key: PCWSTR, value: PCWSTR, data: u32) -> bool {
    unsafe { RegSetKeyValueW(root, key, value, REG_DWORD.0, Some(&data as *const u32 as *const c_void), 4).is_ok() }
}

fn reg_binary_first_byte(root: HKEY, key: PCWSTR, value: PCWSTR) -> Option<u8> {
    let mut buf = [0u8; 16];
    let mut size = buf.len() as u32;
    unsafe {
        RegGetValueW(root, key, value, RRF_RT_REG_BINARY, None, Some(buf.as_mut_ptr() as *mut c_void), Some(&mut size))
            .is_ok()
            .then_some(buf[0])
    }
}

// ---------------------------------------------------------------- autostart

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const APPROVED: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run");
const RUN_VALUE: PCWSTR = w!("SvitloMonitor");

fn run_command() -> String {
    format!("\"{}\" --autostart", exe_path())
}

/// Starts with Windows: registered in Run and not switched off in Task Manager / Settings.
pub fn autostart_enabled() -> bool {
    let registered = reg_string(HKEY_CURRENT_USER, RUN, RUN_VALUE).is_some();
    // StartupApproved: an even first byte = enabled, odd = disabled by the user.
    let disabled = reg_binary_first_byte(HKEY_CURRENT_USER, APPROVED, RUN_VALUE).is_some_and(|b| b & 1 == 1);
    registered && !disabled
}

pub fn set_autostart(on: bool) {
    set_autostart_to(&exe_path(), on);
}

/// Autostart of `exe`. Turning it on also clears "disabled" set in Task Manager's Startup
/// apps, which lists the entry under the exe's name and icon.
pub fn set_autostart_to(exe: &str, on: bool) {
    unsafe {
        if on {
            reg_set_string(HKEY_CURRENT_USER, RUN, RUN_VALUE, &format!("\"{exe}\" --autostart"));
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED, RUN_VALUE);
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, RUN_VALUE);
        }
    }
}

/// Removes every trace of autostart, Task Manager's switch included (uninstall).
pub fn forget_autostart() {
    set_autostart(false);
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED, RUN_VALUE);
    }
}

/// Keeps the autostart entry pointing at this exe if the user moved it.
pub fn refresh_autostart_path() {
    if let Some(cmd) = reg_string(HKEY_CURRENT_USER, RUN, RUN_VALUE)
        && cmd != run_command()
    {
        reg_set_string(HKEY_CURRENT_USER, RUN, RUN_VALUE, &run_command());
    }
}

// ---------------------------------------------------------------- tray promotion

/// Windows 11 puts new tray icons into the overflow menu. Marks ours as "shown on the
/// taskbar" — the same switch as Settings → Personalisation → Taskbar → Other system tray
/// icons. Returns `false` while Explorer has not registered the icon yet.
pub fn promote_tray_icon() -> bool {
    let me = exe_path().to_lowercase();
    unsafe {
        let mut root = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Control Panel\\NotifyIconSettings"),
            None,
            KEY_READ | KEY_WRITE,
            &mut root,
        )
        .is_err()
        {
            return false;
        }
        let mut found = false;
        for i in 0.. {
            let mut name = [0u16; 64];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(root, i, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None).is_err() {
                break;
            }
            let sub = PCWSTR(name.as_ptr());
            let Some(path) = reg_string(root, sub, w!("ExecutablePath")) else { continue };
            let path = path.to_lowercase();
            // Paths inside known folders are stored as "{FOLDERID}\rest\of\path".
            let same =
                path == me || (path.starts_with('{') && path.find('}').is_some_and(|i| me.ends_with(&path[i + 1..])));
            if same {
                let one = 1u32;
                let _ = RegSetKeyValueW(
                    root,
                    sub,
                    w!("IsPromoted"),
                    REG_DWORD.0,
                    Some(&one as *const u32 as *const c_void),
                    4,
                );
                found = true;
            }
        }
        let _ = RegCloseKey(root);
        found
    }
}

// ---------------------------------------------------------------- dark context menus

/// Lets popup menus follow the dark app theme (uxtheme ordinals 135/136, Windows 10 1903+).
pub fn allow_dark_menus() {
    unsafe {
        let Ok(ux) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else { return };
        if let Some(f) = GetProcAddress(ux, PCSTR(135 as *const u8)) {
            let set_preferred_app_mode: extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            set_preferred_app_mode(1); // AllowDark
        }
        flush_menu_themes_with(ux);
    }
}

pub fn flush_menu_themes() {
    unsafe {
        if let Ok(ux) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) {
            flush_menu_themes_with(ux);
        }
    }
}

unsafe fn flush_menu_themes_with(ux: windows::Win32::Foundation::HMODULE) {
    unsafe {
        if let Some(f) = GetProcAddress(ux, PCSTR(136 as *const u8)) {
            let flush: extern "system" fn() = std::mem::transmute(f);
            flush();
        }
    }
}

// ---------------------------------------------------------------- monitors

#[derive(Clone, Debug)]
pub struct Monitor {
    pub handle: HMONITOR,
    /// GDI device name, e.g. `\\.\DISPLAY2`: stable while the setup does not change.
    pub device: String,
    /// Model name from EDID, e.g. "DELL U2720Q".
    pub model: String,
    pub rect: RECT,
    pub work: RECT,
    pub primary: bool,
}

impl Monitor {
    pub fn dpi(&self) -> u32 {
        dpi_of(self.handle)
    }

    pub fn resolution(&self) -> (i32, i32) {
        (self.rect.right - self.rect.left, self.rect.bottom - self.rect.top)
    }
}

pub fn dpi_of(mon: HMONITOR) -> u32 {
    let (mut x, mut y) = (96u32, 96u32);
    unsafe {
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut x, &mut y);
    }
    x.max(96)
}

fn friendly_names() -> Vec<(String, String)> {
    let mut out = Vec::new();
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm).is_err() {
            return out;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None)
            .is_err()
        {
            return out;
        }
        for p in paths.iter().take(np as usize) {
            let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            src.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            src.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
            src.header.adapterId = p.sourceInfo.adapterId;
            src.header.id = p.sourceInfo.id;
            if DisplayConfigGetDeviceInfo(&mut src.header) != 0 {
                continue;
            }
            let mut tgt = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            tgt.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
            tgt.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
            tgt.header.adapterId = p.targetInfo.adapterId;
            tgt.header.id = p.targetInfo.id;
            if DisplayConfigGetDeviceInfo(&mut tgt.header) != 0 {
                continue;
            }
            let wide = |s: &[u16]| String::from_utf16_lossy(&s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())]);
            let model = wide(&tgt.monitorFriendlyDeviceName);
            let model = if model.trim().is_empty() {
                if tgt.outputTechnology == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL {
                    "Вбудований дисплей".to_string()
                } else {
                    String::new()
                }
            } else {
                model
            };
            out.push((wide(&src.viewGdiDeviceName), model));
        }
    }
    out
}

unsafe extern "system" fn enum_monitor(mon: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    unsafe {
        let list = &mut *(data.0 as *mut Vec<Monitor>);
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(mon, &mut mi.monitorInfo as *mut MONITORINFO).as_bool() {
            let n = mi.szDevice.iter().position(|&c| c == 0).unwrap_or(mi.szDevice.len());
            list.push(Monitor {
                handle: mon,
                device: String::from_utf16_lossy(&mi.szDevice[..n]),
                model: String::new(),
                rect: mi.monitorInfo.rcMonitor,
                work: mi.monitorInfo.rcWork,
                primary: mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
            });
        }
        BOOL(1)
    }
}

/// GDI device name of a monitor, e.g. `\\.\DISPLAY2`.
pub fn device_name(mon: HMONITOR) -> String {
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if !unsafe { GetMonitorInfoW(mon, &mut mi.monitorInfo as *mut MONITORINFO) }.as_bool() {
        return String::new();
    }
    let n = mi.szDevice.iter().position(|&c| c == 0).unwrap_or(mi.szDevice.len());
    String::from_utf16_lossy(&mi.szDevice[..n])
}

/// Active monitors, left to right.
pub fn monitors() -> Vec<Monitor> {
    let mut list: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(enum_monitor), LPARAM(&mut list as *mut _ as isize));
    }
    let names = friendly_names();
    for m in &mut list {
        if let Some((_, model)) = names.iter().find(|(dev, _)| dev.eq_ignore_ascii_case(&m.device)) {
            m.model = model.clone();
        }
    }
    list.sort_by_key(|m| (m.rect.left, m.rect.top));
    list
}

pub fn monitor_at(p: POINT) -> HMONITOR {
    unsafe { MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST) }
}

pub fn primary_monitor() -> HMONITOR {
    unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) }
}

/// Human-readable labels: model, plus position when models repeat.
pub fn monitor_label(list: &[Monitor], i: usize) -> String {
    let m = &list[i];
    let mut name = if m.model.is_empty() { format!("Монітор {}", i + 1) } else { m.model.clone() };
    let twins = list.iter().filter(|o| o.model == m.model).count();
    if twins > 1 || m.model.is_empty() {
        let pos = match (i, list.len()) {
            (0, 2..) => " ліворуч",
            (i, n) if i + 1 == n && n >= 2 => " праворуч",
            _ => " посередині",
        };
        name.push_str(pos);
    }
    name
}
