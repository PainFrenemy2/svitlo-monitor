//! Background sync thread. Sleeps on a channel between polls, so it costs nothing while
//! idle; results are posted to the UI thread as window messages.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::kyiv;
use crate::net::Http;
use crate::providers::{self, AddrRow, Fetched, LookupError};
use crate::update::{self, Found};

pub const WM_WORKER: u32 = WM_APP + 2;

/// Seconds between polls. The provider additionally aligns requests to a shared cache
/// window, so a schedule change shows up in well under a minute.
pub const POLL_SECS: u64 = 30;
const RETRY_SECS: [u64; 5] = [5, 10, 20, 40, 60];

pub enum Cmd {
    Refresh,
    SetRegion(String),
    Lookup {
        id: u32,
        city: String,
        street: String,
    },
    /// Ask GitHub for a newer version and download it.
    CheckUpdate,
    Quit,
}

pub enum Event {
    Synced(Fetched),
    Failed { error: String, retry_secs: u64 },
    Lookup { id: u32, result: Result<Vec<AddrRow>, LookupError> },
    Update(Result<Option<Found>, String>),
}

#[derive(Clone, Copy)]
struct Target(isize);

fn post(t: Target, ev: Event) {
    let p = Box::into_raw(Box::new(ev));
    unsafe {
        if PostMessageW(Some(HWND(t.0 as *mut _)), WM_WORKER, WPARAM(0), LPARAM(p as isize)).is_err() {
            drop(Box::from_raw(p));
        }
    }
}

pub fn spawn(hwnd: HWND, region: &str) -> Sender<Cmd> {
    let (tx, rx) = mpsc::channel();
    let target = Target(hwnd.0 as isize);
    let region = region.to_string();
    std::thread::Builder::new()
        .name("svitlo-sync".into())
        .stack_size(512 * 1024)
        .spawn(move || run(rx, target, region))
        .expect("cannot start the sync thread");
    tx
}

fn run(rx: Receiver<Cmd>, t: Target, region: String) {
    let http = match Http::new() {
        Ok(h) => h,
        Err(error) => return post(t, Event::Failed { error, retry_secs: 0 }),
    };
    let mut provider = providers::make(&region);
    let mut due = Instant::now();
    let mut failures = 0usize;
    loop {
        let force = match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
            Ok(Cmd::Refresh) => true,
            Ok(Cmd::SetRegion(r)) => {
                provider = providers::make(&r);
                true
            }
            Ok(Cmd::Lookup { id, city, street }) => {
                let result = match &provider {
                    Some(p) => p.lookup(&http, &city, &street),
                    None => Err(LookupError::Other("цей регіон ще не підтримується".into())),
                };
                post(t, Event::Lookup { id, result });
                continue;
            }
            Ok(Cmd::CheckUpdate) => {
                post(t, Event::Update(update::check(&http)));
                continue;
            }
            Ok(Cmd::Quit) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => false,
        };
        let Some(p) = provider.as_mut() else {
            post(
                t,
                Event::Failed {
                    error: "цей регіон ще не підтримується".into(), retry_secs: 0
                },
            );
            due = Instant::now() + Duration::from_secs(3600);
            continue;
        };
        match p.poll(&http, force, &kyiv::now()) {
            Ok(f) => {
                failures = 0;
                due = Instant::now() + Duration::from_secs(POLL_SECS);
                post(t, Event::Synced(f));
            }
            Err(error) => {
                let retry_secs = RETRY_SECS[failures.min(RETRY_SECS.len() - 1)];
                failures += 1;
                due = Instant::now() + Duration::from_secs(retry_secs);
                post(t, Event::Failed { error, retry_secs });
            }
        }
    }
}
