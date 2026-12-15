use std::env;
use std::fs::File;
use std::io::{Cursor, Write};
use std::path::PathBuf;

use image::imageops::FilterType;
use image::ImageFormat;

/// Writes a standard multi-resolution Windows `.ico` file containing crisp Lanczos3-downsampled
/// PNG frames (16, 24, 32, 48, 64, 256 px) so Windows Desktop, Start Menu, Taskbar, and Tray
/// each receive a pixel-accurate icon with clean anti-aliased alpha edges.
fn write_multi_res_ico(src: &image::DynamicImage, ico_path: &PathBuf) -> std::io::Result<()> {
    const SIZES: [u32; 6] = [16, 24, 32, 48, 64, 256];

    let mut png_frames: Vec<(u32, Vec<u8>)> = Vec::with_capacity(SIZES.len());
    for &sz in &SIZES {
        let resized = src.resize_exact(sz, sz, FilterType::Lanczos3);
        let mut buf = Vec::new();
        resized
            .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
        png_frames.push((sz, buf));
    }

    let mut file = File::create(ico_path)?;
    // ICONDIR header (6 bytes): reserved=0, type=1 (ICO), count=N
    file.write_all(&0u16.to_le_bytes())?;
    file.write_all(&1u16.to_le_bytes())?;
    file.write_all(&(png_frames.len() as u16).to_le_bytes())?;

    // ICONDIRENTRY table (16 bytes per frame)
    let mut data_offset: u32 = 6 + (16 * png_frames.len() as u32);
    for (sz, png_bytes) in &png_frames {
        let dim_byte: u8 = if *sz >= 256 { 0 } else { *sz as u8 };
        file.write_all(&[dim_byte, dim_byte, 0, 0])?; // width, height, palette, reserved
        file.write_all(&1u16.to_le_bytes())?; // color planes
        file.write_all(&32u16.to_le_bytes())?; // bits per pixel
        file.write_all(&(png_bytes.len() as u32).to_le_bytes())?; // bytes in resource
        file.write_all(&data_offset.to_le_bytes())?; // offset from start of file
        data_offset += png_bytes.len() as u32;
    }

    // PNG payloads
    for (_, png_bytes) in &png_frames {
        file.write_all(png_bytes)?;
    }
    Ok(())
}

fn main() {
    println!("cargo:rerun-if-changed=logo_bg.png");
    println!("cargo:rerun-if-changed=logo.png");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
        let ico_path = out_dir.join("lyre.ico");

        let src_path = if PathBuf::from("logo_bg.png").exists() {
            "logo_bg.png"
        } else {
            "logo.png"
        };

        if let Ok(img) = image::open(src_path) {
            if write_multi_res_ico(&img, &ico_path).is_ok() {
                let mut res = winresource::WindowsResource::new();
                res.set_icon(ico_path.to_str().unwrap());
                res.set("ProductName", "Lyre");
                res.set("FileDescription", "Lyre");
                res.set("OriginalFilename", "Lyre.exe");
                res.set("InternalName", "Lyre");
                let _ = res.compile();
            }
        }
    }
}
