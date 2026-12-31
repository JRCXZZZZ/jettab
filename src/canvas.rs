//! An in-memory image to draw on with GDI+ (smooth edges and transparency).

use crate::zones::Rect;
use std::ffi::c_void;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, POINT, SIZE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::GdiPlus::*;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

/// 32 bits per pixel with premultiplied alpha: what layered windows ask for.
const PIXEL_FORMAT: i32 = 0x000E_200B;

pub fn start_gdiplus() -> bool {
    let input = GdiplusStartupInput {
        GdiplusVersion: 1,
        ..Default::default()
    };
    let mut token = 0usize;
    unsafe { GdiplusStartup(&mut token, &input, std::ptr::null_mut()) == Ok }
}

/// Small image with transparency, ready to draw at any size.
pub struct Icon {
    width: i32,
    height: i32,
    pixels: Vec<u32>,
}

impl Icon {
    /// Reads a PNG image kept inside the program.
    pub fn from_png(png: &[u8]) -> Option<Self> {
        unsafe {
            let stream = SHCreateMemStream(Some(png))?;
            let mut image: *mut GpBitmap = std::ptr::null_mut();
            if GdipCreateBitmapFromStream(&stream, &mut image) != Ok {
                return None;
            }
            let (mut w, mut h) = (0u32, 0u32);
            GdipGetImageWidth(image.cast(), &mut w);
            GdipGetImageHeight(image.cast(), &mut h);
            let (width, height) = (w as i32, h as i32);
            let l = Canvas::new(width, height);
            let icon = l.map(|mut l| {
                l.clear(0);
                GdipDrawImageRectRectI(
                    l.g,
                    image.cast(),
                    0,
                    0,
                    width,
                    height,
                    0,
                    0,
                    width,
                    height,
                    UnitPixel,
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                );
                let pixels = l.pixels().to_vec();
                Self {
                    width,
                    height,
                    pixels,
                }
            });
            GdipDisposeImage(image.cast());
            icon
        }
    }

    pub fn from_bitmap(b: HBITMAP) -> Option<Self> {
        let mut m = BITMAP::default();
        let size = std::mem::size_of::<BITMAP>() as i32;
        unsafe {
            if GetObjectW(b, size, Some(&mut m as *mut _ as *mut c_void)) == 0 {
                return None;
            }
            let (width, height) = (m.bmWidth, m.bmHeight.abs());
            if !(1..=1024).contains(&width) || !(1..=1024).contains(&height) {
                return None;
            }
            let mut info = header(width, height);
            let mut pixels = vec![0u32; (width * height) as usize];
            let dc = CreateCompatibleDC(HDC::default());
            let target = Some(pixels.as_mut_ptr().cast());
            let n = GetDIBits(dc, b, 0, height as u32, target, &mut info, DIB_RGB_COLORS);
            let _ = DeleteDC(dc);
            if n == 0 {
                return None;
            }
            // Very old icons have no transparency: treat them as opaque.
            if pixels.iter().all(|p| p >> 24 == 0) {
                pixels.iter_mut().for_each(|p| *p |= 0xFF00_0000);
            }
            Some(Self {
                width,
                height,
                pixels,
            })
        }
    }
}

/// The color multiplied by its opacity, as the images keep it.
fn premultiplied(argb: u32) -> u32 {
    faded(argb | 0xFF00_0000, (argb >> 24) as u8)
}

/// A premultiplied color at a fraction of its opacity, from 0 to 255.
pub fn faded(color: u32, opacity: u8) -> u32 {
    let part = |v: u8| ((u32::from(v) * u32::from(opacity) + 127) / 255) as u8;
    u32::from_le_bytes(color.to_le_bytes().map(part))
}

/// Describes a 32-bit image. The negative height puts the first row at the top.
fn header(width: i32, height: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Weight {
    Normal,
    Strong,
    Bold,
}

pub struct Canvas {
    pub width: i32,
    pub height: i32,
    pub hdc: HDC,
    hbmp: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u32,
    image: *mut GpBitmap,
    g: *mut GpGraphics,
}

impl Canvas {
    pub fn new(width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        unsafe {
            let hdc = CreateCompatibleDC(HDC::default());
            let info = header(width, height);
            let mut bits: *mut c_void = std::ptr::null_mut();
            let hbmp =
                CreateDIBSection(hdc, &info, DIB_RGB_COLORS, &mut bits, HANDLE::default(), 0);
            let hbmp = match hbmp {
                Result::Ok(b) if !bits.is_null() => b,
                _ => {
                    let _ = DeleteDC(hdc);
                    return None;
                }
            };
            let previous = SelectObject(hdc, hbmp);
            let mut image = std::ptr::null_mut();
            let mut g = std::ptr::null_mut();
            GdipCreateBitmapFromScan0(
                width,
                height,
                width * 4,
                PIXEL_FORMAT,
                Some(bits.cast()),
                &mut image,
            );
            GdipGetImageGraphicsContext(image.cast(), &mut g);
            GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
            GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
            GdipSetTextRenderingHint(g, TextRenderingHintAntiAlias);
            GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
            Some(Self {
                width,
                height,
                hdc,
                hbmp,
                previous,
                bits: bits.cast(),
                image,
                g,
            })
        }
    }

    pub fn pixels(&mut self) -> &mut [u32] {
        // SAFETY: `bits` points to width*height pixels that live as long as `hbmp`.
        unsafe {
            GdipFlush(self.g, FlushIntentionSync);
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, (self.width * self.height) as usize)
        }
    }

    pub fn clear(&mut self, argb: u32) {
        self.pixels().fill(argb);
    }

    /// Captures of other windows arrive with undefined transparency.
    pub fn make_opaque(&mut self) {
        for p in self.pixels() {
            *p |= 0xFF00_0000;
        }
    }

    /// A failed capture is usually completely black.
    pub fn all_black(&mut self) -> bool {
        self.pixels()
            .iter()
            .step_by(97)
            .all(|p| p & 0x00FF_FFFF == 0)
    }

    /// Copies this image onto another target, at the given position.
    pub fn copy_to(&self, target: HDC, x: i32, y: i32) {
        unsafe {
            GdipFlush(self.g, FlushIntentionSync);
            let _ = BitBlt(
                target,
                x,
                y,
                self.width,
                self.height,
                self.hdc,
                0,
                0,
                SRCCOPY,
            );
        }
    }

    /// Copies only one region, to the same place in the target.
    pub fn copy_region(&self, target: HDC, r: Rect) {
        unsafe {
            GdipFlush(self.g, FlushIntentionSync);
            let _ = BitBlt(
                target,
                r.left,
                r.top,
                r.width(),
                r.height(),
                self.hdc,
                r.left,
                r.top,
                SRCCOPY,
            );
        }
    }

    pub fn icon(&self, i: &Icon, r: Rect) {
        unsafe {
            let mut img: *mut GpBitmap = std::ptr::null_mut();
            let data = Some(i.pixels.as_ptr().cast());
            GdipCreateBitmapFromScan0(i.width, i.height, i.width * 4, PIXEL_FORMAT, data, &mut img);
            GdipDrawImageRectRectI(
                self.g,
                img.cast(),
                r.left,
                r.top,
                r.width(),
                r.height(),
                0,
                0,
                i.width,
                i.height,
                UnitPixel,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
            );
            GdipDisposeImage(img.cast());
        }
    }

    unsafe fn outline(r: Rect, radius: f32) -> *mut GpPath {
        let mut p = std::ptr::null_mut();
        GdipCreatePath(FillModeAlternate, &mut p);
        let (x, y, w, h) = (
            r.left as f32,
            r.top as f32,
            r.width() as f32,
            r.height() as f32,
        );
        let d = (radius * 2.0).min(w).min(h).max(0.1);
        GdipAddPathArc(p, x, y, d, d, 180.0, 90.0);
        GdipAddPathArc(p, x + w - d, y, d, d, 270.0, 90.0);
        GdipAddPathArc(p, x + w - d, y + h - d, d, d, 0.0, 90.0);
        GdipAddPathArc(p, x, y + h - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(p);
        p
    }

    /// Fills a rounded rectangle. GDI+ is slow with large areas, so it only draws the
    /// parts with curves, at the top and the bottom; the rest is a plain tint.
    pub fn fill(&self, r: Rect, radius: f32, argb: u32) {
        let curve = radius.ceil() as i32 + 1;
        if r.height() <= curve * 4 || r.width() <= curve * 4 {
            return self.fill_curved(r, radius, argb);
        }
        // Each end is a low figure cut in half: even when cut, GDI+ goes over all of it.
        for (y, figure) in [
            (
                r.top,
                Rect {
                    bottom: r.top + curve * 2,
                    ..r
                },
            ),
            (
                r.bottom - curve,
                Rect {
                    top: r.bottom - curve * 2,
                    ..r
                },
            ),
        ] {
            unsafe {
                GdipSetClipRectI(self.g, r.left, y, r.width(), curve, CombineModeReplace);
            }
            self.fill_curved(figure, radius, argb);
        }
        unsafe {
            GdipResetClip(self.g);
        }
        let middle = Rect {
            top: r.top + curve,
            bottom: r.bottom - curve,
            ..r
        };
        self.tint(middle, premultiplied(argb));
    }

    /// Mixes one color over a rectangle, four pixels at a time. The color comes already
    /// multiplied by its opacity.
    pub fn tint(&self, r: Rect, color: u32) {
        use std::arch::x86_64::*;
        let r = r.intersection(&Rect::new(0, 0, self.width, self.height));
        if r.area() == 0 {
            return;
        }
        let rest = 255 - (color >> 24) as i16;
        // SAFETY: every 64-bit PC has these instructions, and `r` is clipped to the image,
        // which has width*height pixels.
        unsafe {
            GdipFlush(self.g, FlushIntentionSync);
            let _ = GdiFlush();
            let (ink, keep) = (_mm_set1_epi32(color as i32), _mm_set1_epi16(rest));
            let (zero, half) = (_mm_setzero_si128(), _mm_set1_epi16(128));
            // v * keep / 255, rounded, without dividing.
            let scale = |v: __m128i| {
                let t = _mm_add_epi16(_mm_mullo_epi16(v, keep), half);
                _mm_srli_epi16::<8>(_mm_add_epi16(t, _mm_srli_epi16::<8>(t)))
            };
            let mix = |p: __m128i| {
                let low = scale(_mm_unpacklo_epi8(p, zero));
                let high = scale(_mm_unpackhi_epi8(p, zero));
                _mm_adds_epu8(ink, _mm_packus_epi16(low, high))
            };
            for y in r.top..r.bottom {
                let row = self.bits.add((y * self.width + r.left) as usize);
                let mut x = 0;
                while x + 4 <= r.width() as usize {
                    let p = row.add(x).cast::<__m128i>();
                    _mm_storeu_si128(p, mix(_mm_loadu_si128(p)));
                    x += 4;
                }
                while x < r.width() as usize {
                    let p = row.add(x);
                    *p = _mm_cvtsi128_si32(mix(_mm_cvtsi32_si128(*p as i32))) as u32;
                    x += 1;
                }
            }
        }
    }

    fn fill_curved(&self, r: Rect, radius: f32, argb: u32) {
        unsafe {
            let p = Self::outline(r, radius);
            let mut b = std::ptr::null_mut();
            GdipCreateSolidFill(argb, &mut b);
            GdipFillPath(self.g, b.cast(), p);
            GdipDeleteBrush(b.cast());
            GdipDeletePath(p);
        }
    }

    pub fn border(&self, r: Rect, radius: f32, argb: u32, thickness: f32, dashed: bool) {
        unsafe {
            let p = Self::outline(r, radius);
            let mut l = std::ptr::null_mut();
            GdipCreatePen1(argb, thickness, UnitPixel, &mut l);
            if dashed {
                GdipSetPenDashStyle(l, DashStyleDash);
            }
            GdipDrawPath(self.g, l, p);
            GdipDeletePen(l);
            GdipDeletePath(p);
        }
    }

    pub fn line(&self, a: (i32, i32), b: (i32, i32), argb: u32, thickness: f32) {
        unsafe {
            let mut l = std::ptr::null_mut();
            GdipCreatePen1(argb, thickness, UnitPixel, &mut l);
            GdipDrawLine(self.g, l, a.0 as f32, a.1 as f32, b.0 as f32, b.1 as f32);
            GdipDeletePen(l);
        }
    }

    unsafe fn with_font<T>(
        size: f32,
        weight: Weight,
        use_font: impl FnOnce(*mut GpFont, *mut GpStringFormat) -> T,
    ) -> T {
        let name = match weight {
            Weight::Normal | Weight::Bold => w!("Segoe UI"),
            Weight::Strong => w!("Segoe UI Semibold"),
        };
        let mut family = std::ptr::null_mut();
        if GdipCreateFontFamilyFromName(name, std::ptr::null_mut(), &mut family) != Ok {
            GdipGetGenericFontFamilySansSerif(&mut family);
        }
        let (mut f, mut format) = (std::ptr::null_mut(), std::ptr::null_mut());
        let style = if weight == Weight::Bold {
            FontStyleBold
        } else {
            FontStyleRegular
        };
        GdipCreateFont(family, size, style.0, UnitPixel, &mut f);
        // 0x1000 = a single line.
        GdipCreateStringFormat(0x1000, 0, &mut format);
        GdipSetStringFormatAlign(format, StringAlignmentCenter);
        GdipSetStringFormatLineAlign(format, StringAlignmentCenter);
        // A name that is too long ends in "…".
        GdipSetStringFormatTrimming(format, StringTrimmingEllipsisCharacter);
        let t = use_font(f, format);
        GdipDeleteStringFormat(format);
        GdipDeleteFont(f);
        GdipDeleteFontFamily(family);
        t
    }

    /// One line of text, centered in the rectangle.
    pub fn text(&self, s: &str, r: Rect, size: f32, weight: Weight, argb: u32) {
        let s = HSTRING::from(s);
        let bounds = RectF {
            X: r.left as f32,
            Y: r.top as f32,
            Width: r.width() as f32,
            Height: r.height() as f32,
        };
        unsafe {
            Self::with_font(size, weight, |f, format| {
                let mut b = std::ptr::null_mut();
                GdipCreateSolidFill(argb, &mut b);
                GdipDrawString(self.g, PCWSTR(s.as_ptr()), -1, f, &bounds, format, b.cast());
                GdipDeleteBrush(b.cast());
            });
        }
    }

    pub fn measure(&self, s: &str, size: f32, weight: Weight) -> i32 {
        let s = HSTRING::from(s);
        let bounds = RectF {
            X: 0.0,
            Y: 0.0,
            Width: 10_000.0,
            Height: 1_000.0,
        };
        let mut r = RectF::default();
        unsafe {
            Self::with_font(size, weight, |f, format| {
                let (mut a, mut b) = (0, 0);
                GdipMeasureString(
                    self.g,
                    PCWSTR(s.as_ptr()),
                    -1,
                    f,
                    &bounds,
                    format,
                    &mut r,
                    &mut a,
                    &mut b,
                );
            });
        }
        r.Width.ceil() as i32
    }

    /// Draws an image file: `place_image` gets its size and returns where to put it.
    pub fn file(&self, path: &str, place_image: impl Fn(i32, i32) -> Vec<Rect>) -> bool {
        let path = HSTRING::from(path);
        unsafe {
            let mut img: *mut GpImage = std::ptr::null_mut();
            if GdipLoadImageFromFile(PCWSTR(path.as_ptr()), &mut img) != Ok || img.is_null() {
                return false;
            }
            let (mut iw, mut ih) = (0u32, 0u32);
            GdipGetImageWidth(img, &mut iw);
            GdipGetImageHeight(img, &mut ih);
            let (iw, ih) = (iw as i32, ih as i32);
            // Mirrored repetition avoids a light line at the edges when resizing.
            let mut attributes = std::ptr::null_mut();
            GdipCreateImageAttributes(&mut attributes);
            GdipSetImageAttributesWrapMode(attributes, WrapModeTileFlipXY, 0, false);
            let mut good = iw > 0 && ih > 0;
            for r in if good {
                place_image(iw, ih)
            } else {
                Vec::new()
            } {
                good &= GdipDrawImageRectRectI(
                    self.g,
                    img,
                    r.left,
                    r.top,
                    r.width(),
                    r.height(),
                    0,
                    0,
                    iw,
                    ih,
                    UnitPixel,
                    attributes,
                    0,
                    std::ptr::null_mut(),
                ) == Ok;
            }
            GdipDisposeImageAttributes(attributes);
            GdipDisposeImage(img);
            good
        }
    }

    /// Mixes in the part `from` of another image, placed at `(x, y)` without resizing it:
    /// stretching costs three times more. `opacity` goes from 0 to 255.
    pub fn blend(&self, other: &Canvas, from: Rect, (x, y): (i32, i32), opacity: u8) {
        let how = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: opacity,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        let (w, h) = (from.width(), from.height());
        unsafe {
            GdipFlush(self.g, FlushIntentionSync);
            GdipFlush(other.g, FlushIntentionSync);
            let _ = AlphaBlend(
                self.hdc, x, y, w, h, other.hdc, from.left, from.top, w, h, how,
            );
        }
    }

    /// This image `n` times smaller, each pixel the average of a block. Drawing big and
    /// reducing gives much smoother curves.
    pub fn reduced(&mut self, n: i32) -> Option<Self> {
        let (width, height, big) = (self.width / n, self.height / n, self.width);
        let mut l = Self::new(width, height)?;
        let source = self.pixels();
        let count = (n * n) as u32;
        for (i, p) in l.pixels().iter_mut().enumerate() {
            let (x, y) = (i as i32 % width * n, i as i32 / width * n);
            let mut sum = [0u32; 4];
            for row in y..y + n {
                let start = (row * big + x) as usize;
                for q in &source[start..start + n as usize] {
                    for (s, v) in sum.iter_mut().zip(q.to_le_bytes()) {
                        *s += u32::from(v);
                    }
                }
            }
            *p = u32::from_le_bytes(sum.map(|s| ((s + count / 2) / count) as u8));
        }
        Some(l)
    }

    /// Puts this image on a layered window, with its transparency.
    pub fn present(&self, h: HWND) {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        let size = SIZE {
            cx: self.width,
            cy: self.height,
        };
        let source = POINT::default();
        unsafe {
            GdipFlush(self.g, FlushIntentionSync);
            let _ = UpdateLayeredWindow(
                h,
                HDC::default(),
                None,
                Some(&size),
                self.hdc,
                Some(&source),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }

    /// The same image at another size, with smooth edges.
    pub fn resized(&self, side: i32) -> Option<Self> {
        let l = Self::new(side, side)?;
        unsafe {
            GdipFlush(self.g, FlushIntentionSync);
            GdipDrawImageRectRectI(
                l.g,
                self.image.cast(),
                0,
                0,
                side,
                side,
                0,
                0,
                self.width,
                self.height,
                UnitPixel,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
            );
        }
        Some(l)
    }

    pub fn to_icon(&self) -> windows::Win32::UI::WindowsAndMessaging::HICON {
        let mut icon = Default::default();
        unsafe {
            GdipFlush(self.g, FlushIntentionSync);
            GdipCreateHICONFromBitmap(self.image, &mut icon);
        }
        icon
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            GdipDeleteGraphics(self.g);
            GdipDisposeImage(self.image.cast());
            SelectObject(self.hdc, self.previous);
            let _ = DeleteObject(self.hbmp);
            let _ = DeleteDC(self.hdc);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both ways of filling must give the same color, or a line would show between them.
    #[test]
    fn fast_fill_looks_like_the_slow_one() {
        assert!(start_gdiplus());
        for back in [0xFFFF_FFFFu32, 0xFF20_4060, 0] {
            for color in [0xA810_1010u32, 0xD0FF_FFFF, 0xFFFF_FFFF, 0x26FF_FFFF] {
                let r = Rect::new(3, 5, 98, 95);
                let mut slow = Canvas::new(101, 100).unwrap();
                let mut fast = Canvas::new(101, 100).unwrap();
                slow.clear(back);
                fast.clear(back);
                slow.fill_curved(r, 8.0, color);
                fast.fill(r, 8.0, color);
                for (i, (a, b)) in slow.pixels().iter().zip(fast.pixels()).enumerate() {
                    let far = (a.to_le_bytes().iter().zip(b.to_le_bytes()))
                        .any(|(a, b)| a.abs_diff(b) > 2);
                    assert!(!far, "x={} y={}: {a:08X} {b:08X}", i % 101, i / 101);
                }
            }
        }
    }
}
