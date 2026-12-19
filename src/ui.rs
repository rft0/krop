//! Colours, geometry and drawing shared by Snapr's windows.

use std::mem::zeroed;

use windows_sys::Win32::Foundation::{POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::*;

use crate::util::rgb;

pub const PANEL: u32 = rgb(0x1E, 0x1F, 0x24);
pub const PANEL_BORDER: u32 = rgb(0x3A, 0x3C, 0x44);
pub const PANEL_HOVER: u32 = rgb(0x3A, 0x3D, 0x46);
pub const DANGER: u32 = rgb(0xE0, 0x43, 0x4B);
pub const DANGER_HOVER: u32 = rgb(0xEC, 0x5A, 0x61);
pub const TEXT: u32 = rgb(0xF2, 0xF3, 0xF5);
pub const WHITE: u32 = rgb(0xFF, 0xFF, 0xFF);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct R {
    pub l: i32,
    pub t: i32,
    pub r: i32,
    pub b: i32,
}

impl R {
    pub const fn new(l: i32, t: i32, r: i32, b: i32) -> R {
        R { l, t, r, b }
    }
    pub fn w(&self) -> i32 {
        self.r - self.l
    }
    pub fn h(&self) -> i32 {
        self.b - self.t
    }
    pub fn is_empty(&self) -> bool {
        self.w() <= 0 || self.h() <= 0
    }
    pub fn contains(&self, p: POINT) -> bool {
        p.x >= self.l && p.x < self.r && p.y >= self.t && p.y < self.b
    }
    pub fn normalized(&self) -> R {
        R::new(self.l.min(self.r), self.t.min(self.b), self.l.max(self.r), self.t.max(self.b))
    }
    pub fn inflate(&self, d: i32) -> R {
        R::new(self.l - d, self.t - d, self.r + d, self.b + d)
    }
    pub fn offset(&self, dx: i32, dy: i32) -> R {
        R::new(self.l + dx, self.t + dy, self.r + dx, self.b + dy)
    }
    pub fn clamp_to(&self, o: &R) -> R {
        R::new(
            self.l.clamp(o.l, o.r),
            self.t.clamp(o.t, o.b),
            self.r.clamp(o.l, o.r),
            self.b.clamp(o.t, o.b),
        )
    }
    pub fn intersect(&self, o: &R) -> R {
        R::new(self.l.max(o.l), self.t.max(o.t), self.r.min(o.r), self.b.min(o.b))
    }
    pub fn union(&self, o: &R) -> R {
        R::new(self.l.min(o.l), self.t.min(o.t), self.r.max(o.r), self.b.max(o.b))
    }
    pub fn win(&self) -> RECT {
        RECT { left: self.l, top: self.t, right: self.r, bottom: self.b }
    }
    pub fn from_win(r: &RECT) -> R {
        R::new(r.left, r.top, r.right, r.bottom)
    }
    pub fn centre(&self) -> POINT {
        POINT { x: (self.l + self.r) / 2, y: (self.t + self.b) / 2 }
    }
}

pub unsafe fn make_font(face: &str, px: i32, weight: i32) -> HFONT {
    let mut lf: LOGFONTW = zeroed();
    lf.lfHeight = -px;
    lf.lfWeight = weight;
    lf.lfQuality = CLEARTYPE_QUALITY as _;
    for (d, c) in lf.lfFaceName.iter_mut().zip(face.encode_utf16()) {
        *d = c;
    }
    CreateFontIndirectW(&lf)
}

pub unsafe fn fill_round(hdc: HDC, r: R, radius: i32, fill: u32, border: u32) {
    let brush = CreateSolidBrush(fill);
    let pen = CreatePen(PS_SOLID, 1, border);
    let ob = SelectObject(hdc, brush);
    let op = SelectObject(hdc, pen);
    RoundRect(hdc, r.l, r.t, r.r, r.b, radius, radius);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    DeleteObject(brush);
    DeleteObject(pen);
}

pub unsafe fn fill_rect(hdc: HDC, r: R, color: u32) {
    let brush = CreateSolidBrush(color);
    FillRect(hdc, &r.win(), brush);
    DeleteObject(brush);
}

pub unsafe fn draw_text(hdc: HDC, font: HFONT, text: &str, r: R, color: u32) {
    let mut w: Vec<u16> = text.encode_utf16().collect();
    let mut rc = r.win();
    let old = SelectObject(hdc, font);
    SetBkMode(hdc, TRANSPARENT as _);
    SetTextColor(hdc, color);
    DrawTextW(hdc, w.as_mut_ptr(), w.len() as i32, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(hdc, old);
}
