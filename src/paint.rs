//! Drawing with GDI+: it needs no graphics card, and so a few megabytes instead of a few dozen.
use crate::reg::wide;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::GdiPlus::*;
use windows_sys::Win32::UI::WindowsAndMessaging::HICON;

const PARGB: i32 = 0xE200B;
const PIXEL: Unit = 2;

#[derive(Clone, Copy, PartialEq)]
pub enum Font {
    Text,
    Small,
    Bold,
    Icon,
}
#[derive(Clone, Copy, PartialEq)]
pub enum Align {
    Left = 0,
    Center = 1,
    Right = 2,
}

struct Plus(usize);
impl Plus {
    fn new() -> Self {
        let mut t = 0;
        let i = GdiplusStartupInput { GdiplusVersion: 1, DebugEventCallback: 0, SuppressBackgroundThread: 0, SuppressExternalCodecs: 0 };
        unsafe { GdiplusStartup(&mut t, &i, null_mut()) };
        Self(t)
    }
}
impl Drop for Plus {
    fn drop(&mut self) {
        unsafe { GdiplusShutdown(self.0) };
    }
}

/// A picture with transparency. Everything is given in units of 1/96 inch.
pub struct Canvas {
    pub w: i32,
    pub h: i32,
    scale: f32,
    dc: HDC,
    dib: HBITMAP,
    bits: *mut u32,
    old: HGDIOBJ,
    image: *mut GpBitmap,
    g: *mut GpGraphics,
    fonts: [*mut GpFont; 4],
    _plus: Plus,
}
impl Canvas {
    pub fn new(w: i32, h: i32, scale: f32) -> Self {
        unsafe {
            let plus = Plus::new();
            let dc = CreateCompatibleDC(null_mut());
            let mut i: BITMAPINFO = std::mem::zeroed();
            i.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..std::mem::zeroed() };
            let mut bits = null_mut();
            let dib = CreateDIBSection(dc, &i, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            let old = SelectObject(dc, dib);
            let (mut image, mut g) = (null_mut(), null_mut());
            GdipCreateBitmapFromScan0(w, h, w * 4, PARGB, bits as _, &mut image);
            GdipGetImageGraphicsContext(image as _, &mut g);
            GdipSetSmoothingMode(g, 4);
            GdipSetPixelOffsetMode(g, 4);
            GdipSetTextRenderingHint(g, 3);
            let font = |names: [&str; 2], size: f32| {
                let mut out = null_mut();
                for n in names {
                    let mut f = null_mut();
                    if GdipCreateFontFamilyFromName(wide(n).as_ptr(), null_mut(), &mut f) == 0 {
                        GdipCreateFont(f, size * scale, 0, PIXEL, &mut out);
                        GdipDeleteFontFamily(f);
                    }
                    if !out.is_null() {
                        break;
                    }
                }
                out
            };
            let fonts = [
                font(["Segoe UI Variable Text", "Segoe UI"], 14.0),
                font(["Segoe UI Variable Small", "Segoe UI"], 12.0),
                font(["Segoe UI Variable Text Semibold", "Segoe UI Semibold"], 14.0),
                font(["Segoe Fluent Icons", "Segoe MDL2 Assets"], 16.0),
            ];
            Self { w, h, scale, dc, dib, bits: bits as _, old, image, g, fonts, _plus: plus }
        }
    }
    pub fn clear(&self) {
        unsafe { GdipGraphicsClear(self.g, 0) };
    }
    /// Fills everything with a grey that lets some of `behind` through.
    pub fn back(&self, behind: Option<&Blur>, grey: u8) {
        const THROUGH: f32 = 0.38;
        let (w, h) = (self.w as usize, self.h as usize);
        let out = unsafe { std::slice::from_raw_parts_mut(self.bits, w * h) };
        let g = grey as f32;
        let Some(b) = behind else { return out.fill(0xFF00_0000 | grey as u32 * 0x1_0101) };
        let mut noise = 1u32;
        for y in 0..h {
            for x in 0..w {
                // A little grain, so that soft colours have no steps.
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let grain = (noise >> 24) as f32 / 256.0 * 2.0 - 0.5;
                let c = b.at((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32);
                let [r, gr, bl] = c.map(|c| (c * THROUGH + g * (1.0 - THROUGH) + grain).clamp(0.0, 255.0) as u32);
                out[y * w + x] = 0xFF00_0000 | r << 16 | gr << 8 | bl;
            }
        }
    }
    fn brush(&self, color: u32, f: impl FnOnce(*mut GpBrush)) {
        unsafe {
            let mut b = null_mut();
            if GdipCreateSolidFill(color, &mut b) == 0 {
                f(b as _);
                GdipDeleteBrush(b as _);
            }
        }
    }
    fn path(&self, r: [f32; 4], radius: f32, f: impl FnOnce(*mut GpPath)) {
        let [x, y, w, h] = r;
        let d = (radius * self.scale * 2.0).min(w).min(h);
        unsafe {
            let mut p = null_mut();
            GdipCreatePath(0, &mut p);
            GdipAddPathArc(p, x, y, d, d, 180.0, 90.0);
            GdipAddPathArc(p, x + w - d, y, d, d, 270.0, 90.0);
            GdipAddPathArc(p, x + w - d, y + h - d, d, d, 0.0, 90.0);
            GdipAddPathArc(p, x, y + h - d, d, d, 90.0, 90.0);
            GdipClosePathFigure(p);
            f(p);
            GdipDeletePath(p);
        }
    }
    pub fn fill(&self, r: [f32; 4], radius: f32, color: u32) {
        let r = r.map(|v| v * self.scale);
        if radius == 0.0 {
            return self.brush(color, |b| unsafe { _ = GdipFillRectangle(self.g, b, r[0], r[1], r[2], r[3]) });
        }
        self.brush(color, |b| self.path(r, radius, |p| unsafe { _ = GdipFillPath(self.g, b, p) }));
    }
    /// A line of `width` real pixels just inside the edge.
    pub fn frame(&self, r: [f32; 4], radius: f32, width: f32, color: u32) {
        let [x, y, w, h] = r.map(|v| (v * self.scale).round());
        let k = width / 2.0;
        self.path([x + k, y + k, w - width, h - width], radius, |p| unsafe {
            let mut pen = null_mut();
            if GdipCreatePen1(color, width, PIXEL, &mut pen) == 0 {
                GdipDrawPath(self.g, pen, p);
                GdipDeletePen(pen);
            }
        });
    }
    pub fn disc(&self, x: f32, y: f32, radius: f32, color: u32) {
        let [x, y, r] = [x, y, radius].map(|v| v * self.scale);
        self.brush(color, |b| unsafe { _ = GdipFillEllipse(self.g, b, x - r, y - r, r * 2.0, r * 2.0) });
    }
    pub fn text(&self, s: &str, r: [f32; 4], font: Font, align: Align, color: u32) {
        let [x, y, w, h] = r.map(|v| v * self.scale);
        let r = RectF { X: x, Y: y, Width: w, Height: h };
        let s: Vec<u16> = s.encode_utf16().collect();
        self.brush(color, |b| unsafe {
            let mut f = null_mut();
            GdipCreateStringFormat(0x1000, 0, &mut f);
            GdipSetStringFormatAlign(f, align as i32);
            GdipSetStringFormatLineAlign(f, 1);
            GdipSetStringFormatTrimming(f, 3);
            GdipDrawString(self.g, s.as_ptr(), s.len() as i32, self.fonts[font as usize], &r, f, b);
            GdipDeleteStringFormat(f);
        });
    }
    /// One of the icons of Windows, over the whole canvas. As a shape and not as text, because text puts its thin lines
    /// between two pixels at this size.
    pub fn sign(&self, c: char, color: u32) {
        unsafe {
            let mut family = null_mut();
            for n in ["Segoe Fluent Icons", "Segoe MDL2 Assets"] {
                if GdipCreateFontFamilyFromName(wide(n).as_ptr(), null_mut(), &mut family) == 0 {
                    break;
                }
            }
            if family.is_null() {
                return;
            }
            let (mut p, mut r) = (null_mut(), RectF { X: 0.0, Y: 0.0, Width: 0.0, Height: 0.0 });
            GdipCreatePath(0, &mut p);
            let s = wide(&c.to_string());
            GdipAddPathString(p, s.as_ptr(), s.len() as i32 - 1, family, 0, self.w as f32, &r, null());
            GdipGetPathWorldBounds(p, &mut r, null(), null());
            let middle = |all: i32, size: f32, at: f32| ((all as f32 - size) / 2.0).round() - at;
            GdipTranslateWorldTransform(self.g, middle(self.w, r.Width, r.X), middle(self.h, r.Height, r.Y), 0);
            self.brush(color, |b| _ = GdipFillPath(self.g, b, p));
            GdipResetWorldTransform(self.g);
            GdipDeletePath(p);
            GdipDeleteFontFamily(family);
        }
    }
    pub fn show(&self, to: HDC) {
        unsafe { BitBlt(to, 0, 0, self.w, self.h, self.dc, 0, 0, SRCCOPY) };
    }
    #[cfg(test)]
    pub fn save(&self, path: &str) {
        let px = unsafe { std::slice::from_raw_parts(self.bits as *const u8, (self.w * self.h * 4) as usize) };
        let mut f = b"BM".to_vec();
        for v in [54 + px.len() as i32, 0, 54, 40, self.w, -self.h, 1 | 32 << 16, 0, px.len() as i32, 0, 0, 0, 0] {
            f.extend(v.to_le_bytes());
        }
        f.extend(px);
        std::fs::write(path, f).unwrap();
    }
    /// How opaque each pixel is.
    #[cfg(test)]
    pub fn opaque(&self) -> Vec<u8> {
        unsafe { std::slice::from_raw_parts(self.bits, (self.w * self.h) as usize) }.iter().map(|p| (p >> 24) as u8).collect()
    }
    pub fn icon(&self) -> HICON {
        let mut i = null_mut();
        unsafe { GdipCreateHICONFromBitmap(self.image, &mut i) };
        i
    }
}
impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            for f in self.fonts {
                GdipDeleteFont(f);
            }
            GdipDeleteGraphics(self.g);
            GdipDisposeImage(self.image as _);
            SelectObject(self.dc, self.old);
            DeleteObject(self.dib);
            DeleteDC(self.dc);
        }
    }
}

/// A small and soft picture of a part of the screen. Windows can blur what is behind a window by itself, but on some
/// computers it only gives a plain colour.
pub struct Blur {
    w: usize,
    h: usize,
    px: Vec<[f32; 3]>,
}
impl Blur {
    const SMALLER: i32 = 10;
    const RADIUS: usize = 3;
    pub fn of_screen(x: i32, y: i32, w: i32, h: i32) -> Self {
        let (sw, sh) = ((w / Self::SMALLER).max(1), (h / Self::SMALLER).max(1));
        let mut raw = vec![0u32; (sw * sh) as usize];
        unsafe {
            let screen = GetDC(null_mut());
            let dc = CreateCompatibleDC(screen);
            let mut i: BITMAPINFO = std::mem::zeroed();
            i.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: sw, biHeight: -sh, biPlanes: 1, biBitCount: 32, ..std::mem::zeroed() };
            let mut bits = null_mut();
            let dib = CreateDIBSection(dc, &i, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if !dib.is_null() {
                let old = SelectObject(dc, dib);
                // Takes the mean of the pixels that become one.
                SetStretchBltMode(dc, HALFTONE);
                StretchBlt(dc, 0, 0, sw, sh, screen, x, y, w, h, SRCCOPY);
                GdiFlush();
                raw = std::slice::from_raw_parts(bits as *const u32, (sw * sh) as usize).to_vec();
                SelectObject(dc, old);
                DeleteObject(dib);
            }
            DeleteDC(dc);
            ReleaseDC(null_mut(), screen);
        }
        let px = raw.iter().map(|c| [c >> 16 & 255, c >> 8 & 255, c & 255].map(|v| v as f32)).collect();
        let mut b = Self { w: sw as usize, h: sh as usize, px };
        for _ in 0..3 {
            b.soften(1, b.w, b.w, b.h);
            b.soften(b.w, b.h, 1, b.w);
        }
        b
    }
    /// The mean of the neighbours along each of `lines` lines of `n` pixels.
    fn soften(&mut self, step: usize, n: usize, next: usize, lines: usize) {
        let r = Self::RADIUS as isize;
        for l in 0..lines {
            let line: Vec<_> = (0..n).map(|i| self.px[l * next + i * step]).collect();
            for i in 0..n {
                let mut sum = [0.0; 3];
                for d in -r..=r {
                    let c = line[(i as isize + d).clamp(0, n as isize - 1) as usize];
                    (0..3).for_each(|k| sum[k] += c[k]);
                }
                self.px[l * next + i * step] = sum.map(|v| v / (2 * r + 1) as f32);
            }
        }
    }
    /// The colour at a place from 0 to 1.
    fn at(&self, x: f32, y: f32) -> [f32; 3] {
        let split = |v: f32, n: usize| {
            let v = (v * n as f32 - 0.5).clamp(0.0, (n - 1) as f32);
            (v as usize, (v as usize + 1).min(n - 1), v.fract())
        };
        let ((x0, x1, fx), (y0, y1, fy)) = (split(x, self.w), split(y, self.h));
        let p = |x: usize, y: usize| self.px[y * self.w + x];
        let (a, b, c, d) = (p(x0, y0), p(x1, y0), p(x0, y1), p(x1, y1));
        std::array::from_fn(|k| (a[k] * (1.0 - fx) + b[k] * fx) * (1.0 - fy) + (c[k] * (1.0 - fx) + d[k] * fx) * fy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blur_keeps_a_plain_colour_and_spreads_a_point() {
        let mut b = Blur { w: 9, h: 5, px: vec![[10.0, 20.0, 30.0]; 45] };
        b.soften(1, 9, 9, 5);
        b.soften(9, 5, 1, 9);
        let c = b.at(0.99, 0.01);
        assert!((c[0] - 10.0).abs() < 0.01 && (c[2] - 30.0).abs() < 0.01);
        b.px[2 * 9 + 4] = [90.0; 3];
        b.soften(1, 9, 9, 5);
        assert!(b.px[2 * 9 + 2][0] > 10.5 && b.px[0][0] < 10.1);
    }
}
