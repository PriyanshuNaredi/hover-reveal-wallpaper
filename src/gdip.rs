// Image loading through GDI+ (JPEG/PNG/BMP/GIF/TIFF). GDI+ decodes and cover-scales straight into our buffer.
use crate::common::wide_path;
use std::{ffi::c_void, path::Path, ptr};
use windows_sys::Win32::{Graphics::GdiPlus::*, UI::Shell::SHCreateMemStream};

pub enum Src<'a> {
    Mem(&'a [u8]),
    File(&'a Path),
}

pub struct Gdip(usize);

impl Gdip {
    pub fn new() -> Gdip {
        let mut token = 0usize;
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 0,
        };
        unsafe { GdiplusStartup(&mut token, &input, ptr::null_mut()) };
        Gdip(token)
    }

    /// Decode `src`, cover-fit it to w*h (centre crop) and return 0x00RRGGBB pixels.
    pub fn load(&self, src: Src, w: usize, h: usize) -> Option<Vec<u32>> {
        unsafe {
            let mut img: *mut GpBitmap = ptr::null_mut();
            let st = match src {
                Src::File(p) => GdipCreateBitmapFromFile(wide_path(p).as_ptr(), &mut img),
                Src::Mem(b) => {
                    let s = SHCreateMemStream(b.as_ptr(), b.len() as u32);
                    if s.is_null() {
                        return None;
                    }
                    let st = GdipCreateBitmapFromStream(s, &mut img);
                    let vt = *(s as *const *const usize); // IUnknown::Release is vtable slot 2
                    let release: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vt.add(2));
                    release(s);
                    st
                }
            };
            if st != 0 || img.is_null() {
                return None;
            }
            let (mut iw, mut ih) = (0u32, 0u32);
            GdipGetImageWidth(img as *mut GpImage, &mut iw);
            GdipGetImageHeight(img as *mut GpImage, &mut ih);
            let mut out = vec![0u32; w * h];
            let mut dst: *mut GpBitmap = ptr::null_mut();
            let mut g: *mut GpGraphics = ptr::null_mut();
            let mut ok = false;
            if iw > 0
                && ih > 0
                && GdipCreateBitmapFromScan0(w as i32, h as i32, (w * 4) as i32, 0x0002_2009 /* PixelFormat32bppRGB */, out.as_mut_ptr() as *mut u8, &mut dst) == 0
                && GdipGetImageGraphicsContext(dst as *mut GpImage, &mut g) == 0
            {
                GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
                GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
                let s = (w as f64 / iw as f64).max(h as f64 / ih as f64);
                let (sw, sh) = ((w as f64 / s).round() as i32, (h as f64 / s).round() as i32);
                let (sx, sy) = ((iw as i32 - sw) / 2, (ih as i32 - sh) / 2);
                // Edge-clamped tiling avoids a faint seam on the borders.
                let mut ia: *mut GpImageAttributes = ptr::null_mut();
                GdipCreateImageAttributes(&mut ia);
                GdipSetImageAttributesWrapMode(ia, WrapModeTileFlipXY, 0, 0);
                ok = GdipDrawImageRectRectI(g, img as *mut GpImage, 0, 0, w as i32, h as i32, sx, sy, sw, sh, UnitPixel, ia, 0, ptr::null_mut()) == 0;
                GdipDisposeImageAttributes(ia);
            }
            if !g.is_null() {
                GdipDeleteGraphics(g);
            }
            if !dst.is_null() {
                GdipDisposeImage(dst as *mut GpImage);
            }
            GdipDisposeImage(img as *mut GpImage);
            if ok { Some(out) } else { None }
        }
    }
}

impl Drop for Gdip {
    fn drop(&mut self) {
        unsafe { GdiplusShutdown(self.0) };
    }
}

/// Multiply every channel by (100 - percent)%.
pub fn darken(px: &mut [u32], percent: u32) {
    let k = (100 - percent.min(100)) * 256 / 100;
    for p in px {
        let r = ((*p >> 16) & 255) * k >> 8;
        let g = ((*p >> 8) & 255) * k >> 8;
        let b = (*p & 255) * k >> 8;
        *p = (r << 16) | (g << 8) | b;
    }
}
