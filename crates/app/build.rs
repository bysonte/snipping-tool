use std::env;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=build.rs");

    if env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR missing"));
    let ico_path = out_dir.join("tray.ico");
    write_tray_ico(&ico_path).expect("failed to generate tray.ico");

    let mut res = winresource::WindowsResource::new();
    res.set_icon(ico_path.to_str().expect("invalid ico path"));
    res.set_manifest_file("app.manifest");
    res.compile().expect("failed to compile Windows resources");
}

fn write_tray_ico(path: &std::path::Path) -> std::io::Result<()> {
    let sizes: [u32; 4] = [16, 24, 32, 48];
    let mut images: Vec<(u32, Vec<u8>)> = Vec::with_capacity(sizes.len());
    for size in sizes {
        images.push((size, build_bmp_dib_rgba(size)));
    }

    let mut out = Vec::new();
    // ICONDIR header: reserved=0, type=1 (icon), count=4
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());

    let mut offset = 6u32 + (16u32 * images.len() as u32);
    for (size, data) in &images {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        out.push(dim); // bWidth
        out.push(dim); // bHeight
        out.push(0); // bColorCount
        out.push(0); // bReserved
        out.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        out.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }

    for (_, data) in images {
        out.extend_from_slice(&data);
    }

    let mut file = File::create(path)?;
    file.write_all(&out)?;
    Ok(())
}

fn build_bmp_dib_rgba(size: u32) -> Vec<u8> {
    let mask_row_bytes = size.div_ceil(32) * 4;
    let pixel_bytes = (size * size * 4) as usize;
    let mask_bytes = (mask_row_bytes * size) as usize;
    let mut buf = Vec::with_capacity(40 + pixel_bytes + mask_bytes);

    // BITMAPINFOHEADER (40 bytes), height = 2 * size (XOR + AND masks)
    buf.extend_from_slice(&40u32.to_le_bytes());
    buf.extend_from_slice(&(size as i32).to_le_bytes());
    buf.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    buf.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    buf.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    buf.extend_from_slice(&((pixel_bytes + mask_bytes) as u32).to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());

    // Bottom-up BGRA rows: dark rounded frame + cyan crop corner glyph
    let s = size as i32;
    let pad = (size / 8).max(1) as i32;
    let stroke = (size / 8).max(2) as i32;

    for row in (0..s).rev() {
        for col in 0..s {
            let in_box = col >= 1 && col < s - 1 && row >= 1 && row < s - 1;
            let on_crop_tl = (col >= pad && col < s - pad * 2 && row >= pad && row < pad + stroke)
                || (row >= pad && row < s - pad * 2 && col >= pad && col < pad + stroke);
            let on_crop_br = (col >= pad * 2
                && col < s - pad
                && row >= s - pad - stroke
                && row < s - pad)
                || (row >= pad * 2 && row < s - pad && col >= s - pad - stroke && col < s - pad);

            let (b, g, r, a) = if on_crop_tl || on_crop_br {
                (248u8, 189u8, 56u8, 255u8)
            } else if in_box {
                (38u8, 30u8, 26u8, 255u8)
            } else {
                (0u8, 0u8, 0u8, 0u8)
            };
            buf.extend_from_slice(&[b, g, r, a]);
        }
    }

    buf.resize(buf.len() + mask_bytes, 0u8);
    buf
}
