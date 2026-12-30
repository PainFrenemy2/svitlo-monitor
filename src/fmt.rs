use crate::kyiv::Date;

pub const MONTHS_GEN: [&str; 12] = [
    "січня",
    "лютого",
    "березня",
    "квітня",
    "травня",
    "червня",
    "липня",
    "серпня",
    "вересня",
    "жовтня",
    "листопада",
    "грудня",
];
pub const WEEKDAYS: [&str; 7] = ["понеділок", "вівторок", "середа", "четвер", "пʼятниця", "субота", "неділя"];

pub fn hm(min: u32) -> String {
    format!("{:02}:{:02}", min / 60, min % 60)
}

pub fn when(abs_min: i64, today: Date) -> String {
    let day = abs_min.div_euclid(1440);
    let min = abs_min.rem_euclid(1440) as u32;
    let base = today.days();
    if day == base + 1 && min == 0 {
        return "24:00".into();
    }
    match day - base {
        0 => hm(min),
        1 => format!("завтра о {}", hm(min)),
        -1 => format!("вчора о {}", hm(min)),
        _ => {
            let d = Date::from_days(day);
            format!("{} {} о {}", d.d, MONTHS_GEN[(d.m - 1) as usize], hm(min))
        }
    }
}

pub fn at(abs_min: i64, today: Date) -> String {
    let text = when(abs_min, today);
    if text.starts_with(|c: char| c.is_ascii_digit()) && text.len() == 5 { format!("о {text}") } else { text }
}

pub fn until(abs_min: i64, today: Date) -> String {
    when(abs_min, today).replace(" о ", " ")
}

pub fn day_long(d: Date) -> String {
    format!("{}, {} {}", WEEKDAYS[d.weekday()], d.d, MONTHS_GEN[(d.m - 1) as usize])
}

pub fn day_month(d: Date) -> String {
    format!("{} {}", d.d, MONTHS_GEN[(d.m - 1) as usize])
}

pub fn span(min: u32) -> String {
    if min < 60 {
        format!("{min} хв")
    } else if min.is_multiple_of(60) {
        format!("{} год", min / 60)
    } else if min % 60 == 30 {
        format!("{},5 год", min / 60)
    } else {
        format!("{} год {} хв", min / 60, min % 60)
    }
}

pub fn countdown(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 600 {
        return format!("{}:{:02}", secs / 60, secs % 60);
    }
    let total = (secs + 59) / 60;
    let (h, m) = (total / 60, total % 60);
    match (h, m) {
        (0, m) => format!("{m} хв"),
        (h, 0) => format!("{h} год"),
        (h, m) => format!("{h} год {m} хв"),
    }
}

pub fn countdown_min(mins: i64) -> String {
    let mins = mins.max(0);
    let (h, m) = (mins / 60, mins % 60);
    match (h, m) {
        (0, 0) => "менше хвилини".into(),
        (0, m) => format!("{m} хв"),
        (h, 0) => format!("{h} год"),
        (h, m) => format!("{h} год {m} хв"),
    }
}

pub fn intervals(iv: &[(u32, u32)]) -> String {
    if iv.is_empty() {
        return "без відключень".into();
    }
    iv.iter().map(|&(a, b)| format!("{}–{}", hm(a), hm(b))).collect::<Vec<_>>().join(", ")
}

pub fn count(n: usize, one: &str, few: &str, many: &str) -> String {
    let word = match (n % 10, n % 100) {
        (1, r) if r != 11 => one,
        (2..=4, r) if !(12..=14).contains(&r) => few,
        _ => many,
    };
    format!("{n} {word}")
}

pub fn ago(secs: i64) -> String {
    match secs.max(0) {
        0..=9 => "щойно".into(),
        s @ 10..=59 => format!("{s} с тому"),
        s @ 60..=3599 => format!("{} хв тому", s / 60),
        s => format!("{} год тому", s / 3600),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(hm(0), "00:00");
        assert_eq!(hm(1440), "24:00");
        assert_eq!(span(30), "30 хв");
        assert_eq!(span(210), "3,5 год");
        assert_eq!(span(120), "2 год");
        assert_eq!(countdown(4320), "1 год 12 хв");
        assert_eq!(countdown(4321), "1 год 13 хв");
        assert_eq!(countdown(2520), "42 хв");
        assert_eq!(countdown(581), "9:41");
        assert_eq!(intervals(&[(690, 900), (1110, 1320)]), "11:30–15:00, 18:30–22:00");
        assert_eq!(day_long(Date::new(2026, 12, 14)), "понеділок, 14 грудня");
        let today = Date::new(2026, 12, 14);
        assert_eq!(when(today.days() * 1440 + 1110, today), "18:30");
        assert_eq!(when(today.add_days(1).days() * 1440, today), "24:00");
        assert_eq!(when(today.add_days(1).days() * 1440 + 90, today), "завтра о 01:30");
        assert_eq!(at(today.days() * 1440 + 960, today), "о 16:00");
        assert_eq!(at(today.add_days(1).days() * 1440 + 90, today), "завтра о 01:30");
        assert_eq!(until(today.add_days(1).days() * 1440 + 90, today), "завтра 01:30");
        assert_eq!(until(today.add_days(2).days() * 1440 + 90, today), "16 грудня 01:30");
        let matches = |n| count(n, "збіг", "збіги", "збігів");
        assert_eq!(
            [matches(1), matches(3), matches(5), matches(11), matches(21), matches(112)],
            ["1 збіг", "3 збіги", "5 збігів", "11 збігів", "21 збіг", "112 збігів"]
        );
    }
}
