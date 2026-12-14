//! Minimal HTTPS client on top of WinHTTP: system TLS, system proxy, gzip, keep-alive.

use std::ffi::c_void;

use windows::Win32::Foundation::GetLastError;
use windows::Win32::Networking::WinHttp::*;
use windows::core::{HSTRING, PCWSTR, w};

pub struct Http {
    session: *mut c_void,
}

// The session handle is only ever used from the worker thread that owns it.
unsafe impl Send for Http {}

struct Handle(*mut c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

impl Drop for Http {
    fn drop(&mut self) {
        drop(Handle(self.session));
    }
}

pub struct Response {
    pub status: u32,
    pub headers: String,
    pub body: Vec<u8>,
}

const MAX_BODY: usize = 16 * 1024 * 1024;

fn net_error() -> String {
    let code = unsafe { GetLastError().0 };
    match code {
        12002 => "сервер не відповідає".into(),
        12007 => "немає інтернету".into(),
        12029..=12031 => "немає з'єднання з сервером".into(),
        12044 | 12045 | 12057 | 12175 => "помилка захищеного з'єднання".into(),
        _ => format!("помилка мережі ({code})"),
    }
}

impl Http {
    pub fn new() -> Result<Http, String> {
        unsafe {
            let s = WinHttpOpen(
                w!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) SvitloMonitor/1.0"),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            );
            if s.is_null() {
                return Err(net_error());
            }
            let _ = WinHttpSetTimeouts(s, 10_000, 10_000, 15_000, 25_000);
            Ok(Http { session: s })
        }
    }

    pub fn get(&self, url: &str, headers: &str) -> Result<Response, String> {
        self.request("GET", url, headers, None)
    }

    /// `headers` are CRLF-separated `Name: value` lines.
    pub fn request(&self, method: &str, url: &str, headers: &str, body: Option<&[u8]>) -> Result<Response, String> {
        let rest = url.strip_prefix("https://").ok_or("підтримується лише https")?;
        let (host, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        unsafe {
            let conn = Handle(WinHttpConnect(self.session, &HSTRING::from(host), INTERNET_DEFAULT_HTTPS_PORT, 0));
            if conn.0.is_null() {
                return Err(net_error());
            }
            let req = Handle(WinHttpOpenRequest(
                conn.0,
                &HSTRING::from(method),
                &HSTRING::from(path),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            ));
            if req.0.is_null() {
                return Err(net_error());
            }
            let decompress = (WINHTTP_DECOMPRESSION_FLAG_GZIP | WINHTTP_DECOMPRESSION_FLAG_DEFLATE).to_ne_bytes();
            let _ = WinHttpSetOption(Some(req.0), WINHTTP_OPTION_DECOMPRESSION, Some(&decompress));

            let hdr: Vec<u16> = headers.encode_utf16().collect();
            let (ptr, len) = match body {
                Some(b) => (Some(b.as_ptr() as *const c_void), b.len() as u32),
                None => (None, 0),
            };
            WinHttpSendRequest(req.0, (!hdr.is_empty()).then_some(&hdr[..]), ptr, len, len, 0)
                .map_err(|_| net_error())?;
            WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(|_| net_error())?;

            let mut status = 0u32;
            let mut size = 4u32;
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status as *mut u32 as *mut c_void),
                &mut size,
                std::ptr::null_mut(),
            )
            .map_err(|_| net_error())?;
            let headers = raw_headers(req.0);

            let mut out = Vec::new();
            loop {
                let mut avail = 0u32;
                WinHttpQueryDataAvailable(req.0, &mut avail).map_err(|_| net_error())?;
                if avail == 0 {
                    break;
                }
                let start = out.len();
                out.resize(start + avail as usize, 0);
                let mut read = 0u32;
                WinHttpReadData(req.0, out[start..].as_mut_ptr() as *mut c_void, avail, &mut read)
                    .map_err(|_| net_error())?;
                out.truncate(start + read as usize);
                if out.len() > MAX_BODY {
                    return Err("занадто велика відповідь сервера".into());
                }
                if read == 0 {
                    break;
                }
            }
            Ok(Response { status, headers, body: out })
        }
    }
}

unsafe fn raw_headers(req: *mut c_void) -> String {
    unsafe {
        let mut size = 0u32;
        let _ = WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_RAW_HEADERS_CRLF,
            PCWSTR::null(),
            None,
            &mut size,
            std::ptr::null_mut(),
        );
        if size == 0 || size > 64 * 1024 {
            return String::new();
        }
        let mut buf = vec![0u16; size as usize / 2 + 1];
        if WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_RAW_HEADERS_CRLF,
            PCWSTR::null(),
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut size,
            std::ptr::null_mut(),
        )
        .is_err()
        {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..size as usize / 2])
    }
}

/// `application/x-www-form-urlencoded` encoding.
pub fn form_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn encodes_cyrillic() {
        assert_eq!(super::form_encode("Луцьк"), "%D0%9B%D1%83%D1%86%D1%8C%D0%BA");
        assert_eq!(
            super::form_encode("Лесі Українки"),
            "%D0%9B%D0%B5%D1%81%D1%96+%D0%A3%D0%BA%D1%80%D0%B0%D1%97%D0%BD%D0%BA%D0%B8"
        );
    }
}
