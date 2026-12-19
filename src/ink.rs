//! Freehand pen strokes, drawn straight into the screenshot's pixels.
//!
//! GDI lines have jagged edges, so strokes are rasterised here: every pixel
//! near the line gets a coverage value from its distance to it. Keeping the
//! highest coverage per pixel in a mask (instead of blending each segment on
//! top of the last) means overlapping segments leave no visible joints.

/// Pixel rectangle: left, top, right, bottom (exclusive).
pub type Area = (i32, i32, i32, i32);

type P = (f32, f32);

pub struct Ink {
    w: i32,
    h: i32,
    /// 0x00RRGGBB, like the pixels.
    color: u32,
    radius: f32,
    /// The screenshot without any ink.
    clean: Vec<u32>,
    /// How much ink covers each pixel, 0 to 255.
    mask: Vec<u8>,
    /// Finished outlines, as densely spaced points.
    strokes: Vec<Vec<P>>,
    /// The mouse position last seen, and how far the curve has been drawn.
    last: P,
    tip: P,
}

impl Ink {
    /// `pixels` is the untouched screenshot, `width` the thickness of the line.
    pub fn new(pixels: &[u32], w: i32, h: i32, color: u32, width: f32) -> Ink {
        Ink {
            w,
            h,
            color,
            radius: width.max(1.0) / 2.0,
            clean: pixels.to_vec(),
            mask: vec![0; pixels.len()],
            strokes: Vec::new(),
            last: (0.0, 0.0),
            tip: (0.0, 0.0),
        }
    }

    /// Start a stroke. Even without moving, this leaves a dot.
    pub fn begin(&mut self, pixels: &mut [u32], x: i32, y: i32) -> Area {
        let p = (x as f32, y as f32);
        (self.last, self.tip) = (p, p);
        self.strokes.push(vec![p]);
        self.segment(pixels, p, p, self.everything())
    }

    /// Continue the stroke to a new mouse position. Mouse positions become the
    /// control points of a curve through their midpoints, which rounds off the
    /// corners of fast movements.
    pub fn extend(&mut self, pixels: &mut [u32], x: i32, y: i32) -> Area {
        let p = (x as f32, y as f32);
        let (from, ctrl) = (self.tip, self.last);
        let to = ((ctrl.0 + p.0) / 2.0, (ctrl.1 + p.1) / 2.0);
        let length = dist(from, ctrl) + dist(ctrl, to);
        let steps = (length / 3.0).ceil().clamp(1.0, 64.0) as i32;
        let mut area = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let (a, b, c) = ((1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t), t * t);
            let q = (a * from.0 + b * ctrl.0 + c * to.0, a * from.1 + b * ctrl.1 + c * to.1);
            area = join(area, self.line_to(pixels, q));
        }
        self.last = p;
        area
    }

    /// Finish the stroke: the curve trails the mouse by half a step.
    pub fn end(&mut self, pixels: &mut [u32]) -> Area {
        self.line_to(pixels, self.last)
    }

    /// Remove the last stroke.
    pub fn undo(&mut self, pixels: &mut [u32]) -> Option<Area> {
        let stroke = self.strokes.pop()?;
        let area = stroke.iter().map(|&p| self.around(p, p)).reduce(join)?;
        let area = overlap(area, self.everything());
        for i in self.indices(area) {
            self.mask[i] = 0;
            pixels[i] = self.clean[i];
        }
        // Put back whatever the other strokes had in that spot.
        let strokes = std::mem::take(&mut self.strokes);
        for s in &strokes {
            self.segment(pixels, s[0], s[0], area);
            for pair in s.windows(2) {
                self.segment(pixels, pair[0], pair[1], area);
            }
        }
        self.strokes = strokes;
        Some(area)
    }

    /// Put the untouched screenshot back.
    pub fn restore(self, pixels: &mut [u32]) {
        pixels.copy_from_slice(&self.clean);
    }

    fn line_to(&mut self, pixels: &mut [u32], q: P) -> Area {
        let from = self.tip;
        self.tip = q;
        if let Some(s) = self.strokes.last_mut() {
            s.push(q);
        }
        self.segment(pixels, from, q, self.everything())
    }

    /// Draw a round-capped line, only touching pixels inside `clip`.
    fn segment(&mut self, pixels: &mut [u32], a: P, b: P, clip: Area) -> Area {
        let area = overlap(self.around(a, b), clip);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len2 = dx * dx + dy * dy;
        for y in area.1..area.3 {
            for x in area.0..area.2 {
                let (px, py) = (x as f32 - a.0, y as f32 - a.1);
                let t = if len2 > 0.0 { ((px * dx + py * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
                let d = dist((px, py), (t * dx, t * dy));
                let cover = ((self.radius + 0.5 - d).clamp(0.0, 1.0) * 255.0).round() as u8;
                let i = y as usize * self.w as usize + x as usize;
                if cover > self.mask[i] {
                    self.mask[i] = cover;
                    pixels[i] = blend(self.clean[i], self.color, cover as u32);
                }
            }
        }
        area
    }

    /// Pixels a line from `a` to `b` can touch.
    fn around(&self, a: P, b: P) -> Area {
        let r = self.radius + 1.0;
        (
            (a.0.min(b.0) - r).floor() as i32,
            (a.1.min(b.1) - r).floor() as i32,
            (a.0.max(b.0) + r).ceil() as i32 + 1,
            (a.1.max(b.1) + r).ceil() as i32 + 1,
        )
    }

    fn everything(&self) -> Area {
        (0, 0, self.w, self.h)
    }

    fn indices(&self, a: Area) -> impl Iterator<Item = usize> {
        let w = self.w as usize;
        (a.1..a.3).flat_map(move |y| (a.0..a.2).map(move |x| y as usize * w + x as usize))
    }
}

fn dist(a: P, b: P) -> f32 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

fn join(a: Area, b: Area) -> Area {
    (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))
}

fn overlap(a: Area, b: Area) -> Area {
    (a.0.max(b.0), a.1.max(b.1), a.2.min(b.2), a.3.min(b.3))
}

fn blend(under: u32, over: u32, cover: u32) -> u32 {
    let channel = |shift: u32| {
        let (u, o) = ((under >> shift) & 0xFF, (over >> shift) & 0xFF);
        ((o * cover + u * (255 - cover) + 127) / 255) << shift
    };
    channel(16) | channel(8) | channel(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: i32 = 60;
    const H: i32 = 40;
    const RED: u32 = 0xFF0000;

    fn paper() -> Vec<u32> {
        (0..W * H).map(|i| (i as u32 * 7919) & 0xFF_FFFF).collect()
    }

    fn scribble(ink: &mut Ink, px: &mut [u32], points: &[(i32, i32)]) {
        ink.begin(px, points[0].0, points[0].1);
        for &(x, y) in &points[1..] {
            ink.extend(px, x, y);
        }
        ink.end(px);
    }

    fn at(px: &[u32], x: i32, y: i32) -> u32 {
        px[(y * W + x) as usize]
    }

    #[test]
    fn a_line_covers_its_path_and_nothing_else() {
        let clean = paper();
        let mut px = clean.clone();
        let mut ink = Ink::new(&px, W, H, RED, 4.0);
        scribble(&mut ink, &mut px, &[(10, 20), (30, 20), (50, 20)]);
        for x in 10..=50 {
            assert_eq!(at(&px, x, 20), RED, "gap at {x}");
        }
        assert_eq!(at(&px, 30, 25), at(&clean, 30, 25));
        assert_eq!(at(&px, 56, 20), at(&clean, 56, 20));
    }

    #[test]
    fn a_click_leaves_a_dot() {
        let mut px = paper();
        let mut ink = Ink::new(&px, W, H, RED, 1.0);
        scribble(&mut ink, &mut px, &[(5, 5)]);
        assert_eq!(at(&px, 5, 5), RED);
    }

    #[test]
    fn undo_restores_the_exact_pixels() {
        let clean = paper();
        let mut px = clean.clone();
        let mut ink = Ink::new(&px, W, H, RED, 6.0);
        scribble(&mut ink, &mut px, &[(5, 5), (30, 35), (55, 5)]);
        let first = px.clone();
        // Crosses the first stroke.
        scribble(&mut ink, &mut px, &[(5, 30), (30, 10), (55, 30)]);
        assert_ne!(px, first);
        assert!(ink.undo(&mut px).is_some());
        assert_eq!(px, first);
        assert!(ink.undo(&mut px).is_some());
        assert_eq!(px, clean);
        assert!(ink.undo(&mut px).is_none());
    }

    #[test]
    fn drawing_past_the_screen_edge_is_fine() {
        let clean = paper();
        let mut px = clean.clone();
        let mut ink = Ink::new(&px, W, H, RED, 8.0);
        scribble(&mut ink, &mut px, &[(2, 2), (-40, -30), (200, 90), (W - 1, H - 1)]);
        scribble(&mut ink, &mut px, &[(-100, -100), (-200, -100)]);
        ink.undo(&mut px);
        ink.undo(&mut px);
        assert_eq!(px, clean);
        scribble(&mut ink, &mut px, &[(3, 3), (20, 20)]);
        ink.restore(&mut px);
        assert_eq!(px, clean);
    }
}
