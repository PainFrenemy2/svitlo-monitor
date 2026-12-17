//! Recognises the official outage table published as a PNG image.
//!
//! The image is decoded row by row, so only one row of pixels lives in memory. Each pixel
//! row is split into runs of non-white pixels; a long chain of equally wide, uniformly
//! coloured runs is a row of table cells. Vertically adjacent pixel rows with the same cells
//! form a band, and the tall bands are the data rows of the table (header rows contain text,
//! so they never make tall uniform bands). The light/dark split of cell colours is computed
//! from the image itself, so a palette tweak on the website does not break recognition.

use crate::kyiv::Date;
use crate::title::Corner;
use std::io::Cursor;

/// Data rows of the table, top to bottom; `true` = dark cell (no power).
#[derive(Debug)]
pub struct Table {
    pub rows: Vec<Vec<bool>>,
    /// The day named in the title of the image, if it could be read.
    pub date: Option<Date>,
}

struct RowSig {
    y: u32,
    x0: u32,
    x1: u32,
    lum: Vec<f32>,
    label_light: bool,
}

struct Band {
    y0: u32,
    y1: u32,
    x0: u32,
    x1: u32,
    pattern: Vec<bool>,
    light_labels: u32,
}

pub fn recognize(png: &[u8]) -> Result<Table, String> {
    let mut sigs = Vec::new();
    let mut corner: Option<Corner> = None;
    decode_rows(png, |y, rgb| {
        corner.get_or_insert_with(|| Corner::new(rgb.len() / 3)).push(rgb);
        if let Some(s) = analyze_row(y, rgb) {
            sigs.push(s);
        }
    })?;
    if sigs.is_empty() {
        return Err("таблицю на зображенні не знайдено".into());
    }

    let threshold = split_threshold(sigs.iter().flat_map(|s| s.lum.iter().copied()));
    let mut bands: Vec<Band> = Vec::new();
    for s in &sigs {
        let pattern: Vec<bool> = s.lum.iter().map(|&l| l < threshold).collect();
        if let Some(b) = bands.last_mut()
            && b.y1 == s.y
            && b.pattern == pattern
            && b.x0.abs_diff(s.x0) <= 3
            && b.x1.abs_diff(s.x1) <= 3
        {
            b.y1 = s.y + 1;
            b.light_labels += s.label_light as u32;
            continue;
        }
        bands.push(Band { y0: s.y, y1: s.y + 1, x0: s.x0, x1: s.x1, pattern, light_labels: s.label_light as u32 });
    }

    // Data rows are the tall bands; short ones are header padding or anti-aliasing seams.
    let max_h = bands.iter().map(|b| b.y1 - b.y0).max().unwrap_or(0);
    let mut rows: Vec<&Band> = bands.iter().filter(|b| b.y1 - b.y0 >= 4 && (b.y1 - b.y0) * 2 >= max_h).collect();

    // All data rows share one cell count; keep the dominant one.
    let mut counts: Vec<(usize, usize)> = Vec::new();
    for b in &rows {
        match counts.iter_mut().find(|(n, _)| *n == b.pattern.len()) {
            Some(c) => c.1 += 1,
            None => counts.push((b.pattern.len(), 1)),
        }
    }
    let cells = counts.iter().max_by_key(|c| c.1).map(|c| c.0).unwrap_or(0);
    rows.retain(|b| b.pattern.len() == cells);

    // Data rows have a light row label on their left; drop anything else if labels exist.
    if rows.iter().any(|b| b.light_labels * 2 >= b.y1 - b.y0) {
        rows.retain(|b| b.light_labels * 2 >= b.y1 - b.y0);
    }

    if rows.is_empty() {
        return Err("рядки таблиці не знайдено".into());
    }
    let date = corner.and_then(|c| c.date());
    Ok(Table { rows: rows.iter().map(|b| b.pattern.clone()).collect(), date })
}

/// Two-means split of cell luminances. With a single cluster (a day without outages, or
/// all-dark) fall back to an absolute mid-grey threshold.
fn split_threshold(values: impl Iterator<Item = f32>) -> f32 {
    let v: Vec<f32> = values.collect();
    let lo0 = v.iter().copied().fold(f32::MAX, f32::min);
    let hi0 = v.iter().copied().fold(f32::MIN, f32::max);
    if v.is_empty() || hi0 - lo0 < 40.0 {
        return 150.0;
    }
    let (mut lo, mut hi) = (lo0, hi0);
    for _ in 0..24 {
        let t = (lo + hi) / 2.0;
        let (mut sl, mut nl, mut sh, mut nh) = (0.0, 0u32, 0.0, 0u32);
        for &x in &v {
            if x < t {
                sl += x;
                nl += 1;
            } else {
                sh += x;
                nh += 1;
            }
        }
        if nl == 0 || nh == 0 {
            break;
        }
        lo = sl / nl as f32;
        hi = sh / nh as f32;
    }
    (lo + hi) / 2.0
}

#[inline]
fn lum(r: u8, g: u8, b: u8) -> f32 {
    0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32
}

fn analyze_row(y: u32, rgb: &[u8]) -> Option<RowSig> {
    let w = rgb.len() / 3;
    let px = |x: usize| (rgb[3 * x], rgb[3 * x + 1], rgb[3 * x + 2]);
    let white = |x: usize| {
        let (r, g, b) = px(x);
        r >= 226 && g >= 226 && b >= 226
    };

    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut x = 0;
    while x < w {
        if white(x) {
            x += 1;
            continue;
        }
        let s = x;
        while x < w && !white(x) {
            x += 1;
        }
        runs.push((s, x));
    }

    // Longest chain of similar-width runs separated by thin gaps.
    let min_w = (w / 250).max(6);
    let mut best = (0usize, 0usize);
    let mut i = 0;
    while i < runs.len() {
        let wi = runs[i].1 - runs[i].0;
        if wi < min_w {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < runs.len() {
            let wj = runs[j].1 - runs[j].0;
            let gap = runs[j].0 - runs[j - 1].1;
            if wj.abs_diff(wi) > (wi * 12 / 100).max(2) || gap > (wi / 4).max(4) {
                break;
            }
            j += 1;
        }
        if j - i > best.1 {
            best = (i, j - i);
        }
        i = j.max(i + 1);
    }
    if best.1 < 12 {
        return None;
    }

    let chain = &runs[best.0..best.0 + best.1];
    let mut lums = Vec::with_capacity(chain.len());
    for &(a, b) in chain {
        let cw = b - a;
        let (ia, ib) = (a + cw / 5, b - cw / 5);
        if ib <= ia {
            return None;
        }
        let (mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32);
        for x in ia..ib {
            let (r, g, bb) = px(x);
            sr += r as u32;
            sg += g as u32;
            sb += bb as u32;
        }
        let n = (ib - ia) as u32;
        let (mr, mg, mb) = ((sr / n) as i32, (sg / n) as i32, (sb / n) as i32);
        let close = (ia..ib)
            .filter(|&x| {
                let (r, g, bb) = px(x);
                (r as i32 - mr).abs() <= 24 && (g as i32 - mg).abs() <= 24 && (bb as i32 - mb).abs() <= 24
            })
            .count();
        if close * 100 < (ib - ia) * 90 {
            return None; // text inside the cell: a header row
        }
        lums.push(lum(mr as u8, mg as u8, mb as u8));
    }

    let label_light = best.0 > 0 && {
        let (a, b) = runs[best.0 - 1];
        let light = (a..b)
            .filter(|&x| {
                let (r, g, bb) = px(x);
                lum(r, g, bb) > 165.0
            })
            .count();
        light * 2 >= b - a
    };

    Some(RowSig { y, x0: chain[0].0 as u32, x1: chain[chain.len() - 1].1 as u32, lum: lums, label_light })
}

/// Decodes a PNG and calls `f(y, rgb_row)` for every row, compositing alpha over white.
pub fn decode_rows(png: &[u8], mut f: impl FnMut(u32, &[u8])) -> Result<(), String> {
    let mut dec = png::Decoder::new(Cursor::new(png));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().map_err(|e| format!("PNG: {e}"))?;
    let (w, h, interlaced) = {
        let i = reader.info();
        (i.width as usize, i.height, i.interlaced)
    };
    if w == 0 || h == 0 || w > 12_000 || h > 12_000 {
        return Err("PNG: неочікуваний розмір".into());
    }
    let ch = match reader.output_color_type().0 {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgba => 4,
        _ => 3,
    };
    let mut rgb = vec![0u8; w * 3];
    let convert = |src: &[u8], out: &mut [u8]| {
        for x in 0..w {
            let p = &src[x * ch..x * ch + ch];
            let (r, g, b, a) = match ch {
                1 => (p[0], p[0], p[0], 255),
                2 => (p[0], p[0], p[0], p[1]),
                3 => (p[0], p[1], p[2], 255),
                _ => (p[0], p[1], p[2], p[3]),
            };
            let over_white = |c: u8| ((c as u32 * a as u32 + 255 * (255 - a as u32)) / 255) as u8;
            out[3 * x] = over_white(r);
            out[3 * x + 1] = over_white(g);
            out[3 * x + 2] = over_white(b);
        }
    };

    if interlaced {
        let size = reader.output_buffer_size().ok_or("PNG: завеликий")?;
        let mut buf = vec![0u8; size];
        reader.next_frame(&mut buf).map_err(|e| format!("PNG: {e}"))?;
        let line = w * ch;
        for y in 0..h as usize {
            convert(&buf[y * line..(y + 1) * line], &mut rgb);
            f(y as u32, &rgb);
        }
    } else {
        let mut y = 0u32;
        while let Some(row) = reader.next_row().map_err(|e| format!("PNG: {e}"))? {
            if row.data().len() < w * ch {
                return Err("PNG: пошкоджений рядок".into());
            }
            convert(row.data(), &mut rgb);
            f(y, &rgb);
            y += 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_24_data_rows_with_24_cells() {
        let t = recognize(include_bytes!("../tests/fixtures/gpv-2026-12-14.png")).unwrap();
        assert_eq!(t.rows.len(), 24);
        assert!(t.rows.iter().all(|r| r.len() == 24));
        assert_eq!(t.date, Some(Date::new(2026, 12, 14)));
    }

    #[test]
    fn rejects_non_table_images() {
        assert!(recognize(b"not a png").is_err());
        // The app icon has no table in it.
        let mut buf = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut buf, 64, 64);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&vec![200u8; 64 * 64 * 3]).unwrap();
        }
        assert!(recognize(&buf).is_err());
    }
}
