use std::cell::RefCell;

use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HDC, SetDIBitsToDevice};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::{BOOL, HSTRING, Interface, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

use crate::theme::Color;

pub fn unpremultiply(c: u8, a: u8) -> u8 {
    (c as u32 * 255 + a as u32 / 2).checked_div(a as u32).map_or(0, |v| v.min(255) as u8)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn r(&self) -> f32 {
        self.x + self.w
    }
    pub fn b(&self) -> f32 {
        self.y + self.h
    }
    pub fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }
    pub fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.r() && y >= self.y && y < self.b()
    }
    pub fn inset(&self, dx: f32, dy: f32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, (self.w - 2.0 * dx).max(0.0), (self.h - 2.0 * dy).max(0.0))
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.r(), bottom: self.b() }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Text,
    Display,
    Icon,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Font {
    pub size: f32,
    pub weight: i32,
    pub kind: Kind,
}

impl Font {
    pub const fn text(size: f32) -> Font {
        Font { size, weight: 400, kind: Kind::Text }
    }
    pub const fn display(size: f32, weight: i32) -> Font {
        Font { size, weight, kind: Kind::Display }
    }
    pub const fn icon(size: f32) -> Font {
        Font { size, weight: 400, kind: Kind::Icon }
    }
    pub const fn semibold(self) -> Font {
        Font { weight: 600, ..self }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    End,
}

pub mod glyph {
    pub const REFRESH: char = '\u{E72C}';
    pub const SETTINGS: char = '\u{E713}';
    pub const CHEVRON_DOWN: char = '\u{E70D}';
    pub const CHEVRON_RIGHT: char = '\u{E76C}';
    pub const CHECK: char = '\u{E73E}';
    pub const WARNING: char = '\u{E7BA}';
    pub const INFO: char = '\u{E946}';
    pub const OPEN: char = '\u{E8A7}';
    pub const MONITOR: char = '\u{E7F4}';
    pub const CALENDAR: char = '\u{E787}';
    pub const CLOCK: char = '\u{E823}';
}

pub struct Gfx {
    pub d2d: ID2D1Factory,
    pub dw: IDWriteFactory,
    wic: RefCell<Option<IWICImagingFactory>>,
    formats: RefCell<Vec<(Font, IDWriteTextFormat)>>,
    fam_text: HSTRING,
    fam_display: HSTRING,
    fam_icon: HSTRING,
}

fn pick_family(coll: &IDWriteFontCollection, names: &[&str]) -> HSTRING {
    for n in names {
        let (mut index, mut exists) = (0u32, BOOL(0));
        let name = HSTRING::from(*n);
        if unsafe { coll.FindFamilyName(&name, &mut index, &mut exists) }.is_ok() && exists.as_bool() {
            return name;
        }
    }
    HSTRING::from(*names.last().unwrap())
}

impl Gfx {
    pub fn new() -> Result<Gfx> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut coll = None;
            dw.GetSystemFontCollection(&mut coll, false)?;
            let coll = coll.ok_or_else(windows::core::Error::empty)?;
            Ok(Gfx {
                fam_text: pick_family(&coll, &["Segoe UI Variable Text", "Segoe UI"]),
                fam_display: pick_family(&coll, &["Segoe UI Variable Display", "Segoe UI"]),
                fam_icon: pick_family(&coll, &["Segoe Fluent Icons", "Segoe MDL2 Assets"]),
                d2d,
                dw,
                wic: RefCell::new(None),
                formats: RefCell::new(Vec::new()),
            })
        }
    }

    fn format(&self, f: Font) -> Result<IDWriteTextFormat> {
        if let Some((_, fmt)) = self.formats.borrow().iter().find(|(k, _)| *k == f) {
            return Ok(fmt.clone());
        }
        let family = match f.kind {
            Kind::Text => &self.fam_text,
            Kind::Display => &self.fam_display,
            Kind::Icon => &self.fam_icon,
        };
        let fmt = unsafe {
            let fmt = self.dw.CreateTextFormat(
                family,
                None,
                DWRITE_FONT_WEIGHT(f.weight),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                f.size,
                w!("uk-UA"),
            )?;
            let sign = self.dw.CreateEllipsisTrimmingSign(&fmt)?;
            let trimming =
                DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
            fmt.SetTrimming(&trimming, &sign)?;
            fmt
        };
        self.formats.borrow_mut().push((f, fmt.clone()));
        Ok(fmt)
    }

    fn layout(&self, s: &str, f: Font, w: f32, h: f32, wrap: bool) -> Result<IDWriteTextLayout> {
        let text: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            let l = self.dw.CreateTextLayout(&text, &self.format(f)?, w.max(0.0), h.max(0.0))?;
            l.SetWordWrapping(if wrap { DWRITE_WORD_WRAPPING_WRAP } else { DWRITE_WORD_WRAPPING_NO_WRAP })?;
            Ok(l)
        }
    }

    pub fn measure(&self, s: &str, f: Font) -> (f32, f32) {
        self.layout(s, f, 10_000.0, 1000.0, false)
            .and_then(|l| unsafe {
                let mut m = DWRITE_TEXT_METRICS::default();
                l.GetMetrics(&mut m)?;
                Ok((m.widthIncludingTrailingWhitespace, m.height))
            })
            .unwrap_or((0.0, 0.0))
    }

    pub fn measure_wrapped(&self, s: &str, f: Font, width: f32) -> f32 {
        self.layout(s, f, width, 10_000.0, true)
            .and_then(|l| unsafe {
                let mut m = DWRITE_TEXT_METRICS::default();
                l.GetMetrics(&mut m)?;
                Ok(m.height)
            })
            .unwrap_or(0.0)
    }

    fn wic(&self) -> Result<IWICImagingFactory> {
        if let Some(f) = self.wic.borrow().as_ref() {
            return Ok(f.clone());
        }
        let f: IWICImagingFactory = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? };
        *self.wic.borrow_mut() = Some(f.clone());
        Ok(f)
    }

    pub fn offscreen(&self, w: u32, h: u32, dpi: f32) -> Result<Offscreen> {
        unsafe {
            let bmp = self.wic()?.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let rt = self.d2d.CreateWicBitmapRenderTarget(&bmp, &props)?;
            Ok(Offscreen { bmp, rt, w, h })
        }
    }

    pub fn bolt(&self, x: f32, y: f32, s: f32) -> Result<ID2D1PathGeometry> {
        const PTS: [(f32, f32); 7] =
            [(9.5, 2.0), (16.5, 2.0), (13.0, 9.5), (18.0, 9.5), (8.5, 22.0), (11.0, 13.0), (6.0, 13.0)];
        let k = s / 24.0;
        let p = |i: usize| Vector2 { x: x + PTS[i].0 * k, y: y + PTS[i].1 * k };
        unsafe {
            let geo = self.d2d.CreatePathGeometry()?;
            let sink = geo.Open()?;
            sink.BeginFigure(p(0), D2D1_FIGURE_BEGIN_FILLED);
            let rest: Vec<Vector2> = (1..PTS.len()).map(p).collect();
            sink.AddLines(&rest);
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close()?;
            Ok(geo)
        }
    }

    pub fn house(&self, x: f32, y: f32, s: f32) -> Result<(ID2D1PathGeometry, Rect)> {
        const BODY: [(f32, f32); 11] = [
            (12.0, 2.5),
            (15.5, 5.6),
            (15.5, 3.6),
            (18.5, 3.6),
            (18.5, 8.3),
            (22.0, 11.4),
            (19.5, 11.4),
            (19.5, 21.5),
            (4.5, 21.5),
            (4.5, 11.4),
            (2.0, 11.4),
        ];
        const WINDOW: (f32, f32, f32, f32) = (8.0, 12.2, 16.0, 19.0);
        let k = s / 24.0;
        let p = |(px, py): (f32, f32)| Vector2 { x: x + px * k, y: y + py * k };
        unsafe {
            let geo = self.d2d.CreatePathGeometry()?;
            let sink = geo.Open()?;
            sink.SetFillMode(D2D1_FILL_MODE_ALTERNATE);
            sink.BeginFigure(p(BODY[0]), D2D1_FIGURE_BEGIN_FILLED);
            let rest: Vec<Vector2> = BODY[1..].iter().map(|&q| p(q)).collect();
            sink.AddLines(&rest);
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let (l, t, r, b) = WINDOW;
            sink.BeginFigure(p((l, t)), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLines(&[p((r, t)), p((r, b)), p((l, b))]);
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close()?;
            Ok((geo, Rect::new(x + l * k, y + t * k, (r - l) * k, (b - t) * k)))
        }
    }
}

pub struct Offscreen {
    bmp: IWICBitmap,
    pub rt: ID2D1RenderTarget,
    pub w: u32,
    pub h: u32,
}

impl Offscreen {
    pub fn pixels(&self) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; (self.w * self.h * 4) as usize];
        let rect = WICRect { X: 0, Y: 0, Width: self.w as i32, Height: self.h as i32 };
        unsafe { self.bmp.CopyPixels(&rect, self.w * 4, &mut buf)? };
        Ok(buf)
    }

    pub fn show(&self, dc: HDC) -> Result<()> {
        let (w, h) = (self.w as i32, self.h as i32);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let lock = self.bmp.Lock(&WICRect { X: 0, Y: 0, Width: w, Height: h }, WICBitmapLockRead.0 as u32)?;
            let (mut size, mut data) = (0u32, std::ptr::null_mut());
            lock.GetDataPointer(&mut size, &mut data)?;
            if size >= self.w * self.h * 4 {
                SetDIBitsToDevice(dc, 0, 0, self.w, self.h, 0, 0, 0, self.h, data as *const _, &info, DIB_RGB_COLORS);
            }
        }
        Ok(())
    }
}

fn d2c(c: Color) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: c.r, g: c.g, b: c.b, a: c.a }
}

pub struct Canvas<'a> {
    pub rt: &'a ID2D1RenderTarget,
    pub g: &'a Gfx,
    brush: ID2D1SolidColorBrush,
}

impl<'a> Canvas<'a> {
    pub fn new(rt: &'a ID2D1RenderTarget, g: &'a Gfx) -> Result<Canvas<'a>> {
        unsafe {
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            let brush = rt.CreateSolidColorBrush(&d2c(Color::hex(0)), None)?;
            Ok(Canvas { rt, g, brush })
        }
    }

    fn b(&self, c: Color) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&d2c(c)) };
        &self.brush
    }

    pub fn clear(&self, c: Color) {
        unsafe { self.rt.Clear(Some(&d2c(c))) }
    }

    pub fn fill(&self, r: Rect, c: Color) {
        unsafe { self.rt.FillRectangle(&r.d2d(), self.b(c)) }
    }

    pub fn round(&self, r: Rect, radius: f32, c: Color) {
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.rt.FillRoundedRectangle(&rr, self.b(c)) }
    }

    pub fn round_stroke(&self, r: Rect, radius: f32, c: Color, width: f32) {
        let r = r.inset(width / 2.0, width / 2.0);
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.rt.DrawRoundedRectangle(&rr, self.b(c), width, None) }
    }

    pub fn circle(&self, cx: f32, cy: f32, radius: f32, c: Color) {
        let e = D2D1_ELLIPSE { point: Vector2 { x: cx, y: cy }, radiusX: radius, radiusY: radius };
        unsafe { self.rt.FillEllipse(&e, self.b(c)) }
    }

    pub fn line(&self, x0: f32, y0: f32, x1: f32, y1: f32, c: Color, width: f32) {
        unsafe { self.rt.DrawLine(Vector2 { x: x0, y: y0 }, Vector2 { x: x1, y: y1 }, self.b(c), width, None) }
    }

    pub fn geometry(&self, g: &ID2D1Geometry, c: Color) {
        unsafe { self.rt.FillGeometry(g, self.b(c), None) }
    }

    pub fn text(&self, s: &str, r: Rect, f: Font, c: Color, h: Align, v: Align) {
        let Ok(l) = self.g.layout(s, f, r.w, r.h, false) else { return };
        self.draw_layout(&l, r, c, h, v);
    }

    pub fn text_wrapped(&self, s: &str, r: Rect, f: Font, c: Color, h: Align) {
        let Ok(l) = self.g.layout(s, f, r.w, r.h, true) else { return };
        self.draw_layout(&l, r, c, h, Align::Start);
    }

    fn draw_layout(&self, l: &IDWriteTextLayout, r: Rect, c: Color, h: Align, v: Align) {
        unsafe {
            let _ = l.SetTextAlignment(match h {
                Align::Start => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::End => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = l.SetParagraphAlignment(match v {
                Align::Start => DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
                Align::Center => DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                Align::End => DWRITE_PARAGRAPH_ALIGNMENT_FAR,
            });
            self.rt.DrawTextLayout(Vector2 { x: r.x, y: r.y }, l, self.b(c), D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
    }

    pub fn icon(&self, g: char, r: Rect, size: f32, c: Color) {
        let mut buf = [0u8; 4];
        self.text(g.encode_utf8(&mut buf), r, Font::icon(size), c, Align::Center, Align::Center);
    }

    pub fn rotate(&self, degrees: f32, cx: f32, cy: f32) {
        let m = Matrix3x2::rotation_around(degrees, Vector2 { x: cx, y: cy });
        unsafe { self.rt.SetTransform(&m) }
    }

    pub fn reset_transform(&self) {
        unsafe { self.rt.SetTransform(&Matrix3x2::identity()) }
    }

    pub fn round_gradient(&self, r: Rect, radius: f32, top: Color, bottom: Color) {
        unsafe {
            let stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: d2c(top) },
                D2D1_GRADIENT_STOP { position: 1.0, color: d2c(bottom) },
            ];
            let Ok(coll) = self.rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else {
                return self.round(r, radius, top);
            };
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 { x: r.x, y: r.y },
                endPoint: Vector2 { x: r.x, y: r.b() },
            };
            let Ok(brush) = self.rt.CreateLinearGradientBrush(&props, None, &coll) else {
                return self.round(r, radius, top);
            };
            let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
            self.rt.FillRoundedRectangle(&rr, &brush);
        }
    }

    pub fn round_glow(&self, r: Rect, radius: f32, cx: f32, cy: f32, reach: f32, c: Color) {
        unsafe {
            let stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: d2c(c) },
                D2D1_GRADIENT_STOP { position: 0.45, color: d2c(c.alpha(0.45)) },
                D2D1_GRADIENT_STOP { position: 1.0, color: d2c(c.alpha(0.0)) },
            ];
            let Ok(coll) = self.rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else {
                return;
            };
            let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                center: Vector2 { x: cx, y: cy },
                gradientOriginOffset: Vector2 { x: 0.0, y: 0.0 },
                radiusX: reach,
                radiusY: reach,
            };
            if let Ok(brush) = self.rt.CreateRadialGradientBrush(&props, None, &coll) {
                let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
                self.rt.FillRoundedRectangle(&rr, &brush);
            }
        }
    }

    pub fn geometry_gradient(&self, g: &ID2D1Geometry, r: Rect, top: Color, bottom: Color) {
        unsafe {
            let stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: d2c(top) },
                D2D1_GRADIENT_STOP { position: 1.0, color: d2c(bottom) },
            ];
            let Ok(coll) = self.rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else {
                return self.geometry(g, top);
            };
            let props = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 { x: r.x, y: r.y },
                endPoint: Vector2 { x: r.x, y: r.b() },
            };
            match self.rt.CreateLinearGradientBrush(&props, None, &coll) {
                Ok(brush) => self.rt.FillGeometry(g, &brush, None),
                Err(_) => self.geometry(g, top),
            }
        }
    }

    pub fn logo(&self, x: f32, y: f32, s: f32) {
        let r = Rect::new(x, y, s, s);
        self.round_gradient(r, s * 0.26, Color::hex(0x2C3344), Color::hex(0x10131C));
        let bs = s * 0.74;
        if let Ok(g) = self.g.bolt(x + (s - bs) / 2.0, y + (s - bs) / 2.0, bs) {
            let g: ID2D1Geometry = g.cast().unwrap();
            self.geometry_gradient(&g, r, Color::hex(0xFFE866), Color::hex(0xFFB000));
        }
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetPixel, HGDIOBJ, SelectObject,
    };
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};

    use super::*;

    #[test]
    fn a_frame_reaches_the_window_upright() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let g = Gfx::new().unwrap();
            let off = g.offscreen(40, 20, 192.0).unwrap();
            let c = Canvas::new(&off.rt, &g).unwrap();
            off.rt.BeginDraw();
            c.fill(Rect::new(0.0, 0.0, 20.0, 5.0), Color::hex(0xFF8000));
            c.fill(Rect::new(0.0, 5.0, 20.0, 5.0), Color::hex(0x0040FF));
            off.rt.EndDraw(None, None).unwrap();

            let dc = CreateCompatibleDC(None);
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: 40,
                    biHeight: 20,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let old = SelectObject(dc, HGDIOBJ(bmp.0));
            off.show(dc).unwrap();
            assert_eq!([GetPixel(dc, 2, 2).0, GetPixel(dc, 37, 17).0], [0x0080FF, 0xFF4000]);
            SelectObject(dc, old);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(dc);
        }
    }
}
