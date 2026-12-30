use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::kyiv;
use crate::net::Http;
use crate::outage::Address;
use crate::providers::{self, AddrRow, Fetched, Local, LookupError};
use crate::update::{self, Found};

pub const WM_WORKER: u32 = WM_APP + 2;

pub const POLL_SECS: u64 = 30;
const RETRY_SECS: [u64; 5] = [5, 10, 20, 40, 60];
const RECHECK_SECS: u64 = 600;
const BLOCKED_SECS: u64 = 3600;

pub enum Cmd {
    Refresh,
    SetRegion(String),
    Lookup { id: u32, city: String, street: String },
    Watch { id: u32, at: Option<Address> },
    CheckUpdate,
    Quit,
}

pub enum Event {
    Synced(Fetched),
    Failed { error: String, retry_secs: u64 },
    Lookup { id: u32, result: Result<Vec<AddrRow>, LookupError> },
    Local { id: u32, local: Local },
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
    let mut watch: (u32, Option<Address>) = (0, None);
    let mut days = Vec::new();
    let mut due = Instant::now();
    let mut check_due = due;
    let mut failures = 0usize;
    loop {
        let mut force = false;
        let next = if watch.0 > 0 { due.min(check_due) } else { due };
        match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(Cmd::Refresh) => force = true,
            Ok(Cmd::SetRegion(r)) => {
                provider = providers::make(&r);
                watch.1 = None;
                force = true;
            }
            Ok(Cmd::Lookup { id, city, street }) => {
                let result = match &provider {
                    Some(p) => p.lookup(&http, &city, &street),
                    None => Err(LookupError::Other("цей регіон ще не підтримується".into())),
                };
                post(t, Event::Lookup { id, result });
                continue;
            }
            Ok(Cmd::Watch { id, at }) => {
                watch = (id, at);
                check_due = Instant::now();
                continue;
            }
            Ok(Cmd::CheckUpdate) => {
                post(t, Event::Update(update::check(&http)));
                continue;
            }
            Ok(Cmd::Quit) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
        let Some(p) = provider.as_mut() else {
            post(
                t,
                Event::Failed {
                    error: "цей регіон ще не підтримується".into(), retry_secs: 0
                },
            );
            due = Instant::now() + Duration::from_secs(3600);
            check_due = due;
            continue;
        };
        if force || due <= Instant::now() {
            match p.poll(&http, force, &kyiv::now()) {
                Ok(f) => {
                    if failures > 0 || f.days != days {
                        days.clone_from(&f.days);
                        check_due = Instant::now();
                    }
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
        if watch.0 > 0 && (force || check_due <= Instant::now()) {
            let wait = match p.check(&http, watch.1.as_ref(), &kyiv::now()) {
                Ok(local) => {
                    let wait = local.next_secs;
                    post(t, Event::Local { id: watch.0, local });
                    wait
                }
                Err(LookupError::Blocked) => BLOCKED_SECS,
                Err(LookupError::Other(_)) => RECHECK_SECS,
            };
            check_due = Instant::now() + Duration::from_secs(wait);
        }
    }
}
