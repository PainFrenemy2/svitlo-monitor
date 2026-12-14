//! Tiny immediate-mode toolkit shared by the panel and the settings window.
//!
//! Every frame the window lays itself out from scratch and draws; interactive pieces
//! register a hit zone. Running the same code without a canvas measures the layout.

use crate::gfx::{Align, Canvas, Font, Gfx, Rect, glyph};
use crate::theme::{Color, Palette};

pub const BODY: Font = Font::text(13.0);
pub const SMALL: Font = Font::text(12.0);
pub const CAPTION: Font = Font::text(11.0);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Btn {
    Accent,
    Subtle,
}

pub struct Ui<'a, H: Copy + PartialEq> {
    c: Option<&'a Canvas<'a>>,
    pub g: &'a Gfx,
    pub p: &'a Palette,
    pub zones: Vec<(Rect, H)>,
    pub hover: Option<H>,
    pub pressed: Option<H>,
    pub mouse: Option<(f32, f32)>,
}

impl<'a, H: Copy + PartialEq> Ui<'a, H> {
    pub fn new(c: Option<&'a Canvas<'a>>, g: &'a Gfx, p: &'a Palette) -> Self {
        Ui { c, g, p, zones: Vec::new(), hover: None, pressed: None, mouse: None }
    }

    pub fn canvas(&self) -> Option<&'a Canvas<'a>> {
        self.c
    }

    pub fn zone(&mut self, r: Rect, h: H) {
        self.zones.push((r, h));
    }

    pub fn is_hover(&self, h: H) -> bool {
        self.hover == Some(h)
    }

    pub fn is_pressed(&self, h: H) -> bool {
        self.pressed == Some(h) && self.hover == Some(h)
    }

    // ------------------------------------------------------------ primitives

    pub fn fill(&self, r: Rect, c: Color) {
        if let Some(cv) = self.c {
            cv.fill(r, c);
        }
    }

    pub fn round(&self, r: Rect, radius: f32, c: Color) {
        if let Some(cv) = self.c {
            cv.round(r, radius, c);
        }
    }

    pub fn stroke(&self, r: Rect, radius: f32, c: Color, w: f32) {
        if let Some(cv) = self.c {
            cv.round_stroke(r, radius, c, w);
        }
    }

    pub fn circle(&self, x: f32, y: f32, radius: f32, c: Color) {
        if let Some(cv) = self.c {
            cv.circle(x, y, radius, c);
        }
    }

    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, c: Color, w: f32) {
        if let Some(cv) = self.c {
            cv.line(x0, y0, x1, y1, c, w);
        }
    }

    pub fn text(&self, s: &str, r: Rect, f: Font, c: Color, h: Align) {
        if let Some(cv) = self.c {
            cv.text(s, r, f, c, h, Align::Center);
        }
    }

    /// Wrapped paragraph; returns its height.
    pub fn para(&self, s: &str, x: f32, y: f32, w: f32, f: Font, c: Color) -> f32 {
        let h = self.g.measure_wrapped(s, f, w);
        if let Some(cv) = self.c {
            cv.text_wrapped(s, Rect::new(x, y, w, h + 2.0), f, c, Align::Start);
        }
        h
    }

    pub fn icon(&self, g: char, r: Rect, size: f32, c: Color) {
        if let Some(cv) = self.c {
            cv.icon(g, r, size, c);
        }
    }

    pub fn measure(&self, s: &str, f: Font) -> (f32, f32) {
        self.g.measure(s, f)
    }

    pub fn card(&self, r: Rect) {
        self.round(r, 8.0, self.p.card);
        self.stroke(r, 8.0, self.p.stroke.alpha(if self.p.dark { 0.55 } else { 1.0 }), 1.0);
    }

    fn hover_fill(&self, r: Rect, radius: f32, h: H) {
        if self.is_pressed(h) {
            self.round(r, radius, self.p.press);
        } else if self.is_hover(h) {
            self.round(r, radius, self.p.hover);
        }
    }

    // ------------------------------------------------------------ widgets

    pub fn icon_button(&mut self, r: Rect, g: char, h: H, spin_deg: Option<f32>) {
        self.zone(r, h);
        self.hover_fill(r, 6.0, h);
        let c = if self.is_hover(h) { self.p.text } else { self.p.text2 };
        match (self.c, spin_deg) {
            (Some(cv), Some(deg)) => {
                cv.rotate(deg, r.cx(), r.cy());
                cv.icon(g, r, 15.0, c);
                cv.reset_transform();
            }
            _ => self.icon(g, r, 15.0, c),
        }
    }

    pub fn button(&mut self, r: Rect, label: &str, kind: Btn, h: H, enabled: bool) {
        if enabled {
            self.zone(r, h);
        }
        let p = self.p;
        let (bg, fg) = match kind {
            Btn::Accent => {
                let bg = if !enabled {
                    p.accent.alpha(0.35)
                } else if self.is_pressed(h) {
                    p.accent.mix(p.bg, 0.2)
                } else if self.is_hover(h) {
                    p.accent.mix(Color::hex(0xFFFFFF), if p.dark { 0.12 } else { 0.25 })
                } else {
                    p.accent
                };
                (bg, if enabled { p.on_accent } else { p.on_accent.alpha(0.5) })
            }
            Btn::Subtle => {
                let bg = if self.is_pressed(h) {
                    p.card2.mix(p.bg, 0.3)
                } else if self.is_hover(h) {
                    p.card2.mix(p.text, 0.06)
                } else {
                    p.card2
                };
                (bg, if enabled { p.text } else { p.text3 })
            }
        };
        self.round(r, 6.0, bg);
        if kind == Btn::Subtle {
            self.stroke(r, 6.0, p.stroke, 1.0);
        }
        self.text(label, r, BODY.semibold(), fg, Align::Center);
    }

    /// Text link with an optional trailing glyph; returns its width.
    #[allow(clippy::too_many_arguments)]
    pub fn link(
        &mut self,
        x: f32,
        y: f32,
        h: f32,
        label: &str,
        trailing: Option<char>,
        hit: H,
        align_right: bool,
    ) -> f32 {
        let (tw, _) = self.measure(label, SMALL);
        let w = tw + if trailing.is_some() { 16.0 } else { 0.0 };
        let x = if align_right { x - w } else { x };
        let r = Rect::new(x - 6.0, y, w + 12.0, h);
        self.zone(r, hit);
        self.hover_fill(r, 6.0, hit);
        let c = if self.is_hover(hit) { self.p.text } else { self.p.text2 };
        self.text(label, Rect::new(x, y, tw + 1.0, h), SMALL, c, Align::Start);
        if let Some(gl) = trailing {
            self.icon(gl, Rect::new(x + tw + 2.0, y, 14.0, h), 10.0, c);
        }
        w
    }

    /// Windows 11 style switch, 40×20, at (x, y).
    pub fn toggle(&mut self, x: f32, y: f32, on: bool, h: H) {
        let r = Rect::new(x, y, 40.0, 20.0);
        self.zone(r.inset(-4.0, -6.0), h);
        let p = self.p;
        let hover = self.is_hover(h);
        if on {
            let bg = if hover { p.accent.mix(Color::hex(0xFFFFFF), 0.15) } else { p.accent };
            self.round(r, 10.0, bg);
            self.circle(r.r() - 10.0, r.cy(), if hover { 7.0 } else { 6.0 }, p.on_accent);
        } else {
            if hover {
                self.round(r, 10.0, p.hover);
            }
            self.stroke(r, 10.0, p.text2, 1.0);
            self.circle(r.x + 10.0, r.cy(), if hover { 6.0 } else { 5.0 }, p.text2);
        }
    }

    pub fn chip(&mut self, r: Rect, label: &str, selected: bool, h: H) {
        self.zone(r, h);
        let p = self.p;
        if selected {
            self.round(r, 6.0, p.accent);
            self.text(label, r, BODY.semibold(), p.on_accent, Align::Center);
        } else {
            let bg = if self.is_hover(h) { p.card2.mix(p.text, 0.08) } else { p.card2 };
            self.round(r, 6.0, bg);
            self.stroke(r, 6.0, p.stroke, 1.0);
            self.text(label, r, BODY, p.text, Align::Center);
        }
    }

    /// Segmented control; `hit(i)` builds the zone id for item `i`.
    pub fn segmented(&mut self, r: Rect, items: &[&str], selected: usize, enabled: bool, hit: impl Fn(usize) -> H) {
        let p = self.p;
        self.round(r, 6.0, p.card2);
        self.stroke(r, 6.0, p.stroke, 1.0);
        let w = r.w / items.len() as f32;
        for (i, label) in items.iter().enumerate() {
            let cell = Rect::new(r.x + w * i as f32, r.y, w, r.h).inset(2.0, 2.0);
            let h = hit(i);
            if enabled {
                self.zone(cell, h);
            }
            if i == selected {
                self.round(cell, 4.0, if enabled { p.accent } else { p.text3.alpha(0.3) });
                self.text(label, cell, SMALL.semibold(), if enabled { p.on_accent } else { p.text2 }, Align::Center);
            } else {
                if enabled {
                    self.hover_fill(cell, 4.0, h);
                }
                self.text(label, cell, SMALL, if enabled { p.text } else { p.text3 }, Align::Center);
            }
        }
    }

    /// A combo-box look-alike that opens a menu.
    pub fn dropdown(&mut self, r: Rect, label: &str, h: H) {
        self.zone(r, h);
        let p = self.p;
        let bg = if self.is_hover(h) { p.card2.mix(p.text, 0.06) } else { p.card2 };
        self.round(r, 6.0, bg);
        self.stroke(r, 6.0, p.stroke, 1.0);
        self.text(label, Rect::new(r.x + 12.0, r.y, r.w - 40.0, r.h), BODY, p.text, Align::Start);
        self.icon(glyph::CHEVRON_DOWN, Rect::new(r.r() - 32.0, r.y, 24.0, r.h), 10.0, p.text2);
    }

    /// Small rotating arc used while something loads.
    pub fn spinner(&self, cx: f32, cy: f32, radius: f32, t: f32, c: Color) {
        if self.c.is_none() {
            return;
        }
        // Eight dots with fading opacity: cheap and crisp at any DPI.
        for i in 0..8 {
            let a = (i as f32 / 8.0) * std::f32::consts::TAU + t * 6.0;
            let alpha = 0.2 + 0.8 * (i as f32 / 7.0);
            self.circle(cx + radius * a.cos(), cy + radius * a.sin(), radius * 0.22, c.alpha(alpha));
        }
    }
}
