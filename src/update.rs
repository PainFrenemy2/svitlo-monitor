//! Updates itself from the project's GitHub releases. Twice a day one small JSON request
//! asks for the latest release; a newer `SvitloMonitor.exe` is downloaded in the
//! background, checked against the SHA-256 GitHub publishes for it, and swapped in when no
//! window of the app is open. The new copy starts, waits for the old one to quit and goes on
//! where it left off. A copy that cannot replace itself (a write-protected folder) does not
//! download anything and only tells about the new version.

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
use windows::Win32::System::Threading::{
    CreateProcessW, OpenProcess, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, PROCESS_SYNCHRONIZE, STARTUPINFOW,
    WaitForSingleObject,
};
use windows::core::{PCWSTR, PWSTR};

use crate::json::Json;
use crate::net::Http;

const LATEST: &str = "https://api.github.com/repos/PainFrenemy2/svitlo-monitor/releases/latest";
/// Release page, for a copy that cannot update itself.
pub const RELEASES: &str = "https://github.com/PainFrenemy2/svitlo-monitor/releases/latest";
const ASSET: &str = "SvitloMonitor.exe";
/// How often to ask GitHub (and the first time, after start-up settles).
pub const CHECK_EVERY: Duration = Duration::from_secs(12 * 3600);
pub const FIRST_CHECK: Duration = Duration::from_secs(120);

/// A newer version, downloaded and verified.
#[derive(Clone, Debug)]
pub struct Update {
    pub version: String,
    pub file: PathBuf,
    /// SHA-256 the release publishes for it, lowercase hex.
    sha: String,
}

/// What the latest release means for this copy.
#[derive(Debug)]
pub enum Found {
    /// Downloaded and verified, ready to be put in place.
    Ready(Update),
    /// This copy cannot replace itself: only the version, to download by hand.
    Manual(String),
}

/// "v1.10.2" → (1, 10, 2); anything else (pre-releases included) → None.
pub fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let mut parts = s.trim().trim_start_matches(['v', 'V']).split('.');
    let mut next = || parts.next().map(|p| p.parse::<u32>().ok());
    let v = (next()??, next().unwrap_or(Some(0))?, next().unwrap_or(Some(0))?);
    parts.next().is_none().then_some(v)
}

pub fn current() -> (u32, u32, u32) {
    parse_version(env!("CARGO_PKG_VERSION")).unwrap_or_default()
}

fn sha256(data: &[u8]) -> Option<String> {
    let mut out = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) }
        .is_ok()
        .then(|| out.iter().map(|b| format!("{b:02x}")).collect())
}

/// The release's checksum of the exe: GitHub's `digest`, or the `SHA-256: …` line of
/// older release notes.
fn expected_sha(asset: &Json, notes: &str) -> Option<String> {
    let hex = |s: &str| (s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())).then(|| s.to_ascii_lowercase());
    if let Some(d) = asset.get("digest").and_then(Json::as_str).and_then(|d| d.strip_prefix("sha256:")) {
        return hex(d);
    }
    let i = notes.find("SHA-256")?;
    notes[i..].split(|c: char| !c.is_ascii_hexdigit()).find(|w| w.len() == 64).and_then(hex)
}

fn update_dir() -> PathBuf {
    crate::config::dirs().cache.join("update")
}

/// Whether a new exe can be put next to this one.
fn can_replace() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let probe = exe.with_extension("update-check");
    let ok = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// Asks GitHub for the latest release; downloads and verifies a newer exe.
pub fn check(http: &Http) -> Result<Option<Found>, String> {
    check_from(http, current())
}

fn check_from(http: &Http, have: (u32, u32, u32)) -> Result<Option<Found>, String> {
    let headers = format!(
        "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\nUser-Agent: SvitloMonitor/{}\r\n",
        env!("CARGO_PKG_VERSION")
    );
    let r = http.get(LATEST, &headers)?;
    if r.status != 200 {
        return Err(format!("GitHub відповів {}", r.status));
    }
    let j = Json::parse(&String::from_utf8_lossy(&r.body))?;
    let tag = j.get("tag_name").and_then(Json::as_str).ok_or("у відповіді немає версії")?;
    let Some(version) = parse_version(tag).filter(|&v| v > have) else { return Ok(None) };
    let version = format!("{}.{}.{}", version.0, version.1, version.2);
    if !can_replace() {
        return Ok(Some(Found::Manual(version)));
    }
    let asset = j
        .get("assets")
        .and_then(Json::as_array)
        .and_then(|a| a.iter().find(|x| x.get("name").and_then(Json::as_str) == Some(ASSET)))
        .ok_or("у випуску немає SvitloMonitor.exe")?;
    let url = asset.get("browser_download_url").and_then(Json::as_str).ok_or("немає посилання на файл")?;
    let notes = j.get("body").and_then(Json::as_str).unwrap_or("");
    // Without a checksum nothing is installed.
    let sha = expected_sha(asset, notes).ok_or("у випуску немає контрольної суми")?;

    let dir = update_dir();
    let file = dir.join(format!("SvitloMonitor-{version}.exe"));
    if std::fs::read(&file).ok().and_then(|b| sha256(&b)).as_deref() == Some(sha.as_str()) {
        return Ok(Some(Found::Ready(Update { version, file, sha })));
    }
    if !url.starts_with("https://github.com/") {
        return Err("неочікуване посилання на файл".into());
    }
    let r = http.get(url, &format!("User-Agent: SvitloMonitor/{}\r\n", env!("CARGO_PKG_VERSION")))?;
    if r.status != 200 {
        return Err(format!("файл оновлення: відповідь {}", r.status));
    }
    if !r.body.starts_with(b"MZ") || sha256(&r.body).as_deref() != Some(sha.as_str()) {
        return Err("файл оновлення пошкоджений".into());
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let part = file.with_extension("part");
    std::fs::write(&part, &r.body).map_err(|e| e.to_string())?;
    std::fs::rename(&part, &file).map_err(|e| e.to_string())?;
    Ok(Some(Found::Ready(Update { version, file, sha })))
}

fn old_copy(exe: &Path) -> PathBuf {
    let mut s = exe.as_os_str().to_owned();
    s.push(".old");
    PathBuf::from(s)
}

/// A running exe cannot be overwritten but can be renamed: `exe` moves aside to
/// `exe.old` and `new` is copied in its place. On failure everything is put back.
pub fn swap(exe: &Path, new: &Path) -> Result<(), String> {
    let old = old_copy(exe);
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old).map_err(|e| e.to_string())?;
    if let Err(e) = std::fs::copy(new, exe) {
        let _ = std::fs::remove_file(exe);
        let _ = std::fs::rename(&old, exe);
        return Err(e.to_string());
    }
    Ok(())
}

fn unswap(exe: &Path) {
    let _ = std::fs::remove_file(exe);
    let _ = std::fs::rename(old_copy(exe), exe);
}

/// Puts the new exe in place of the running one and starts it; the caller quits right
/// after. The download is checked once more first: it waited on disk.
pub fn install(u: &Update) -> Result<(), String> {
    let data = std::fs::read(&u.file).map_err(|e| e.to_string())?;
    if sha256(&data).as_deref() != Some(u.sha.as_str()) {
        let _ = std::fs::remove_file(&u.file);
        return Err("файл оновлення пошкоджений".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    swap(&exe, &u.file)?;
    if let Err(e) = start(&exe, &format!("--updated {}", std::process::id())) {
        unswap(&exe);
        return Err(e);
    }
    Ok(())
}

/// Starts `exe` with `args`, detached. Straight Win32: `std::process::Command` would cost
/// tens of kilobytes of code for nothing used here.
pub fn start(exe: &Path, args: &str) -> Result<(), String> {
    let path: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    let mut line: Vec<u16> = "\"".encode_utf16().chain(path[..path.len() - 1].iter().copied()).collect();
    line.extend(format!("\" {args}").encode_utf16().chain([0]));
    let si = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut pi = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessW(
            PCWSTR(path.as_ptr()),
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            false,
            PROCESS_CREATION_FLAGS(0),
            None,
            PCWSTR::null(),
            &si,
            &mut pi,
        )
        .map_err(|e| e.message())?;
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
    }
    Ok(())
}

/// In the new copy, before anything else: waits (at most a minute) for the old one to quit.
pub fn wait_for(old_pid: u32) {
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, old_pid) {
            WaitForSingleObject(h, 60_000);
            let _ = CloseHandle(h);
        }
    }
}

/// Removes the previous exe and downloaded files; harmless when there are none. Only the
/// copy that holds the single-instance lock calls it.
pub fn cleanup() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(old_copy(&exe));
    }
    // Only files in there; `remove_dir_all` would cost more code than this.
    let dir = update_dir();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            let _ = std::fs::remove_file(e.path());
        }
        let _ = std::fs::remove_dir(&dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse_version("v1.2.0"), Some((1, 2, 0)));
        assert_eq!(parse_version("1.10"), Some((1, 10, 0)));
        assert_eq!(parse_version("v2"), Some((2, 0, 0)));
        assert_eq!(parse_version("v1.2.0-beta"), None);
        assert_eq!(parse_version("v1.2.0.1"), None);
        assert!(parse_version("v1.10.0") > parse_version("v1.9.3"));
    }

    #[test]
    fn checksums() {
        assert_eq!(sha256(b"abc").as_deref(), Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
        let digest =
            Json::parse(r#"{"digest":"sha256:3AC2AC69732F12474004F7F6353808E49978FA18959AA6D02EA802ADBCCA2CC3"}"#)
                .unwrap();
        assert_eq!(
            expected_sha(&digest, "").as_deref(),
            Some("3ac2ac69732f12474004f7f6353808e49978fa18959aa6d02ea802adbcca2cc3")
        );
        let none = Json::parse("{}").unwrap();
        let notes = "SHA-256: `3ac2ac69732f12474004f7f6353808e49978fa18959aa6d02ea802adbcca2cc3`";
        assert!(expected_sha(&none, notes).is_some());
        assert_eq!(expected_sha(&none, "no checksum here"), None);
    }

    #[test]
    fn swaps_the_exe_and_puts_it_back_on_failure() {
        let dir = std::env::temp_dir().join(format!("svitlo-swap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (exe, new) = (dir.join("SvitloMonitor.exe"), dir.join("new.exe"));
        std::fs::write(&exe, "1.1").unwrap();
        std::fs::write(&new, "1.2").unwrap();
        swap(&exe, &new).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "1.2");
        assert_eq!(std::fs::read_to_string(old_copy(&exe)).unwrap(), "1.1");
        unswap(&exe);
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "1.1");
        // Nothing to copy: the exe stays as it was.
        assert!(swap(&exe, &dir.join("missing.exe")).is_err());
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "1.1");
        assert!(!old_copy(&exe).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Asks the real GitHub; run with LOCALAPPDATA pointing at a scratch folder.
    #[test]
    #[ignore]
    fn live_release() {
        let http = Http::new().unwrap();
        let t = std::time::Instant::now();
        let none = check(&http).unwrap();
        println!("this version {:?}: {none:?} ({:?})", current(), t.elapsed());
        let t = std::time::Instant::now();
        let Some(Found::Ready(u)) = check_from(&http, (1, 0, 0)).unwrap() else { panic!("no download") };
        println!("1.0.0 gets {} -> {} ({:?})", u.version, u.file.display(), t.elapsed());
        let data = std::fs::read(&u.file).unwrap();
        assert!(data.starts_with(b"MZ"));
        assert_eq!(sha256(&data).unwrap(), u.sha);
        // On disk already: only the small request again.
        let t = std::time::Instant::now();
        assert!(matches!(check_from(&http, (1, 0, 0)).unwrap(), Some(Found::Ready(_))));
        println!("again {:?}", t.elapsed());
    }

    /// Starts the release build from a folder with a space in its name, in snapshot mode
    /// (it draws PNGs offscreen and opens no windows), and swaps its exe while it runs.
    #[test]
    #[ignore]
    fn starts_a_copy_and_swaps_it_while_running() {
        let dir = std::env::temp_dir().join("svitlo start test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("SvitloMonitor.exe");
        let built = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/release/SvitloMonitor.exe");
        std::fs::copy(&built, &exe).unwrap();
        let shots = dir.join("shots");
        start(&exe, &format!("--snapshot \"{}\"", shots.display())).unwrap();
        std::fs::write(dir.join("new.exe"), "next version").unwrap();
        swap(&exe, &dir.join("new.exe")).expect("a running exe can be moved aside");
        let done = shots.join("settings-update.png");
        let t = std::time::Instant::now();
        while !done.exists() && t.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(100));
        }
        println!("snapshots after {:?}", t.elapsed());
        assert!(done.exists(), "the copy did not run with its arguments");
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "next version");
        std::fs::remove_file(old_copy(&exe)).expect("the old exe can go once it quit");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
