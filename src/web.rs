//! The official address search in a small browser window, for when the oblenergo site turns
//! programs away. The window is the WebView2 engine that ships with Windows (Edge): a real
//! browser on the official page passes the site's check by itself, or with one click of
//! the person at the screen, and then the result table is read from that page. Nothing is
//! hidden: the window shows the site while the search runs and closes with the answer.
//!
//! WebView2Loader.dll is not needed: like the open-source loaders (OpenWebView2Loader,
//! go-webview2) the engine's own DLL is found through the EdgeUpdate registry entry, so the
//! app stays a single small exe. The engine is loaded the first time a search needs it.
//! Only the interface methods used here are declared; their order follows WebView2.h.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect, HDC};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, PWSTR, implement, interface, s, w};

use crate::app::{App, try_app};
use crate::providers::{STREET_PARTS, VILLAGE_ROWS, place_name, sort_rows, volyn};

pub const CLASS: PCWSTR = w!("SvitloMonitorWeb");

// ====================================================================== WebView2 interfaces

#[interface("b96d755e-0319-4e92-a296-23436f46a1fc")]
pub unsafe trait ICoreWebView2Environment: IUnknown {
    fn CreateCoreWebView2Controller(&self, parent: HWND, handler: *mut c_void) -> HRESULT;
}

#[interface("4d00c0d1-9434-4eb6-8078-8697a560334f")]
pub unsafe trait ICoreWebView2Controller: IUnknown {
    fn IsVisible(&self, v: *mut BOOL) -> HRESULT;
    fn SetIsVisible(&self, v: BOOL) -> HRESULT;
    fn Bounds(&self, r: *mut RECT) -> HRESULT;
    fn SetBounds(&self, r: RECT) -> HRESULT;
    fn ZoomFactor(&self, z: *mut f64) -> HRESULT;
    fn SetZoomFactor(&self, z: f64) -> HRESULT;
    fn add_ZoomFactorChanged(&self, h: *mut c_void, t: *mut i64) -> HRESULT;
    fn remove_ZoomFactorChanged(&self, t: i64) -> HRESULT;
    fn SetBoundsAndZoomFactor(&self, r: RECT, z: f64) -> HRESULT;
    fn MoveFocus(&self, reason: i32) -> HRESULT;
    fn add_MoveFocusRequested(&self, h: *mut c_void, t: *mut i64) -> HRESULT;
    fn remove_MoveFocusRequested(&self, t: i64) -> HRESULT;
    fn add_GotFocus(&self, h: *mut c_void, t: *mut i64) -> HRESULT;
    fn remove_GotFocus(&self, t: i64) -> HRESULT;
    fn add_LostFocus(&self, h: *mut c_void, t: *mut i64) -> HRESULT;
    fn remove_LostFocus(&self, t: i64) -> HRESULT;
    fn add_AcceleratorKeyPressed(&self, h: *mut c_void, t: *mut i64) -> HRESULT;
    fn remove_AcceleratorKeyPressed(&self, t: i64) -> HRESULT;
    fn ParentWindow(&self, h: *mut HWND) -> HRESULT;
    fn SetParentWindow(&self, h: HWND) -> HRESULT;
    fn NotifyParentWindowPositionChanged(&self) -> HRESULT;
    fn Close(&self) -> HRESULT;
    fn CoreWebView2(&self, v: *mut *mut c_void) -> HRESULT;
}

#[interface("76eceacb-0462-4d94-ac83-423a6793775e")]
unsafe trait ICoreWebView2: IUnknown {
    fn Settings(&self, v: *mut *mut c_void) -> HRESULT;
    fn Source(&self, v: *mut PWSTR) -> HRESULT;
    fn Navigate(&self, uri: PCWSTR) -> HRESULT;
    fn NavigateToString(&self, html: PCWSTR) -> HRESULT;
    fn add_NavigationStarting(&self, h: *mut c_void, t: *mut i64) -> HRESULT;
    fn remove_NavigationStarting(&self, t: i64) -> HRESULT;
    fn add_ContentLoading(&self, h: *mut c_void, t: *mut i64) -> HRESULT;
    fn remove_ContentLoading(&self, t: i64) -> HRESULT;
    fn add_SourceChanged(&self, h: *mut c_void, t: *mut i64) -> HRESULT;
    fn remove_SourceChanged(&self, t: i64) -> HRESULT;
    fn add_HistoryChanged(&self, h: *mut c_void, t: *mut i64) -> HRESULT;
    fn remove_HistoryChanged(&self, t: i64) -> HRESULT;
    fn add_NavigationCompleted(&self, h: *mut c_void, t: *mut i64) -> HRESULT;
    fn remove_NavigationCompleted(&self, t: i64) -> HRESULT;
    fn add_FrameNavigationStarting(&self, h: *mut c_void, t: *mut i64) -> HRESULT;
    fn remove_FrameNavigationStarting(&self, t: i64) -> HRESULT;
    fn add_FrameNavigationCompleted(&self, h: *mut c_void, t: *mut i64) -> HRESULT;
    fn remove_FrameNavigationCompleted(&self, t: i64) -> HRESULT;
    fn add_ScriptDialogOpening(&self, h: *mut c_void, t: *mut i64) -> HRESULT;
    fn remove_ScriptDialogOpening(&self, t: i64) -> HRESULT;
    fn add_PermissionRequested(&self, h: *mut c_void, t: *mut i64) -> HRESULT;
    fn remove_PermissionRequested(&self, t: i64) -> HRESULT;
    fn add_ProcessFailed(&self, h: *mut c_void, t: *mut i64) -> HRESULT;
    fn remove_ProcessFailed(&self, t: i64) -> HRESULT;
    fn AddScriptToExecuteOnDocumentCreated(&self, js: PCWSTR, h: *mut c_void) -> HRESULT;
    fn RemoveScriptToExecuteOnDocumentCreated(&self, id: PCWSTR) -> HRESULT;
    fn ExecuteScript(&self, js: PCWSTR, h: *mut c_void) -> HRESULT;
}

#[interface("4e8a3389-c9d8-4bd2-b6b5-124fee6cc14d")]
unsafe trait IEnvironmentCompleted: IUnknown {
    fn Invoke(&self, result: HRESULT, env: *mut c_void) -> HRESULT;
}

#[interface("6c4819f3-c9b7-4260-8127-c9f5bde7f68c")]
unsafe trait IControllerCompleted: IUnknown {
    fn Invoke(&self, result: HRESULT, controller: *mut c_void) -> HRESULT;
}

#[interface("d33a35bf-1c49-4f98-93ab-006e0533fe1c")]
unsafe trait INavigationCompleted: IUnknown {
    fn Invoke(&self, sender: *mut c_void, args: *mut c_void) -> HRESULT;
}

#[interface("49511172-cc67-4bca-9923-137112f4c4cc")]
unsafe trait IScriptCompleted: IUnknown {
    fn Invoke(&self, result: HRESULT, json: PCWSTR) -> HRESULT;
}

/// What the engine reports, in order.
pub enum Step {
    Environment(Option<ICoreWebView2Environment>),
    Controller(Option<ICoreWebView2Controller>),
    /// A page finished loading: the site's check, the form or the search's answer.
    Loaded,
    /// What the page script returned, as JSON.
    Answer(String),
}

/// Where the engine's reports go, with the search they belong to. They arrive on the
/// thread that started the engine.
#[derive(Clone, Copy)]
pub struct Sink {
    pub to: fn(u32, Step),
    pub id: u32,
}

impl Sink {
    fn send(&self, step: Step) {
        (self.to)(self.id, step)
    }
}

#[implement(IEnvironmentCompleted)]
struct EnvironmentCompleted(Sink);

impl IEnvironmentCompleted_Impl for EnvironmentCompleted_Impl {
    unsafe fn Invoke(&self, result: HRESULT, env: *mut c_void) -> HRESULT {
        let env = unsafe { ICoreWebView2Environment::from_raw_borrowed(&env) }.cloned();
        self.0.send(Step::Environment(result.is_ok().then_some(env).flatten()));
        HRESULT(0)
    }
}

#[implement(IControllerCompleted)]
struct ControllerCompleted(Sink);

impl IControllerCompleted_Impl for ControllerCompleted_Impl {
    unsafe fn Invoke(&self, result: HRESULT, controller: *mut c_void) -> HRESULT {
        let controller = unsafe { ICoreWebView2Controller::from_raw_borrowed(&controller) }.cloned();
        self.0.send(Step::Controller(result.is_ok().then_some(controller).flatten()));
        HRESULT(0)
    }
}

#[implement(INavigationCompleted)]
struct NavigationCompleted(Sink);

impl INavigationCompleted_Impl for NavigationCompleted_Impl {
    unsafe fn Invoke(&self, _sender: *mut c_void, _args: *mut c_void) -> HRESULT {
        self.0.send(Step::Loaded);
        HRESULT(0)
    }
}

#[implement(IScriptCompleted)]
struct ScriptCompleted(Sink);

impl IScriptCompleted_Impl for ScriptCompleted_Impl {
    unsafe fn Invoke(&self, result: HRESULT, json: PCWSTR) -> HRESULT {
        if result.is_ok()
            && !json.is_null()
            && let Ok(json) = unsafe { json.to_string() }
        {
            self.0.send(Step::Answer(json));
        }
        HRESULT(0)
    }
}

// ====================================================================== the engine

/// `CreateWebViewEnvironmentWithOptionsInternal(check_running, runtime_type, user_data,
/// options, handler)`; runtime type 0 is the installed (evergreen) runtime.
type CreateEnvironment = unsafe extern "system" fn(i32, i32, PCWSTR, *mut c_void, *mut c_void) -> HRESULT;

/// The engine DLL of the installed WebView2 Runtime (stable channel), machine-wide or for
/// this user: `<EBWebView>\EBWebView\x64\EmbeddedBrowserWebView.dll`.
fn engine_dll() -> Option<PathBuf> {
    let key = w!("Software\\Microsoft\\EdgeUpdate\\ClientState\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}");
    [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER].into_iter().find_map(|root| {
        let dir = crate::sys::reg_string_32(root, key, w!("EBWebView"))?;
        let dll = PathBuf::from(dir).join("EBWebView").join("x64").join("EmbeddedBrowserWebView.dll");
        dll.exists().then_some(dll)
    })
}

/// The engine's entry point. Loaded once and kept: the engine may still be winding down
/// its threads after a window closes, and a search is rare.
fn engine() -> Option<CreateEnvironment> {
    static ENGINE: OnceLock<Option<usize>> = OnceLock::new();
    let f = (*ENGINE.get_or_init(|| unsafe {
        let dll = LoadLibraryW(&HSTRING::from(engine_dll()?.as_os_str())).ok()?;
        GetProcAddress(dll, s!("CreateWebViewEnvironmentWithOptionsInternal")).map(|f| f as usize)
    }))?;
    Some(unsafe { std::mem::transmute::<usize, CreateEnvironment>(f) })
}

/// A search in progress, in its window.
pub struct Search {
    pub hwnd: HWND,
    url: HSTRING,
    script: HSTRING,
    sink: Sink,
    controller: Option<ICoreWebView2Controller>,
    view: Option<ICoreWebView2>,
    /// The answer was read (or the engine failed): closing the window is not a cancel.
    pub done: bool,
}

impl Drop for Search {
    fn drop(&mut self) {
        unsafe {
            if let Some(c) = self.controller.take() {
                let _ = c.Close();
            }
            self.view = None;
            if !self.hwnd.is_invalid() && IsWindow(Some(self.hwnd)).as_bool() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

/// Starts the engine in `hwnd` (the search then owns the window): it opens `url` and fills
/// the form there with the address. `None` when Windows has no WebView2 Runtime.
pub fn open(hwnd: HWND, data: &Path, url: &str, city: &str, street: &str, sink: Sink) -> Option<Search> {
    let create = engine()?;
    let handler: IEnvironmentCompleted = EnvironmentCompleted(sink).into();
    let data = HSTRING::from(data.as_os_str());
    let started = unsafe { create(1, 0, PCWSTR(data.as_ptr()), std::ptr::null_mut(), handler.as_raw()) }.is_ok();
    started.then(|| Search {
        hwnd,
        url: HSTRING::from(url),
        script: HSTRING::from(search_script(city, street)),
        sink,
        controller: None,
        view: None,
        done: false,
    })
}

impl Search {
    /// Takes the engine's next step; `Ok(Some(page))` once the page holds the search's
    /// answer, `Err` when the engine could not start.
    pub fn step(&mut self, step: Step) -> Result<Option<String>, ()> {
        unsafe {
            match step {
                Step::Environment(env) => {
                    let handler: IControllerCompleted = ControllerCompleted(self.sink).into();
                    env.ok_or(())?.CreateCoreWebView2Controller(self.hwnd, handler.as_raw()).ok().map_err(|_| ())?;
                }
                Step::Controller(c) => {
                    let c = c.ok_or(())?;
                    let mut raw = std::ptr::null_mut();
                    c.CoreWebView2(&mut raw).ok().map_err(|_| ())?;
                    if raw.is_null() {
                        return Err(());
                    }
                    let view = ICoreWebView2::from_raw(raw);
                    let handler: INavigationCompleted = NavigationCompleted(self.sink).into();
                    let mut token = 0i64;
                    let _ = view.add_NavigationCompleted(handler.as_raw(), &mut token);
                    view.Navigate(PCWSTR(self.url.as_ptr())).ok().map_err(|_| ())?;
                    self.controller = Some(c);
                    self.view = Some(view);
                    self.fit();
                }
                Step::Loaded => {
                    if let Some(v) = &self.view {
                        let handler: IScriptCompleted = ScriptCompleted(self.sink).into();
                        let _ = v.ExecuteScript(PCWSTR(self.script.as_ptr()), handler.as_raw());
                    }
                }
                Step::Answer(json) => {
                    let page = crate::json::Json::parse(&json).ok().and_then(|j| j.as_str().map(str::to_string));
                    return Ok(page.filter(|p| !p.is_empty()));
                }
            }
        }
        Ok(None)
    }

    /// The page fills the window.
    pub fn fit(&self) {
        if let Some(c) = &self.controller {
            let mut r = RECT::default();
            unsafe {
                let _ = GetClientRect(self.hwnd, &mut r);
                let _ = c.SetBounds(r);
            }
        }
    }
}

/// `s` as a JavaScript string literal.
fn js_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 || c == '\u{2028}' || c == '\u{2029}' => {
                out.push_str(&format!("\\u{:04x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Runs after every page load. On the search form it fills in the place and the street and
/// sends them; a place alone is sent once per [`STREET_PARTS`] vowel, since the site needs a
/// street. Each answer's table is kept in the tab's session storage; after the last search
/// the script returns the tables and the page. On anything else (the site's check) it
/// returns "" and waits for the next page.
fn search_script(city: &str, street: &str) -> String {
    let parts: Vec<String> = if street.trim().is_empty() {
        STREET_PARTS.iter().map(|p| js_string(p)).collect()
    } else {
        vec![js_string(street.trim())]
    };
    format!(
        r#"(() => {{
  const city = {city}, parts = [{parts}], big = {big}, key = "svitlo-search-2";
  const field = document.getElementById("formCity") || document.querySelector("[name=formCity]");
  const table = document.querySelector("table");
  const st = JSON.parse(sessionStorage.getItem(key) || '{{"next":0,"sent":false,"found":"","rows":0}}');
  if (st.sent) {{
    if (!field && !table) return "";
    if (table) {{ st.found += table.outerHTML; st.rows += table.rows.length; }}
    st.sent = false;
  }}
  if (st.next >= parts.length || st.rows > big) {{
    sessionStorage.removeItem(key);
    return st.found + document.documentElement.outerHTML;
  }}
  if (!field || !field.form) {{ sessionStorage.setItem(key, JSON.stringify(st)); return ""; }}
  field.value = city;
  const s = field.form.querySelector("[name=formStreet]");
  if (s) s.value = parts[st.next];
  st.next += 1;
  st.sent = true;
  sessionStorage.setItem(key, JSON.stringify(st));
  if (field.form.requestSubmit) field.form.requestSubmit(); else field.form.submit();
  return "";
}})()"#,
        city = js_string(&place_name(city)),
        parts = parts.join(", "),
        big = VILLAGE_ROWS,
    )
}

// ====================================================================== window and app glue

/// The search window over `owner`, not shown yet.
fn window(owner: HWND, instance: HINSTANCE) -> Option<HWND> {
    unsafe {
        let dpi = GetDpiForWindow(owner).max(96);
        let k = dpi as f32 / 96.0;
        let style = WS_OVERLAPPEDWINDOW;
        let mut rc = RECT { left: 0, top: 0, right: (540.0 * k) as i32, bottom: (660.0 * k) as i32 };
        let _ = AdjustWindowRectExForDpi(&mut rc, style, false, WINDOW_EX_STYLE(0), dpi);
        let (w, h) = (rc.right - rc.left, rc.bottom - rc.top);
        let mut o = RECT::default();
        let _ = GetWindowRect(owner, &mut o);
        let x = o.left + (o.right - o.left - w) / 2;
        let y = (o.top + (o.bottom - o.top - h) / 2).max(o.top);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            w!("Пошук черги — сайт Волиньобленерго"),
            style,
            x,
            y,
            w,
            h,
            Some(owner),
            None,
            Some(instance),
            None,
        )
        .ok()?;
        crate::settings::set_caption_colors(hwnd, crate::theme::app_palette());
        Some(hwnd)
    }
}

impl App {
    /// The site turned the program away from the address search `id`: the search goes on
    /// in a browser window over `owner`, on the official page. `false` when it cannot.
    pub fn web_search(&mut self, id: u32, owner: HWND) -> bool {
        drop(self.web.take());
        // The browser search fills in the Volyn site's form; other regions have none.
        if self.cfg.region != "volyn" {
            return false;
        }
        let Some(hwnd) = window(owner, self.instance) else { return false };
        let to = |id, step| {
            if let Some(app) = try_app() {
                app.web_step(id, step);
            }
        };
        let sink = Sink { to, id };
        let data = crate::config::dirs().cache.join("web");
        match open(hwnd, &data, volyn::LOOKUP, &self.cfg.city, &self.cfg.street, sink) {
            Some(s) => {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
                }
                self.web = Some((id, s));
                true
            }
            None => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                false
            }
        }
    }

    fn web_step(&mut self, id: u32, step: Step) {
        let Some((sid, s)) = self.web.as_mut() else { return };
        if *sid != id {
            return;
        }
        let rows = match s.step(step) {
            Ok(None) => return,
            Ok(Some(page)) => match volyn::parse_lookup(&page) {
                Ok(mut rows) => {
                    sort_rows(&mut rows);
                    Ok(rows)
                }
                // Not the answer yet (a page in between).
                Err(_) => return,
            },
            Err(()) => Err(()),
        };
        s.done = true;
        unsafe {
            let _ = PostMessageW(Some(s.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        match rows {
            Ok(rows) => self.lookup_done(id, Ok(rows)),
            Err(()) => self.web_ended(id),
        }
    }

    pub fn web_msg(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, _lp: LPARAM) -> Option<LRESULT> {
        let (_, s) = self.web.as_ref().filter(|(_, s)| s.hwnd == hwnd)?;
        match msg {
            WM_SIZE => s.fit(),
            WM_ERASEBKGND => unsafe {
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let brush = CreateSolidBrush(COLORREF(self.pal.bg.colorref()));
                FillRect(HDC(wp.0 as _), &r, brush);
                let _ = DeleteObject(brush.into());
                return Some(LRESULT(1));
            },
            WM_DESTROY => {
                // Taken out before it is dropped (dropping closes the engine), and the
                // window is already going.
                let (id, mut s) = self.web.take()?;
                s.hwnd = HWND::default();
                let cancelled = !s.done;
                drop(s);
                if cancelled {
                    self.web_ended(id);
                }
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }
}

pub unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if let Some(app) = try_app()
            && let Some(r) = app.web_msg(hwnd, msg, wp, lp)
        {
            return r;
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;

    thread_local! {
        static STEPS: RefCell<VecDeque<Step>> = RefCell::default();
    }
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;

    #[test]
    fn script_strings_are_escaped() {
        assert_eq!(js_string(r#"Лесі "Українки"\1"#), r#""Лесі \"Українки\"\\1""#);
        assert_eq!(js_string("a\nb"), "\"a\\u000ab\"");
    }

    #[test]
    fn a_place_alone_is_searched_by_every_vowel() {
        let village = search_script("с. Видричі", " ");
        assert!(village.contains(r#"const city = "Видричі", parts = ["а", "о", "и", "е", "і", "у"]"#), "{village}");
        let street = search_script("Луцьк", " Шевченка ");
        assert!(street.contains(r#"const city = "Луцьк", parts = ["Шевченка"]"#), "{street}");
    }

    /// Streets of the stand-in village, as (street, houses, queue).
    const STREETS: [(&str, &str, &str); 4] = [
        ("Миру", "1, 2", "4.1"),
        ("Садова", "3, 5", "4.1"),
        ("Будівельників", "7", "4.1"),
        ("Лесі Українки", "9", "Не залучено"),
    ];

    fn form_value(body: &str, name: &str) -> String {
        let raw = body.split('&').find_map(|kv| kv.strip_prefix(&format!("{name}="))).unwrap_or("");
        let mut bytes = Vec::new();
        let mut it = raw.bytes();
        while let Some(b) = it.next() {
            match b {
                b'+' => bytes.push(b' '),
                b'%' => {
                    let hex: String = it.by_ref().take(2).map(char::from).collect();
                    bytes.push(u8::from_str_radix(&hex, 16).unwrap_or(b'?'));
                }
                _ => bytes.push(b),
            }
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// A stand-in for the oblenergo form on 127.0.0.1 that behaves like the real one: both
    /// fields are required, a search without a street is ignored, and streets are found by
    /// any part of their name. Returns the address and the bodies posted to it.
    fn fake_site() -> (String, std::sync::mpsc::Receiver<String>) {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/cherga/", server.local_addr().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for mut conn in server.incoming().flatten() {
                let _ = conn.set_read_timeout(Some(Duration::from_secs(5)));
                let mut buf = vec![0u8; 64 * 1024];
                let mut got = Vec::new();
                // The headers, then as much body as Content-Length says.
                while let Ok(n) = conn.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    got.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&got).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let len = text
                            .lines()
                            .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(str::to_string))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if got.len() >= end + 4 + len {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&got).to_string();
                let form = "<form action='#move' method='post'>\
                            <input id='formCity' name='formCity' placeholder='Вкажіть населений пункт*' required>\
                            <input id='formStreet' name='formStreet' placeholder='та назву вулиці*' required>\
                            <button id='btnts' disabled>Вибрати</button></form>";
                let page = if text.starts_with("POST") {
                    let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
                    let (city, street) = (form_value(&body, "formCity"), form_value(&body, "formStreet"));
                    let _ = tx.send(body);
                    if city.is_empty() || street.is_empty() {
                        format!("<html><body>{form}</body></html>")
                    } else {
                        let mut found = String::new();
                        for (name, houses, queue) in STREETS {
                            if "Боголюби".to_lowercase().contains(&city.to_lowercase())
                                && name.to_lowercase().contains(&street.to_lowercase())
                            {
                                found += &format!(
                                    "<tr><td>Луцький</td><td>Боголюби</td><td>{name}</td><td>{houses}</td>\
                                     <td>{queue}</td><td>Не залучено</td></tr>"
                                );
                            }
                        }
                        let table = if found.is_empty() {
                            String::new()
                        } else {
                            format!(
                                "<table class='table'><tr class='fw-bold'><td>Район</td><td>Нас. пункт</td>\
                                 <td>Вулиця</td><td>Будинок</td><td>Черга у ГПВ</td><td>Черга у ГАВ</td></tr>\
                                 {found}</table>"
                            )
                        };
                        format!(
                            "<html><body>{form}<p>Фільтр: Нас. пункт {city} + Вулиця {street}</p>{table}</body></html>"
                        )
                    }
                } else if text.starts_with("GET /cherga/") {
                    format!("<html><body>{form}</body></html>")
                } else {
                    String::new()
                };
                let status = if page.is_empty() { "404 Not Found" } else { "200 OK" };
                let reply = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n{page}",
                    page.len()
                );
                let _ = conn.write_all(reply.as_bytes());
            }
        });
        (url, rx)
    }

    unsafe extern "system" fn plain(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    /// One search through the real WebView2 engine in a window that is never shown (closing
    /// the search destroys it). Returns the rows found and the bodies the page posted.
    unsafe fn browse(
        url: &str,
        posted: &std::sync::mpsc::Receiver<String>,
        city: &str,
        street: &str,
    ) -> (Vec<crate::providers::AddrRow>, Vec<String>) {
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None).unwrap().into();
            let class = w!("SvitloWebTest");
            let wc =
                WNDCLASSW { lpfnWndProc: Some(plain), hInstance: instance, lpszClassName: class, ..Default::default() };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!("test"),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                600,
                600,
                None,
                None,
                Some(instance),
                None,
            )
            .unwrap();
            let sink = Sink { to: |_, step| STEPS.with(|q| q.borrow_mut().push_back(step)), id: 0 };
            let data = std::env::temp_dir().join("svitlo-web-test");
            let mut search = open(hwnd, &data, url, city, street, sink).expect("engine");
            let t = Instant::now();
            let mut page = None;
            while page.is_none() && t.elapsed() < Duration::from_secs(60) {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                loop {
                    let Some(step) = STEPS.with(|q| q.borrow_mut().pop_front()) else { break };
                    if let Some(p) = search.step(step).expect("engine step") {
                        page = Some(p);
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let page = page.expect("no answer in a minute");
            println!("{city:?} + {street:?}: answered after {:?}", t.elapsed());
            drop(search);
            let mut rows = volyn::parse_lookup(&page).unwrap();
            sort_rows(&mut rows);
            (rows, posted.try_iter().collect())
        }
    }

    /// The whole search through the real WebView2 engine against a local stand-in of the
    /// form: no window is shown and the oblenergo site is not touched.
    #[test]
    #[ignore]
    fn fills_the_form_and_reads_the_answer() {
        assert!(engine_dll().is_some(), "no WebView2 Runtime");
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let (url, posted) = fake_site();

            // A place alone: one search per vowel, never one without a street.
            let (rows, bodies) = browse(&url, &posted, "с. Боголюби", "");
            assert_eq!(bodies.len(), STREET_PARTS.len(), "{bodies:?}");
            assert!(bodies.iter().all(|b| b.starts_with("formCity=%D0%91%D0%BE%D0%B3%D0%BE%D0%BB%D1%8E%D0%B1%D0%B8&")));
            assert!(bodies.iter().all(|b| !form_value(b, "formStreet").is_empty()), "{bodies:?}");
            let streets: Vec<&str> = rows.iter().map(|r| r.street.as_str()).collect();
            assert_eq!(streets, ["Будівельників", "Лесі Українки", "Миру", "Садова"]);
            assert_eq!(rows[1].queue, None);
            assert_eq!(rows[0].queue, crate::schedule::queue_index("4.1"));

            // With a street: one search.
            let (rows, bodies) = browse(&url, &posted, "Боголюби", "Миру");
            assert_eq!(bodies.len(), 1, "{bodies:?}");
            assert_eq!(form_value(&bodies[0], "formStreet"), "Миру");
            assert_eq!(rows.len(), 1);
            assert_eq!((rows[0].street.as_str(), rows[0].houses.as_str()), ("Миру", "1, 2"));
        }
    }
}
