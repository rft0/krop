//! Grabbing the whole virtual desktop into memory.

use std::mem::{size_of, zeroed};
use std::ptr::null_mut;

use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN,
};

/// A 32-bit top-down DIB section selected into its own memory DC.
pub struct Dib {
    pub dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    pub bits: *mut u8,
    pub w: i32,
    pub h: i32,
}

impl Dib {
    pub fn new(w: i32, h: i32) -> Option<Dib> {
        unsafe {
            let mut bmi: BITMAPINFO = zeroed();
            bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h; // negative = top-down rows
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB as _;

            let mut bits = null_mut();
            let bmp = CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bmp.is_null() || bits.is_null() {
                return None;
            }
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                DeleteObject(bmp);
                return None;
            }
            let old = SelectObject(dc, bmp);
            Some(Dib { dc, bmp, old, bits: bits as *mut u8, w, h })
        }
    }

    fn len(&self) -> usize {
        self.w as usize * self.h as usize
    }

    pub fn pixels(&self) -> &[u32] {
        unsafe { std::slice::from_raw_parts(self.bits as *const u32, self.len()) }
    }

    pub fn pixels_mut(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.bits as *mut u32, self.len()) }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteDC(self.dc);
            DeleteObject(self.bmp);
        }
    }
}

/// A cropped image, top-down BGRA rows.
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// The frozen desktop: a bright copy and a dimmed copy used as the backdrop.
pub struct Screenshot {
    /// Virtual-screen origin (can be negative with monitors left of / above the primary).
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub bright: Dib,
    pub dim: Dib,
}

impl Screenshot {
    pub fn crop(&self, x: i32, y: i32, w: i32, h: i32) -> Image {
        let stride = self.w as usize * 4;
        let src = unsafe { std::slice::from_raw_parts(self.bright.bits, stride * self.h as usize) };
        let (x, y, w, h) = (x as usize, y as usize, w as usize, h as usize);
        let mut bgra = Vec::with_capacity(w * h * 4);
        for row in y..y + h {
            let start = row * stride + x * 4;
            bgra.extend_from_slice(&src[start..start + w * 4]);
        }
        for px in bgra.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Image { width: w as u32, height: h as u32, bgra }
    }
}

/// Capture every monitor at once. `dim` is how much darker the backdrop gets, in percent.
pub fn capture(dim_percent: u32) -> Option<Screenshot> {
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if w <= 0 || h <= 0 {
            return None;
        }

        let bright = Dib::new(w, h)?;
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return None;
        }
        let ok = BitBlt(bright.dc, 0, 0, w, h, screen, x, y, SRCCOPY | CAPTUREBLT);
        ReleaseDC(null_mut(), screen);
        if ok == 0 {
            return None;
        }
        GdiFlush();

        let mut dim = Dib::new(w, h)?;
        // Scale red+blue and green separately, in 8.8 fixed point.
        let keep = (100 - dim_percent.min(100)) * 256 / 100;
        for (d, s) in dim.pixels_mut().iter_mut().zip(bright.pixels()) {
            let rb = (((s & 0x00FF_00FF) * keep) >> 8) & 0x00FF_00FF;
            let g = (((s & 0x0000_FF00) * keep) >> 8) & 0x0000_FF00;
            *d = rb | g;
        }

        Some(Screenshot { x, y, w, h, bright, dim })
    }
}
