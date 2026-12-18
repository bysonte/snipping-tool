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

    // Bottom-up BGRA rows matching the tray SDF icon
    let s = size as usize;
    let scale = 32.0 / (s.max(1) as f32);

    for y_rev in (0..s).rev() {
        for x in 0..s {
            let px = (x as f32 + 0.5) * scale;
            let py = (y_rev as f32 + 0.5) * scale;

            let bg_d = sd_rounded_box(px, py, 16.0, 16.0, 14.0, 14.0, 6.5);
            let bg_cov = (0.5 - bg_d / scale).clamp(0.0, 1.0);
            let mut col = [20.0, 21.0, 24.0, bg_cov];

            let border_cov = ((0.65 - (bg_d + 0.6).abs() / scale).clamp(0.0, 1.0)) * bg_cov;
            col = blend_rgba(col, [255.0, 255.0, 255.0, 0.16], border_cov);

            let d_tl = sd_segment(px, py, 8.0, 13.0, 8.0, 8.0)
                .min(sd_segment(px, py, 8.0, 8.0, 13.0, 8.0));
            let d_tr = sd_segment(px, py, 19.0, 8.0, 24.0, 8.0)
                .min(sd_segment(px, py, 24.0, 8.0, 24.0, 13.0));
            let d_bl = sd_segment(px, py, 8.0, 19.0, 8.0, 24.0)
                .min(sd_segment(px, py, 8.0, 24.0, 13.0, 24.0));
            let d_br = sd_segment(px, py, 19.0, 24.0, 24.0, 24.0)
                .min(sd_segment(px, py, 24.0, 24.0, 24.0, 19.0));
            let corner_d = d_tl.min(d_tr).min(d_bl).min(d_br) - 1.35;
            let corner_cov = (0.5 - corner_d / scale).clamp(0.0, 1.0);
            col = blend_rgba(col, [244.0, 245.0, 247.0, 1.0], corner_cov);

            let center_dist = ((px - 16.0).powi(2) + (py - 16.0).powi(2)).sqrt();
            let glow_cov = ((6.0 - center_dist) / 4.0).clamp(0.0, 1.0) * 0.32;
            col = blend_rgba(col, [96.0, 165.0, 250.0, 1.0], glow_cov);
            let dot_cov = ((3.4 - center_dist) / scale.max(0.75)).clamp(0.0, 1.0);
            col = blend_rgba(col, [59.0, 130.0, 246.0, 1.0], dot_cov);

            let r = col[0].round().clamp(0.0, 255.0) as u8;
            let g = col[1].round().clamp(0.0, 255.0) as u8;
            let b = col[2].round().clamp(0.0, 255.0) as u8;
            let a = (col[3] * 255.0).round().clamp(0.0, 255.0) as u8;
            buf.extend_from_slice(&[b, g, r, a]);
        }
    }

    buf.resize(buf.len() + mask_bytes, 0u8);
    buf
}

fn sd_rounded_box(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - hx + r;
    let qy = (py - cy).abs() - hy + r;
    let out_x = qx.max(0.0);
    let out_y = qy.max(0.0);
    (out_x * out_x + out_y * out_y).sqrt() + qx.max(qy).min(0.0) - r
}

fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let h = ((pax * bax + pay * bay) / (bax * bax + bay * bay).max(1e-6)).clamp(0.0, 1.0);
    let dx = pax - bax * h;
    let dy = pay - bay * h;
    (dx * dx + dy * dy).sqrt()
}

fn blend_rgba(dst: [f32; 4], src: [f32; 4], cov: f32) -> [f32; 4] {
    let a = (src[3] * cov).clamp(0.0, 1.0);
    let inv = 1.0 - a;
    [
        src[0] * a + dst[0] * inv,
        src[1] * a + dst[1] * inv,
        src[2] * a + dst[2] * inv,
        (a + dst[3] * inv).clamp(0.0, 1.0),
    ]
}
