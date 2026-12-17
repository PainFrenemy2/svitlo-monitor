//! Світло — a tray monitor of Ukrainian power-outage schedules.
#![cfg_attr(not(test), windows_subsystem = "windows")]

mod app;
mod config;
mod flyout;
mod fmt;
mod gfx;
mod grid;
mod json;
mod kyiv;
mod label;
mod net;
mod notify;
mod providers;
mod schedule;
mod settings;
mod setup;
mod snapshot;
mod sys;
mod theme;
mod title;
mod tray;
mod ui;
mod update;
mod web;
mod win;
mod worker;

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, LPARAM, WPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, PostMessageW,
};
use windows::core::{PCWSTR, w};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    if let Some(i) = args.iter().position(|a| a == "--snapshot") {
        let dir = args.get(i + 1).map(String::as_str).unwrap_or("snapshots");
        if let Err(e) = snapshot::run(std::path::Path::new(dir)) {
            eprintln!("snapshot: {e}");
            std::process::exit(1);
        }
        return;
    }

    if args.iter().any(|a| a == "--uninstall") {
        return setup::run(setup::Mode::Uninstall);
    }
    if setup::wanted(&args) {
        return setup::run(setup::Mode::Install);
    }

    // Started by the previous version after it put this exe in place: let it quit first.
    let updated = args.iter().position(|a| a == "--updated").and_then(|i| args.get(i + 1)?.parse::<u32>().ok());
    if let Some(pid) = updated {
        update::wait_for(pid);
    }

    // One instance per user session; a second launch just opens the panel.
    let _mutex = unsafe { CreateMutexW(None, true, w!("Local\\SvitloMonitor.SingleInstance.v1")) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        if updated.is_some() {
            // The old copy is still running (it did not quit in time): it stays.
            return;
        }
        unsafe {
            if let Ok(h) = FindWindowW(app::HOST_CLASS, PCWSTR::null()) {
                // Let the running instance bring its panel to the front.
                let mut pid = 0;
                GetWindowThreadProcessId(h, Some(&mut pid));
                let _ = AllowSetForegroundWindow(pid);
                let _ = PostMessageW(Some(h), app::WM_SHOW_PANEL, WPARAM(0), LPARAM(0));
            }
        }
        return;
    }

    update::cleanup();
    config::adopt_old_files();
    let flag = |f: &str| args.iter().any(|a| a == f);
    app::run(flag("--autostart") || updated.is_some(), updated.is_some(), flag("--installed"));
}
