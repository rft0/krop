use std::path::{Path, PathBuf};

#[path = "src/icon_art.rs"]
mod icon_art;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/icon_art.rs");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }

    // Application manifest: per-monitor DPI awareness (so screen coordinates
    // are real pixels) and Common Controls v6 (modern dialogs).
    embed_manifest::embed_manifest(embed_manifest::new_manifest("Snapr.Snapr"))
        .expect("unable to embed manifest file");

    // The icon and name Windows shows for snapr.exe.
    let icon = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("snapr.ico");
    write_ico(&icon).expect("unable to write the icon");
    winresource::WindowsResource::new()
        .set_icon(icon.to_str().expect("the build folder's path isn't valid Unicode"))
        .set("ProductName", "Snapr")
        .set("FileDescription", "Snapr")
        .compile()
        .expect("unable to embed the icon");
}

/// Every size Windows asks for, each drawn separately so it stays sharp.
fn write_ico(path: &Path) -> std::io::Result<()> {
    const SIZES: [usize; 8] = [16, 20, 24, 32, 40, 48, 64, 256];
    let images = SIZES.map(|n| if n == 256 { as_png(n) } else { as_bitmap(n) });

    let mut ico = vec![0, 0, 1, 0, SIZES.len() as u8, 0];
    let mut offset = ico.len() + 16 * SIZES.len();
    for (n, image) in SIZES.iter().zip(&images) {
        let side = *n as u8; // 256 wraps to 0, which is how the format spells it
        ico.extend([side, side, 0, 0, 1, 0, 32, 0]);
        ico.extend((image.len() as u32).to_le_bytes());
        ico.extend((offset as u32).to_le_bytes());
        offset += image.len();
    }
    ico.extend(images.concat());
    std::fs::write(path, ico)
}

/// BITMAPINFOHEADER, bottom-up BGRA pixels, then an all-zero mask.
fn as_bitmap(n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(40u32.to_le_bytes());
    out.extend((n as u32).to_le_bytes());
    out.extend((2 * n as u32).to_le_bytes()); // pixels and mask together
    out.extend(1u16.to_le_bytes());
    out.extend(32u16.to_le_bytes());
    out.extend([0; 24]);
    for row in icon_art::render(n).chunks(n).rev() {
        out.extend(row.iter().flat_map(|p| p.to_le_bytes()));
    }
    out.extend(vec![0; n.div_ceil(32) * 4 * n]);
    out
}

fn as_png(n: usize) -> Vec<u8> {
    let rgba: Vec<u8> = icon_art::render(n)
        .iter()
        .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8])
        .collect();
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, n as u32, n as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("png header");
    writer.write_image_data(&rgba).expect("png data");
    writer.finish().expect("png end");
    out
}
