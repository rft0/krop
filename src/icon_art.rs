// The Snapr icon: white crop marks on a green rounded square.
//
// Shared by the app (tray icon) and build.rs (the icon of snapr.exe), so it
// only uses the standard library. `assets/icon.svg` is the same drawing for
// the README; keep them in step.

const GREEN: [f32; 3] = [14.0, 143.0, 114.0]; // #0E8F72
const WHITE: [f32; 3] = [255.0; 3];

/// Draws the icon at `n` x `n` pixels: straight-alpha 0xAARRGGBB, top-down.
pub fn render(n: usize) -> Vec<u32> {
    let size = n as f32;
    // The design is on a 64-unit grid. The marks are rounded to whole pixels,
    // which keeps them sharp at tray size.
    let snap = |units: f32| (units * size / 64.0).round();
    let radius = 15.0 * size / 64.0;
    let near = snap(17.25); // outer edge of the frame the two marks form
    let far = size - near;
    let thick = snap(7.5).max(2.0);
    let start = snap(9.0); // where the overhanging ends begin
    let end = size - start;

    // Left, top, right, bottom.
    let bars = [
        (near, start, near + thick, far),
        (near, far - thick, end, far),
        (start, near, far, near + thick),
        (far - thick, near, far, end),
    ];
    let in_marks = |x: f32, y: f32| bars.iter().any(|&(l, t, r, b)| x >= l && x < r && y >= t && y < b);
    let in_square = |x: f32, y: f32| {
        let dx = (radius - x).max(x - (size - radius)).max(0.0);
        let dy = (radius - y).max(y - (size - radius)).max(0.0);
        dx * dx + dy * dy <= radius * radius
    };

    // Average a grid of samples per pixel, for smooth corners.
    const GRID: usize = 8;
    let mut pixels = vec![0u32; n * n];
    for (i, pixel) in pixels.iter_mut().enumerate() {
        let mut hits = 0.0;
        let mut sum = [0.0f32; 3];
        for s in 0..GRID * GRID {
            let x = (i % n) as f32 + ((s % GRID) as f32 + 0.5) / GRID as f32;
            let y = (i / n) as f32 + ((s / GRID) as f32 + 0.5) / GRID as f32;
            if in_square(x, y) {
                let color = if in_marks(x, y) { WHITE } else { GREEN };
                hits += 1.0;
                for (total, c) in sum.iter_mut().zip(color) {
                    *total += c;
                }
            }
        }
        if hits > 0.0 {
            let alpha = (hits / (GRID * GRID) as f32 * 255.0).round() as u32;
            let [r, g, b] = sum.map(|c| (c / hits).round() as u32);
            *pixel = alpha << 24 | r << 16 | g << 8 | b;
        }
    }
    pixels
}
