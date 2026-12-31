//! An in-memory image to draw on with GDI+ (smooth edges and transparency).

use crate::zones::Rect;
use std::ffi::c_void;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::GdiPlus::*;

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
                r.izq,
                r.top,
                r.width(),
                r.height(),
                self.hdc,
                r.izq,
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
                r.izq,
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
            r.izq as f32,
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

    pub fn fill(&self, r: Rect, radius: f32, argb: u32) {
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
            Weight::Normal => w!("Segoe UI"),
            Weight::Strong => w!("Segoe UI Semibold"),
        };
        let mut family = std::ptr::null_mut();
        if GdipCreateFontFamilyFromName(name, std::ptr::null_mut(), &mut family) != Ok {
            GdipGetGenericFontFamilySansSerif(&mut family);
        }
        let (mut f, mut format) = (std::ptr::null_mut(), std::ptr::null_mut());
        GdipCreateFont(family, size, FontStyleRegular.0, UnitPixel, &mut f);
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
            X: r.izq as f32,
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
                    r.izq,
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
