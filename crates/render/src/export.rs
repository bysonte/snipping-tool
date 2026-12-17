use std::io::Cursor;
use std::time::{Duration, Instant};

use png::{BitDepth, ColorType, Compression, Decoder, Encoder};
use snip_core::document::{Document, RedactionRegion, RedactionStyle, RgbaBuffer};
use snip_core::ports::CoreError;
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COMPOSITE_MODE_SOURCE_OVER, D2D1_PIXEL_FORMAT,
    D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
    D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_MAP_OPTIONS_READ,
};
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

use crate::device::RenderDevice;
use crate::scene::{build_base_bitmap, render_document, RenderMode};

pub const THUMB_MAX_WIDTH_PX: u32 = 320;

pub fn burn_redactions(base: &RgbaBuffer, redactions: &[RedactionRegion]) -> RgbaBuffer {
    if redactions.is_empty() || base.width == 0 || base.height == 0 {
        return base.clone();
    }

    let mut out = base.clone();
    let w = out.width as i32;
    let h = out.height as i32;

    for reg in redactions {
        let left = reg.rect.left.clamp(0, w);
        let top = reg.rect.top.clamp(0, h);
        let right = reg.rect.right.clamp(left, w);
        let bottom = reg.rect.bottom.clamp(top, h);
        if right <= left || bottom <= top {
            continue;
        }

        match reg.style {
            RedactionStyle::Solid(c) => {
                for y in top..bottom {
                    for x in left..right {
                        let idx = ((y * w + x) * 4) as usize;
                        out.bytes[idx] = c.r;
                        out.bytes[idx + 1] = c.g;
                        out.bytes[idx + 2] = c.b;
                        out.bytes[idx + 3] = 255;
                    }
                }
            }
            RedactionStyle::Mosaic { block_px } => {
                let block = block_px.max(2) as i32;
                let mut by = top;
                while by < bottom {
                    let cell_h = (by + block).min(bottom) - by;
                    let mut bx = left;
                    while bx < right {
                        let cell_w = (bx + block).min(right) - bx;
                        let mut sum_r = 0u64;
                        let mut sum_g = 0u64;
                        let mut sum_b = 0u64;
                        let mut count = 0u64;
                        for y in by..(by + cell_h) {
                            for x in bx..(bx + cell_w) {
                                let idx = ((y * w + x) * 4) as usize;
                                sum_r += u64::from(out.bytes[idx]);
                                sum_g += u64::from(out.bytes[idx + 1]);
                                sum_b += u64::from(out.bytes[idx + 2]);
                                count += 1;
                            }
                        }
                        let avg_r = (sum_r / count.max(1)) as u8;
                        let avg_g = (sum_g / count.max(1)) as u8;
                        let avg_b = (sum_b / count.max(1)) as u8;
                        for y in by..(by + cell_h) {
                            for x in bx..(bx + cell_w) {
                                let idx = ((y * w + x) * 4) as usize;
                                out.bytes[idx] = avg_r;
                                out.bytes[idx + 1] = avg_g;
                                out.bytes[idx + 2] = avg_b;
                                out.bytes[idx + 3] = 255;
                            }
                        }
                        bx += block;
                    }
                    by += block;
                }
            }
        }
    }

    out
}

pub fn resize_max_long_edge(
    d2d_context: Option<&ID2D1DeviceContext>,
    buf: &RgbaBuffer,
    max_long_edge_px: Option<u32>,
) -> Result<RgbaBuffer, CoreError> {
    let Some(max_edge) = max_long_edge_px.filter(|&v| v > 0) else {
        return Ok(buf.clone());
    };
    let long_edge = buf.width.max(buf.height);
    if long_edge <= max_edge {
        return Ok(buf.clone());
    }
    let scale = max_edge as f64 / long_edge as f64;
    let dst_w = ((buf.width as f64 * scale).round() as u32).max(1);
    let dst_h = ((buf.height as f64 * scale).round() as u32).max(1);
    resize_buffer(d2d_context, buf, dst_w, dst_h)
}

pub fn generate_thumbnail(
    d2d_context: Option<&ID2D1DeviceContext>,
    sanitized_base: &RgbaBuffer,
) -> Result<RgbaBuffer, CoreError> {
    if sanitized_base.width <= THUMB_MAX_WIDTH_PX || sanitized_base.width == 0 {
        return Ok(sanitized_base.clone());
    }
    let scale = THUMB_MAX_WIDTH_PX as f64 / sanitized_base.width as f64;
    let dst_h = ((sanitized_base.height as f64 * scale).round() as u32).max(1);
    resize_buffer(d2d_context, sanitized_base, THUMB_MAX_WIDTH_PX, dst_h)
}

fn resize_buffer(
    d2d_context: Option<&ID2D1DeviceContext>,
    src: &RgbaBuffer,
    dst_w: u32,
    dst_h: u32,
) -> Result<RgbaBuffer, CoreError> {
    if let Some(dc) = d2d_context {
        return resize_with_direct2d(dc, src, dst_w, dst_h);
    }
    Ok(resize_bilinear_cpu(src, dst_w, dst_h))
}

fn resize_with_direct2d(
    dc: &ID2D1DeviceContext,
    src: &RgbaBuffer,
    dst_w: u32,
    dst_h: u32,
) -> Result<RgbaBuffer, CoreError> {
    let bgra = src.to_bgra_opaque();
    let src_props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    };
    let src_bmp = unsafe {
        dc.CreateBitmap(
            D2D_SIZE_U {
                width: src.width,
                height: src.height,
            },
            Some(bgra.as_ptr().cast()),
            src.width * 4,
            &src_props,
        )
        .map_err(|e| CoreError::DeviceLost(format!("CreateBitmap src resize failed: {e:?}")))?
    };

    let target_props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
        ..Default::default()
    };
    let target_bmp: ID2D1Bitmap1 = unsafe {
        dc.CreateBitmap(
            D2D_SIZE_U {
                width: dst_w,
                height: dst_h,
            },
            None,
            0,
            &target_props,
        )
        .map_err(|e| CoreError::DeviceLost(format!("CreateBitmap target resize failed: {e:?}")))?
    };

    let staging_props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        ..Default::default()
    };
    let staging_bmp: ID2D1Bitmap1 = unsafe {
        dc.CreateBitmap(
            D2D_SIZE_U {
                width: dst_w,
                height: dst_h,
            },
            None,
            0,
            &staging_props,
        )
        .map_err(|e| CoreError::DeviceLost(format!("CreateBitmap staging resize failed: {e:?}")))?
    };

    let src_rect = D2D_RECT_F {
        left: 0.0,
        top: 0.0,
        right: src.width as f32,
        bottom: src.height as f32,
    };
    let dst_rect = D2D_RECT_F {
        left: 0.0,
        top: 0.0,
        right: dst_w as f32,
        bottom: dst_h as f32,
    };
    let scale_x = dst_w as f32 / src.width.max(1) as f32;
    let scale_y = dst_h as f32 / src.height.max(1) as f32;

    unsafe {
        dc.SetTarget(&target_bmp);
        dc.SetDpi(96.0, 96.0);
        dc.BeginDraw();
        dc.Clear(None);
        dc.DrawBitmap(
            &src_bmp,
            Some(&dst_rect),
            1.0,
            D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
            Some(&src_rect),
            None,
        );
        // If scale differs drastically or DrawImage wasn't needed, DrawBitmap already uses HighQualityCubic
        let _ = (
            scale_x,
            scale_y,
            D2D_POINT_2F { x: 0.0, y: 0.0 },
            D2D1_COMPOSITE_MODE_SOURCE_OVER,
        );
        dc.EndDraw(None, None)
            .map_err(|e| CoreError::DeviceLost(format!("EndDraw resize failed: {e:?}")))?;
        dc.SetTarget(None);
        staging_bmp
            .CopyFromBitmap(None, &target_bmp, None)
            .map_err(|e| CoreError::DeviceLost(format!("CopyFromBitmap resize failed: {e:?}")))?;
    }

    let mapped = unsafe {
        staging_bmp
            .Map(D2D1_MAP_OPTIONS_READ)
            .map_err(|e| CoreError::DeviceLost(format!("Map resize failed: {e:?}")))?
    };

    let row_bytes = (dst_w * 4) as usize;
    let mut dst_bgra = vec![0u8; row_bytes * dst_h as usize];
    for y in 0..dst_h as usize {
        unsafe {
            let src_row = mapped.bits.add(y * mapped.pitch as usize);
            let dst_row = dst_bgra.as_mut_ptr().add(y * row_bytes);
            std::ptr::copy_nonoverlapping(src_row, dst_row, row_bytes);
        }
    }
    unsafe {
        let _ = staging_bmp.Unmap();
    }

    RgbaBuffer::from_bgra_opaque(dst_w, dst_h, &dst_bgra)
        .ok_or_else(|| CoreError::DeviceLost("invalid resized dimensions".into()))
}

fn resize_bilinear_cpu(src: &RgbaBuffer, dst_w: u32, dst_h: u32) -> RgbaBuffer {
    let mut out = vec![0u8; (dst_w * dst_h * 4) as usize];
    for dy in 0..dst_h {
        let sy_f = (dy as f32 + 0.5) * (src.height as f32 / dst_h as f32) - 0.5;
        let y0 = (sy_f.floor().max(0.0) as u32).min(src.height.saturating_sub(1));
        let y1 = (y0 + 1).min(src.height.saturating_sub(1));
        let fy = (sy_f - y0 as f32).clamp(0.0, 1.0);
        for dx in 0..dst_w {
            let sx_f = (dx as f32 + 0.5) * (src.width as f32 / dst_w as f32) - 0.5;
            let x0 = (sx_f.floor().max(0.0) as u32).min(src.width.saturating_sub(1));
            let x1 = (x0 + 1).min(src.width.saturating_sub(1));
            let fx = (sx_f - x0 as f32).clamp(0.0, 1.0);

            let i00 = ((y0 * src.width + x0) * 4) as usize;
            let i10 = ((y0 * src.width + x1) * 4) as usize;
            let i01 = ((y1 * src.width + x0) * 4) as usize;
            let i11 = ((y1 * src.width + x1) * 4) as usize;

            let dst_idx = ((dy * dst_w + dx) * 4) as usize;
            for c in 0..3 {
                let top = src.bytes[i00 + c] as f32 * (1.0 - fx) + src.bytes[i10 + c] as f32 * fx;
                let bot = src.bytes[i01 + c] as f32 * (1.0 - fx) + src.bytes[i11 + c] as f32 * fx;
                out[dst_idx + c] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
            }
            out[dst_idx + 3] = 255;
        }
    }
    RgbaBuffer {
        width: dst_w,
        height: dst_h,
        bytes: out,
    }
}

pub fn encode_png(rgba: &RgbaBuffer) -> Result<Vec<u8>, CoreError> {
    let mut out = Vec::new();
    {
        let mut encoder = Encoder::new(&mut out, rgba.width, rgba.height);
        encoder.set_color(ColorType::Rgba);
        encoder.set_depth(BitDepth::Eight);
        encoder.set_compression(Compression::Fast);
        let mut writer = encoder
            .write_header()
            .map_err(|e| CoreError::TransientIo(format!("png header write failed: {e}")))?;
        writer
            .write_image_data(&rgba.bytes)
            .map_err(|e| CoreError::TransientIo(format!("png pixel write failed: {e}")))?;
    }
    Ok(out)
}

pub fn decode_png(bytes: &[u8]) -> Result<RgbaBuffer, CoreError> {
    let decoder = Decoder::new(Cursor::new(bytes));
    let mut reader = decoder
        .read_info()
        .map_err(|e| CoreError::InvalidSchema(format!("invalid PNG header: {e}")))?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| CoreError::InvalidSchema(format!("invalid PNG frame: {e}")))?;
    let raw = &buf[..info.buffer_size()];

    let rgba = match info.color_type {
        ColorType::Rgba => raw.to_vec(),
        ColorType::Rgb => {
            let mut v = Vec::with_capacity((info.width * info.height * 4) as usize);
            for c in raw.as_chunks::<3>().0 {
                v.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
            v
        }
        ColorType::Grayscale => {
            let mut v = Vec::with_capacity((info.width * info.height * 4) as usize);
            for &g in raw {
                v.extend_from_slice(&[g, g, g, 255]);
            }
            v
        }
        ColorType::GrayscaleAlpha => {
            let mut v = Vec::with_capacity((info.width * info.height * 4) as usize);
            for ga in raw.as_chunks::<2>().0 {
                v.extend_from_slice(&[ga[0], ga[0], ga[0], ga[1]]);
            }
            v
        }
        ColorType::Indexed => {
            return Err(CoreError::InvalidSchema(
                "indexed PNG unsupported without palette expansion".into(),
            ));
        }
    };

    RgbaBuffer::new_checked(info.width, info.height, rgba)
        .ok_or_else(|| CoreError::InvalidSchema("PNG decoded buffer length mismatch".into()))
}

pub fn encode_dibv5(rgba: &RgbaBuffer) -> Vec<u8> {
    const HEADER_SIZE: u32 = 124;
    const BI_BITFIELDS: u32 = 3;
    const LCS_SRGB: u32 = 0x7352_4742;

    let w = rgba.width;
    let h = rgba.height;
    let image_bytes = (w * h * 4) as usize;
    let mut out = Vec::with_capacity(HEADER_SIZE as usize + image_bytes);

    // BITMAPV5HEADER (124 bytes), bottom-up BGRA32 opaque
    out.extend_from_slice(&HEADER_SIZE.to_le_bytes()); // bV5Size
    out.extend_from_slice(&(w as i32).to_le_bytes()); // bV5Width
    out.extend_from_slice(&(h as i32).to_le_bytes()); // bV5Height (positive = bottom-up)
    out.extend_from_slice(&1u16.to_le_bytes()); // bV5Planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bV5BitCount
    out.extend_from_slice(&BI_BITFIELDS.to_le_bytes()); // bV5Compression
    out.extend_from_slice(&(image_bytes as u32).to_le_bytes()); // bV5SizeImage
    out.extend_from_slice(&0i32.to_le_bytes()); // bV5XPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // bV5YPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5ClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5ClrImportant
    out.extend_from_slice(&0x00FF_0000u32.to_le_bytes()); // bV5RedMask
    out.extend_from_slice(&0x0000_FF00u32.to_le_bytes()); // bV5GreenMask
    out.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // bV5BlueMask
    out.extend_from_slice(&0xFF00_0000u32.to_le_bytes()); // bV5AlphaMask
    out.extend_from_slice(&LCS_SRGB.to_le_bytes()); // bV5CSType
    out.extend_from_slice(&[0u8; 36]); // bV5Endpoints (CIEXYZTRIPLE)
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5GammaRed
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5GammaGreen
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5GammaBlue
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5Intent
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5ProfileData
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5ProfileSize
    out.extend_from_slice(&0u32.to_le_bytes()); // bV5Reserved
    debug_assert_eq!(out.len(), HEADER_SIZE as usize);

    let row_bytes = (w * 4) as usize;
    for y in (0..h as usize).rev() {
        let row = &rgba.bytes[y * row_bytes..(y + 1) * row_bytes];
        for px in row.as_chunks::<4>().0 {
            out.push(px[2]); // B
            out.push(px[1]); // G
            out.push(px[0]); // R
            out.push(255); // A opaque straight
        }
    }

    out
}

pub fn rasterize_document_offscreen(
    dc: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    doc: &Document,
) -> Result<RgbaBuffer, CoreError> {
    let (out_w, out_h) = doc.effective_dimensions();
    let out_w = out_w.max(1);
    let out_h = out_h.max(1);

    let base_bmp = build_base_bitmap(dc, doc, true)?;

    let target_props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
        ..Default::default()
    };
    let target_bmp: ID2D1Bitmap1 = unsafe {
        dc.CreateBitmap(
            D2D_SIZE_U {
                width: out_w,
                height: out_h,
            },
            None,
            0,
            &target_props,
        )
        .map_err(|e| CoreError::DeviceLost(format!("CreateBitmap offscreen target: {e:?}")))?
    };

    let staging_props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
        ..Default::default()
    };
    let staging_bmp: ID2D1Bitmap1 = unsafe {
        dc.CreateBitmap(
            D2D_SIZE_U {
                width: out_w,
                height: out_h,
            },
            None,
            0,
            &staging_props,
        )
        .map_err(|e| CoreError::DeviceLost(format!("CreateBitmap offscreen staging: {e:?}")))?
    };

    let (tx, ty) = match doc.crop_rect {
        Some(c) if !c.is_empty() => (-(c.left as f32), -(c.top as f32)),
        _ => (0.0, 0.0),
    };
    let transform = Matrix3x2::translation(tx, ty);
    let identity = Matrix3x2::identity();

    unsafe {
        dc.SetTarget(&target_bmp);
        dc.SetDpi(96.0, 96.0);
        dc.BeginDraw();
        dc.Clear(None);
        dc.SetTransform(&transform);
        let draw_res = render_document(dc, dwrite, &base_bmp, doc, RenderMode::Export);
        dc.SetTransform(&identity);
        let end_res = dc.EndDraw(None, None);
        dc.SetTarget(None);
        draw_res?;
        end_res.map_err(|e| CoreError::DeviceLost(format!("EndDraw offscreen export: {e:?}")))?;
        staging_bmp
            .CopyFromBitmap(None, &target_bmp, None)
            .map_err(|e| CoreError::DeviceLost(format!("CopyFromBitmap offscreen: {e:?}")))?;
    }

    let mapped = unsafe {
        staging_bmp
            .Map(D2D1_MAP_OPTIONS_READ)
            .map_err(|e| CoreError::DeviceLost(format!("Map offscreen: {e:?}")))?
    };
    let row_bytes = (out_w * 4) as usize;
    let mut bgra = vec![0u8; row_bytes * out_h as usize];
    for y in 0..out_h as usize {
        unsafe {
            let src_row = mapped.bits.add(y * mapped.pitch as usize);
            let dst_row = bgra.as_mut_ptr().add(y * row_bytes);
            std::ptr::copy_nonoverlapping(src_row, dst_row, row_bytes);
        }
    }
    unsafe {
        let _ = staging_bmp.Unmap();
    }

    RgbaBuffer::from_bgra_opaque(out_w, out_h, &bgra)
        .ok_or_else(|| CoreError::DeviceLost("offscreen buffer size mismatch".into()))
}

pub fn rasterize_document_warp(doc: &Document) -> Result<RgbaBuffer, CoreError> {
    let mut dev = RenderDevice::new_warp()?;
    let dc = dev.create_context()?;
    let dwrite = dev
        .dwrite()
        .ok_or_else(|| CoreError::DeviceLost("missing IDWriteFactory".into()))?;
    let res = rasterize_document_offscreen(&dc, dwrite, doc);
    drop(dc);
    dev.teardown();
    res
}

#[derive(Default)]
pub struct OffscreenRenderer {
    device: Option<RenderDevice>,
    dc: Option<ID2D1DeviceContext>,
    using_warp: bool,
    last_used: Option<Instant>,
}

impl OffscreenRenderer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active(&self) -> bool {
        self.device.as_ref().is_some_and(RenderDevice::is_active) && self.dc.is_some()
    }

    pub fn is_using_warp(&self) -> bool {
        self.using_warp
    }

    pub fn backend_name(&self) -> &'static str {
        if !self.is_active() {
            "inactive"
        } else if self.using_warp {
            "warp-d2d"
        } else {
            "gpu-d2d"
        }
    }

    pub fn ensure_ready(&mut self) -> Result<(), CoreError> {
        if !self.is_active() {
            self.teardown();
            let (dev, warp) = match RenderDevice::new_hardware() {
                Ok(dev) => (dev, false),
                Err(err) => {
                    tracing::warn!("hardware D3D11/D2D init failed ({err}), using WARP fallback");
                    (RenderDevice::new_warp()?, true)
                }
            };
            let dc = match dev.create_context() {
                Ok(dc) => dc,
                Err(err) if !warp => {
                    tracing::warn!("hardware D2D context failed ({err}), using WARP fallback");
                    let warp_dev = RenderDevice::new_warp()?;
                    let warp_dc = warp_dev.create_context()?;
                    self.device = Some(warp_dev);
                    self.dc = Some(warp_dc);
                    self.using_warp = true;
                    self.last_used = Some(Instant::now());
                    return Ok(());
                }
                Err(err) => return Err(err),
            };
            self.device = Some(dev);
            self.dc = Some(dc);
            self.using_warp = warp;
        }
        self.last_used = Some(Instant::now());
        Ok(())
    }

    pub fn switch_to_warp(&mut self) -> Result<(), CoreError> {
        self.teardown();
        let dev = RenderDevice::new_warp()?;
        let dc = dev.create_context()?;
        self.device = Some(dev);
        self.dc = Some(dc);
        self.using_warp = true;
        self.last_used = Some(Instant::now());
        Ok(())
    }

    pub fn rasterize_document(&mut self, doc: &Document) -> Result<RgbaBuffer, CoreError> {
        self.ensure_ready()?;
        let res = {
            let dc = self
                .dc
                .as_ref()
                .ok_or_else(|| CoreError::DeviceLost("missing offscreen context".into()))?;
            let dwrite = self
                .device
                .as_ref()
                .and_then(RenderDevice::dwrite)
                .ok_or_else(|| CoreError::DeviceLost("missing IDWriteFactory".into()))?;
            rasterize_document_offscreen(dc, dwrite, doc)
        };
        match res {
            Ok(buf) => {
                self.last_used = Some(Instant::now());
                Ok(buf)
            }
            Err(CoreError::DeviceLost(msg)) if !self.using_warp => {
                tracing::warn!("offscreen GPU rasterize failed ({msg}), retrying on WARP");
                self.switch_to_warp()?;
                let dc = self
                    .dc
                    .as_ref()
                    .ok_or_else(|| CoreError::DeviceLost("missing WARP context".into()))?;
                let dwrite = self
                    .device
                    .as_ref()
                    .and_then(RenderDevice::dwrite)
                    .ok_or_else(|| CoreError::DeviceLost("missing WARP IDWriteFactory".into()))?;
                let buf = rasterize_document_offscreen(dc, dwrite, doc)?;
                self.last_used = Some(Instant::now());
                Ok(buf)
            }
            Err(err) => Err(err),
        }
    }

    pub fn resize_max_long_edge(
        &mut self,
        buf: &RgbaBuffer,
        max_long_edge_px: Option<u32>,
    ) -> Result<RgbaBuffer, CoreError> {
        let Some(max_edge) = max_long_edge_px.filter(|&v| v > 0) else {
            return Ok(buf.clone());
        };
        if buf.width.max(buf.height) <= max_edge {
            return Ok(buf.clone());
        }
        if self.ensure_ready().is_err() {
            return resize_max_long_edge(None, buf, max_long_edge_px);
        }
        match resize_max_long_edge(self.dc.as_ref(), buf, max_long_edge_px) {
            Ok(out) => {
                self.last_used = Some(Instant::now());
                Ok(out)
            }
            Err(CoreError::DeviceLost(msg)) if !self.using_warp => {
                tracing::warn!("offscreen GPU resize failed ({msg}), falling back to WARP");
                if self.switch_to_warp().is_ok() {
                    if let Ok(out) = resize_max_long_edge(self.dc.as_ref(), buf, max_long_edge_px) {
                        self.last_used = Some(Instant::now());
                        return Ok(out);
                    }
                }
                resize_max_long_edge(None, buf, max_long_edge_px)
            }
            Err(_) => resize_max_long_edge(None, buf, max_long_edge_px),
        }
    }

    pub fn generate_thumbnail(
        &mut self,
        sanitized_base: &RgbaBuffer,
    ) -> Result<RgbaBuffer, CoreError> {
        if sanitized_base.width <= THUMB_MAX_WIDTH_PX || sanitized_base.width == 0 {
            return Ok(sanitized_base.clone());
        }
        if self.ensure_ready().is_err() {
            return generate_thumbnail(None, sanitized_base);
        }
        match generate_thumbnail(self.dc.as_ref(), sanitized_base) {
            Ok(out) => {
                self.last_used = Some(Instant::now());
                Ok(out)
            }
            Err(CoreError::DeviceLost(msg)) if !self.using_warp => {
                tracing::warn!("offscreen GPU thumbnail failed ({msg}), falling back to WARP");
                if self.switch_to_warp().is_ok() {
                    if let Ok(out) = generate_thumbnail(self.dc.as_ref(), sanitized_base) {
                        self.last_used = Some(Instant::now());
                        return Ok(out);
                    }
                }
                generate_thumbnail(None, sanitized_base)
            }
            Err(_) => generate_thumbnail(None, sanitized_base),
        }
    }

    pub fn last_used(&self) -> Option<Instant> {
        self.last_used
    }

    pub fn evict_if_idle(&mut self, ttl: Duration) -> bool {
        if let Some(ts) = self.last_used {
            if ts.elapsed() >= ttl && self.is_active() {
                self.teardown();
                return true;
            }
        }
        false
    }

    pub fn teardown(&mut self) {
        self.dc = None;
        if let Some(mut dev) = self.device.take() {
            dev.teardown();
        }
        self.using_warp = false;
        self.last_used = None;
    }
}

impl Drop for OffscreenRenderer {
    fn drop(&mut self) {
        self.teardown();
    }
}
