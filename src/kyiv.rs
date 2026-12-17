//! Calendar arithmetic and Kyiv wall-clock time.
//!
//! Outage schedules are published in Kyiv local time, so every "now" is computed in the
//! Europe/Kyiv zone ("FLE Standard Time" in Windows) regardless of the PC's own time zone.

use std::sync::OnceLock;

use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTimeAsFileTime};
use windows::Win32::System::Time::{
    DYNAMIC_TIME_ZONE_INFORMATION, EnumDynamicTimeZoneInformation, FileTimeToSystemTime,
    SystemTimeToTzSpecificLocalTimeEx,
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct Date {
    pub y: i32,
    pub m: u32,
    pub d: u32,
}

impl Date {
    pub const fn new(y: i32, m: u32, d: u32) -> Self {
        Date { y, m, d }
    }

    /// Days since 1970-01-01 in the proleptic Gregorian calendar.
    pub fn days(self) -> i64 {
        let y = if self.m <= 2 { self.y as i64 - 1 } else { self.y as i64 };
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = y - era * 400;
        let m = self.m as i64;
        let mp = if m > 2 { m - 3 } else { m + 9 };
        let doy = (153 * mp + 2) / 5 + self.d as i64 - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    pub fn from_days(z: i64) -> Self {
        let z = z + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        let y = (yoe + era * 400 + i64::from(m <= 2)) as i32;
        Date { y, m, d }
    }

    pub fn add_days(self, n: i64) -> Self {
        Self::from_days(self.days() + n)
    }

    /// 0 = Monday … 6 = Sunday.
    pub fn weekday(self) -> usize {
        (self.days() + 3).rem_euclid(7) as usize
    }

    /// Parses `YYYY-MM-DD`; anything after the tenth character is ignored.
    pub fn parse(s: &str) -> Option<Self> {
        let b = s.as_bytes();
        if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
            return None;
        }
        let y = s.get(0..4)?.parse().ok()?;
        let m = s.get(5..7)?.parse().ok()?;
        let d = s.get(8..10)?.parse().ok()?;
        if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
            return None;
        }
        Some(Date { y, m, d })
    }

    pub fn iso(self) -> String {
        format!("{:04}-{:02}-{:02}", self.y, self.m, self.d)
    }
}

/// A moment expressed on the Kyiv wall clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Now {
    pub date: Date,
    /// Seconds since Kyiv midnight.
    pub sec: u32,
    /// Real Unix time (UTC seconds).
    pub unix: i64,
}

impl Now {
    /// Minutes since Kyiv midnight.
    pub fn minute(&self) -> u32 {
        self.sec / 60
    }

    /// Wall-clock minute counter: `days * 1440 + minute`. All schedule maths uses it.
    pub fn abs_min(&self) -> i64 {
        self.date.days() * 1440 + self.minute() as i64
    }

    pub fn abs_sec(&self) -> i64 {
        self.date.days() * 86_400 + self.sec as i64
    }

    /// A synthetic moment (tests, screenshots).
    pub fn at(date: Date, hh: u32, mm: u32) -> Self {
        Now { date, sec: hh * 3600 + mm * 60, unix: 1_797_000_000 }
    }
}

fn kyiv_zone() -> Option<&'static DYNAMIC_TIME_ZONE_INFORMATION> {
    static ZONE: OnceLock<Option<DYNAMIC_TIME_ZONE_INFORMATION>> = OnceLock::new();
    ZONE.get_or_init(|| unsafe {
        for i in 0..1024 {
            let mut tz = DYNAMIC_TIME_ZONE_INFORMATION::default();
            if EnumDynamicTimeZoneInformation(i, &mut tz) != 0 {
                break;
            }
            // Windows leaves garbage after the terminator: only the part before it counts.
            if tz
                .TimeZoneKeyName
                .split(|&c| c == 0)
                .next()
                .is_some_and(|k| k.iter().copied().eq("FLE Standard Time".encode_utf16()))
            {
                return Some(tz);
            }
        }
        None
    })
    .as_ref()
}

pub fn now() -> Now {
    let ft = unsafe { GetSystemTimeAsFileTime() };
    let ticks = ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64;
    let unix = (ticks / 10_000_000) as i64 - 11_644_473_600;
    from_unix(unix).unwrap_or_else(|| {
        let local = unsafe { GetLocalTime() };
        Now {
            date: Date::new(local.wYear as i32, local.wMonth as u32, local.wDay as u32),
            sec: local.wHour as u32 * 3600 + local.wMinute as u32 * 60 + local.wSecond as u32,
            unix,
        }
    })
}

/// Kyiv wall-clock time of a Unix timestamp.
pub fn from_unix(unix: i64) -> Option<Now> {
    let ticks = (unix + 11_644_473_600).checked_mul(10_000_000)? as u64;
    let ft = windows::Win32::Foundation::FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    unsafe {
        FileTimeToSystemTime(&ft, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTimeEx(Some(kyiv_zone()?), &utc, &mut local).ok()?;
    }
    Some(Now {
        date: Date::new(local.wYear as i32, local.wMonth as u32, local.wDay as u32),
        sec: local.wHour as u32 * 3600 + local.wMinute as u32 * 60 + local.wSecond as u32,
        unix,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_days() {
        for z in [-800_000_i64, -1, 0, 1, 19_000, 20_801, 2_000_000] {
            assert_eq!(Date::from_days(z).days(), z);
        }
        assert_eq!(Date::new(1970, 1, 1).days(), 0);
        assert_eq!(Date::new(2026, 12, 14).add_days(1), Date::new(2026, 12, 15));
        assert_eq!(Date::new(2026, 12, 31).add_days(1), Date::new(2027, 1, 1));
        assert_eq!(Date::new(2028, 3, 1).add_days(-1), Date::new(2028, 2, 29));
    }

    #[test]
    fn weekday_and_parse() {
        assert_eq!(Date::new(2026, 12, 14).weekday(), 0); // Monday
        assert_eq!(Date::new(1970, 1, 1).weekday(), 3); // Thursday
        assert_eq!(Date::parse("2026-12-14T22:10:54+00:00"), Some(Date::new(2026, 12, 14)));
        assert_eq!(Date::parse("2026-13-14"), None);
        assert_eq!(Date::parse("bad"), None);
    }

    #[test]
    fn converts_unix_to_kyiv() {
        // 2026-12-14 20:36:21 UTC = 22:36:21 in Kyiv (EET, UTC+2)
        let n = from_unix(1_797_280_581).unwrap();
        assert_eq!((n.date, n.sec), (Date::new(2026, 12, 14), 22 * 3600 + 36 * 60 + 21));
        // Summer time: 2026-07-01 12:00 UTC = 15:00 (EEST, UTC+3)
        let n = from_unix(1_782_907_200).unwrap();
        assert_eq!((n.date, n.minute()), (Date::new(2026, 7, 1), 15 * 60));
    }
}
