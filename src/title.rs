use crate::kyiv::Date;

const TW: usize = 8;
const TH: usize = 12;
const INK: u8 = 110;
const MAX_DIFF: f32 = 34.0;
const MIN_MARGIN: f32 = 5.0;

pub struct Corner {
    w: usize,
    max_h: usize,
    lum: Vec<u8>,
}

impl Corner {
    pub fn new(image_w: usize) -> Self {
        Self { w: image_w / 2, max_h: image_w / 5, lum: Vec::new() }
    }

    pub fn push(&mut self, rgb: &[u8]) {
        if self.lum.len() < self.w * self.max_h {
            let lum = |p: &[u8]| ((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000) as u8;
            self.lum.extend(rgb.as_chunks::<3>().0.iter().take(self.w).map(|p| lum(p)));
        }
    }

    pub fn dates(&self) -> Vec<Date> {
        let mut found = Vec::new();
        self.scan((0, self.w), (0, self.lum.len() / self.w.max(1)), &mut found);
        found
    }

    fn scan(&self, xs: Span, ys: Span, found: &mut Vec<Date>) {
        let dark = |x: usize, y: usize| self.lum[y * self.w + x] < 255 - INK;
        for (y0, y1) in runs(ys, |y| (xs.0..xs.1).any(|x| dark(x, y))) {
            let mut blocks: Vec<Span> = Vec::new();
            for (x0, x1) in runs(xs, |x| (y0..y1).any(|y| dark(x, y))) {
                match blocks.last_mut() {
                    Some(b) if x0 - b.1 <= y1 - y0 => b.1 = x1,
                    _ => blocks.push((x0, x1)),
                }
            }
            match blocks[..] {
                [block] if (y0, y1) == ys => found.extend(self.line(block, ys)),
                _ => blocks.iter().for_each(|&b| self.scan(b, (y0, y1), found)),
            }
        }
    }

    fn line(&self, xs: Span, (y0, y1): Span) -> Option<Date> {
        let h = y1 - y0;
        if h < 10 {
            return None;
        }
        let lum = |x: usize, y: usize| self.lum[y * self.w + x] as u32;
        let dark = (y0..y1).flat_map(|y| (xs.0..xs.1).map(move |x| lum(x, y))).min()?;
        let ink = |x: usize, y: usize| ((255 - lum(x, y)) * 255 / (255 - dark).max(1)) as u8;
        let glyphs: Vec<Glyph> = runs(xs, |x| (y0..y1).any(|y| ink(x, y) > INK))
            .into_iter()
            .map(|(x0, x1)| {
                let solid = |y: &usize| (x0..x1).any(|x| ink(x, *y) > INK);
                let top = (y0..y1).find(solid).unwrap_or(y0);
                let end = (y0..y1).rev().find(solid).map_or(y1, |y| y + 1);
                let (gw, gh) = (x1 - x0, end - top);
                if gw * 3 < h && gh * 3 < h {
                    Glyph::Dot
                } else if gh * 10 < h * 8 || gw * 3 < h || gw > h {
                    Glyph::Other
                } else {
                    digit(&shrink(ink, (x0, x1), (top, end))).map_or(Glyph::Other, Glyph::Digit)
                }
            })
            .collect();
        glyphs.windows(10).find_map(date_of)
    }
}

type Span = (usize, usize);

#[derive(Clone, Copy)]
enum Glyph {
    Digit(u8),
    Dot,
    Other,
}

fn date_of(g: &[Glyph]) -> Option<Date> {
    let mut text = String::with_capacity(10);
    for (i, g) in g.iter().enumerate() {
        match (g, i) {
            (Glyph::Dot, 2 | 5) => {}
            (Glyph::Digit(d), 0 | 1 | 3 | 4 | 6..) => text.push((b'0' + d) as char),
            _ => return None,
        }
    }
    let iso = format!("{}-{}-{}", &text[4..], &text[2..4], &text[..2]);
    Date::parse(&iso).filter(|d| d.iso() == iso && Date::from_days(d.days()) == *d)
}

fn runs((from, to): Span, on: impl Fn(usize) -> bool) -> Vec<Span> {
    let mut out = Vec::new();
    let mut start = None;
    for i in from..=to {
        match (i < to && on(i), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                out.push((s, i));
                start = None;
            }
            _ => {}
        }
    }
    out
}

fn shrink(ink: impl Fn(usize, usize) -> u8, (x0, x1): Span, (y0, y1): Span) -> [f32; TW * TH] {
    let edge = |a: usize, b: usize, i: usize, n: usize| a as f32 + (b - a) as f32 * i as f32 / n as f32;
    let mut out = [0.0; TW * TH];
    for (k, o) in out.iter_mut().enumerate() {
        let (i, j) = (k % TW, k / TW);
        let (l, r) = (edge(x0, x1, i, TW), edge(x0, x1, i + 1, TW));
        let (t, b) = (edge(y0, y1, j, TH), edge(y0, y1, j + 1, TH));
        let (mut sum, mut area) = (0.0, 0.0);
        for y in t as usize..(b.ceil() as usize).min(y1) {
            let wy = b.min(y as f32 + 1.0) - t.max(y as f32);
            for x in l as usize..(r.ceil() as usize).min(x1) {
                let a = wy * (r.min(x as f32 + 1.0) - l.max(x as f32));
                sum += a * ink(x, y) as f32;
                area += a;
            }
        }
        *o = sum / f32::max(area, 1e-6);
    }
    out
}

fn digit(g: &[f32; TW * TH]) -> Option<u8> {
    let (mut best, mut next) = ((f32::MAX, 0), f32::MAX);
    for (d, t) in DIGITS.iter().enumerate() {
        let diff = g.iter().zip(t).map(|(a, &b)| (a - b as f32).abs()).sum::<f32>() / g.len() as f32;
        if diff < best.0 {
            next = best.0;
            best = (diff, d as u8);
        } else {
            next = next.min(diff);
        }
    }
    (best.0 <= MAX_DIFF && next - best.0 >= MIN_MARGIN).then_some(best.1)
}

#[rustfmt::skip]
const DIGITS: [[u8; TW * TH]; 10] = [
    [
        2, 79, 202, 248, 238, 165, 33, 0,
        64, 243, 254, 218, 232, 255, 197, 15,
        176, 255, 167, 18, 36, 233, 253, 83,
        244, 255, 76, 0, 0, 167, 255, 155,
        255, 255, 47, 0, 0, 137, 255, 191,
        255, 255, 37, 0, 0, 127, 255, 207,
        255, 255, 37, 0, 0, 127, 255, 207,
        255, 255, 48, 0, 0, 139, 255, 189,
        239, 255, 78, 0, 0, 171, 255, 150,
        164, 255, 171, 18, 41, 237, 252, 75,
        53, 237, 254, 219, 234, 255, 184, 11,
        1, 67, 195, 246, 235, 154, 25, 0,
    ],
    [
        0, 14, 129, 250, 255, 103, 0, 0,
        49, 193, 253, 253, 255, 103, 0, 0,
        171, 238, 111, 226, 255, 103, 0, 0,
        107, 33, 9, 223, 255, 103, 0, 0,
        0, 0, 9, 223, 255, 103, 0, 0,
        0, 0, 9, 223, 255, 103, 0, 0,
        0, 0, 9, 223, 255, 103, 0, 0,
        0, 0, 9, 223, 255, 103, 0, 0,
        0, 0, 9, 223, 255, 103, 0, 0,
        2, 3, 12, 223, 255, 104, 3, 3,
        147, 188, 190, 246, 255, 215, 188, 188,
        200, 255, 255, 255, 255, 255, 255, 255,
    ],
    [
        1, 64, 194, 244, 245, 199, 75, 2,
        49, 236, 255, 229, 227, 255, 243, 61,
        145, 255, 199, 29, 27, 196, 255, 148,
        59, 95, 55, 0, 0, 148, 255, 168,
        0, 0, 0, 0, 20, 211, 255, 121,
        0, 0, 0, 5, 171, 254, 226, 30,
        0, 0, 22, 180, 255, 237, 60, 0,
        0, 16, 191, 255, 220, 62, 0, 0,
        6, 166, 255, 221, 38, 0, 0, 0,
        102, 253, 239, 60, 19, 19, 19, 16,
        204, 255, 248, 220, 220, 220, 220, 188,
        215, 255, 255, 255, 255, 255, 255, 219,
    ],
    [
        2, 67, 194, 245, 244, 196, 70, 2,
        62, 240, 254, 226, 232, 255, 240, 56,
        169, 255, 178, 25, 34, 211, 255, 139,
        62, 93, 43, 0, 0, 159, 255, 154,
        0, 0, 0, 1, 40, 214, 252, 89,
        0, 0, 45, 219, 236, 238, 122, 7,
        0, 0, 48, 235, 245, 234, 147, 21,
        0, 0, 7, 33, 57, 191, 255, 157,
        71, 93, 28, 0, 0, 94, 255, 226,
        219, 255, 159, 26, 26, 164, 255, 206,
        102, 249, 254, 230, 230, 254, 251, 106,
        5, 90, 203, 246, 247, 208, 98, 6,
    ],
    [
        0, 0, 0, 30, 230, 255, 156, 0,
        0, 0, 0, 149, 255, 255, 156, 0,
        0, 0, 48, 245, 215, 255, 156, 0,
        0, 6, 184, 223, 119, 255, 156, 0,
        0, 82, 252, 104, 97, 255, 156, 0,
        14, 209, 205, 10, 97, 255, 156, 0,
        121, 248, 69, 0, 97, 255, 156, 0,
        238, 212, 75, 73, 142, 255, 185, 73,
        255, 255, 255, 255, 255, 255, 255, 255,
        118, 118, 118, 118, 170, 255, 202, 118,
        0, 0, 0, 0, 97, 255, 156, 0,
        0, 0, 0, 0, 97, 255, 156, 0,
    ],
    [
        61, 255, 255, 255, 255, 255, 255, 105,
        75, 255, 240, 188, 188, 188, 188, 78,
        90, 255, 190, 3, 3, 3, 3, 1,
        106, 255, 172, 17, 34, 26, 2, 0,
        120, 255, 215, 214, 251, 234, 141, 11,
        135, 255, 255, 221, 216, 254, 253, 121,
        76, 133, 104, 5, 3, 149, 255, 227,
        0, 0, 0, 0, 0, 64, 255, 255,
        61, 91, 37, 0, 0, 70, 255, 252,
        182, 255, 175, 25, 24, 174, 255, 194,
        71, 243, 255, 227, 225, 254, 241, 71,
        2, 74, 198, 246, 243, 193, 67, 2,
    ],
    [
        0, 13, 141, 228, 249, 210, 79, 2,
        5, 161, 255, 239, 220, 253, 240, 51,
        58, 248, 232, 53, 20, 171, 219, 97,
        134, 255, 147, 0, 0, 0, 0, 0,
        177, 255, 114, 109, 173, 156, 57, 0,
        198, 255, 220, 253, 255, 255, 237, 60,
        204, 255, 219, 47, 29, 191, 255, 177,
        189, 255, 138, 0, 0, 89, 255, 224,
        152, 255, 145, 0, 0, 82, 255, 225,
        77, 252, 224, 41, 18, 168, 255, 176,
        11, 184, 255, 232, 217, 253, 243, 69,
        0, 21, 155, 233, 248, 205, 77, 2,
    ],
    [
        255, 255, 255, 255, 255, 255, 255, 200,
        220, 220, 220, 220, 220, 235, 255, 196,
        19, 19, 19, 19, 21, 194, 255, 106,
        0, 0, 0, 0, 101, 253, 192, 11,
        0, 0, 0, 30, 222, 247, 67, 0,
        0, 0, 1, 141, 255, 177, 3, 0,
        0, 0, 32, 245, 253, 57, 0, 0,
        0, 0, 130, 255, 204, 6, 0, 0,
        0, 5, 214, 255, 128, 0, 0, 0,
        0, 48, 244, 253, 63, 0, 0, 0,
        0, 82, 254, 239, 37, 0, 0, 0,
        0, 102, 255, 229, 28, 0, 0, 0,
    ],
    [
        2, 79, 200, 245, 247, 208, 96, 5,
        65, 244, 251, 193, 188, 248, 249, 88,
        145, 255, 190, 8, 5, 171, 255, 170,
        142, 255, 171, 1, 0, 146, 255, 168,
        52, 234, 237, 110, 99, 227, 242, 71,
        1, 84, 243, 255, 255, 248, 106, 2,
        70, 242, 234, 121, 114, 224, 249, 99,
        189, 255, 129, 0, 0, 101, 255, 220,
        223, 255, 99, 0, 0, 74, 255, 251,
        191, 255, 158, 6, 4, 133, 255, 218,
        86, 247, 249, 191, 184, 245, 251, 110,
        3, 83, 200, 245, 247, 209, 99, 6,
    ],
    [
        2, 68, 195, 244, 241, 180, 39, 0,
        60, 240, 254, 222, 227, 255, 212, 23,
        163, 255, 188, 23, 32, 208, 254, 106,
        208, 255, 107, 0, 0, 122, 255, 178,
        203, 255, 117, 0, 0, 120, 255, 213,
        152, 255, 210, 39, 45, 212, 255, 227,
        43, 228, 255, 255, 253, 218, 255, 223,
        0, 47, 152, 174, 114, 99, 255, 203,
        0, 0, 0, 0, 0, 130, 255, 160,
        103, 220, 166, 19, 43, 223, 252, 80,
        54, 241, 253, 218, 234, 255, 182, 11,
        2, 80, 209, 249, 232, 153, 20, 0,
    ],
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_digit() {
        let png = include_bytes!("../tests/fixtures/title-dates.png");
        let mut c = Corner { w: 0, max_h: usize::MAX / 4096, lum: Vec::new() };
        crate::grid::decode_rows(png, |_, rgb| {
            c.w = rgb.len() / 3;
            c.push(rgb);
        })
        .unwrap();
        let want: Vec<&str> = include_str!("../tests/fixtures/title-dates.txt").lines().collect();
        assert_eq!(c.dates().iter().map(|d| d.iso()).collect::<Vec<_>>(), want);
    }

    #[test]
    fn reads_titles_next_to_a_growing_table() {
        let titles = [
            (&include_bytes!("../tests/fixtures/gpv-2026-12-14.png")[..], "2026-12-14"),
            (include_bytes!("../tests/fixtures/gpv-2026-12-15.png"), "2026-12-15"),
            (include_bytes!("../tests/fixtures/gpv-2026-12-17.png"), "2026-12-17"),
            (include_bytes!("../tests/fixtures/gpv-2026-12-30.png"), "2026-12-30"),
        ];
        for (png, day) in titles {
            for share in [2, 1] {
                let mut c = Corner { w: 0, max_h: 0, lum: Vec::new() };
                crate::grid::decode_rows(png, |_, rgb| {
                    c.w = rgb.len() / 3 / share;
                    c.max_h = rgb.len() / 3 / 5;
                    c.push(rgb);
                })
                .unwrap();
                eprintln!("{day} 1/{share}: {:?}", c.dates().iter().map(|d| d.iso()).collect::<Vec<_>>());
                assert_eq!(c.dates()[0].iso(), day);
            }
        }
    }

    #[test]
    fn only_real_dates() {
        let g = |s: &str| -> Vec<Glyph> {
            s.bytes().map(|b| if b == b'.' { Glyph::Dot } else { Glyph::Digit(b - b'0') }).collect()
        };
        assert_eq!(date_of(&g("17.12.2026")), Some(Date::new(2026, 12, 17)));
        assert_eq!(date_of(&g("31.02.2026")), None);
        assert_eq!(date_of(&g("17.13.2026")), None);
        assert_eq!(date_of(&g("1712.2026.")), None);
    }
}
