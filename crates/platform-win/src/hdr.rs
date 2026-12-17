use std::ffi::c_void;
use std::mem::size_of;
use std::sync::Arc;
use std::time::Instant;

use snip_core::document::RgbaBuffer;
use snip_core::geometry::StitchPlan;
use snip_core::ports::{CoreError, MonitorFrame};
use windows::core::Interface;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COMPOSITE_MODE_SOURCE_OVER, D2D1_PIXEL_FORMAT,
    D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    CLSID_D2D1ColorManagement, CLSID_D2D1HdrToneMap, CLSID_D2D1WhiteLevelAdjustment, ID2D1Bitmap1,
    ID2D1ColorContext, ID2D1ColorContext1, ID2D1DeviceContext, ID2D1DeviceContext5, ID2D1Effect,
    ID2D1Image, D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ,
    D2D1_BITMAP_OPTIONS_NONE, D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1,
    D2D1_BUFFER_PRECISION_16BPC_FLOAT, D2D1_COLORMANAGEMENT_PROP_DESTINATION_COLOR_CONTEXT,
    D2D1_COLORMANAGEMENT_PROP_SOURCE_COLOR_CONTEXT, D2D1_HDRTONEMAP_DISPLAY_MODE_SDR,
    D2D1_HDRTONEMAP_PROP_DISPLAY_MODE, D2D1_HDRTONEMAP_PROP_INPUT_MAX_LUMINANCE,
    D2D1_HDRTONEMAP_PROP_OUTPUT_MAX_LUMINANCE, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
    D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, D2D1_MAP_OPTIONS_READ, D2D1_PROPERTY_PRECISION,
    D2D1_PROPERTY_TYPE_COLOR_CONTEXT, D2D1_PROPERTY_TYPE_ENUM, D2D1_PROPERTY_TYPE_FLOAT,
    D2D1_WHITELEVELADJUSTMENT_PROP_INPUT_WHITE_LEVEL,
    D2D1_WHITELEVELADJUSTMENT_PROP_OUTPUT_WHITE_LEVEL,
};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT,
};
use windows::Win32::Graphics::Dxgi::IDXGISurface;

pub fn run_hdr_tonemap_graph(
    d2d_context: &ID2D1DeviceContext5,
    source_image: &ID2D1Image,
    width: u32,
    height: u32,
    sdr_white_level_raw: u32,
    max_luminance: f32,
) -> Result<(Vec<u8>, f64), CoreError> {
    let start = Instant::now();
    let dc: ID2D1DeviceContext = d2d_context
        .cast()
        .map_err(|e| CoreError::DeviceLost(format!("cast ID2D1DeviceContext failed: {e:?}")))?;

    let input_white_nits = 80.0f32;
    let output_white_nits = ((sdr_white_level_raw.max(1000) as f32) / 1000.0) * 80.0;
    let max_lum = if max_luminance > 80.0 {
        max_luminance
    } else {
        1000.0
    };

    let fp16_supported =
        unsafe { dc.IsBufferPrecisionSupported(D2D1_BUFFER_PRECISION_16BPC_FLOAT) }.as_bool();
    let precision_bytes = (D2D1_BUFFER_PRECISION_16BPC_FLOAT.0 as u32).to_ne_bytes();

    // 1. WhiteLevelAdjustment
    let white_adj: ID2D1Effect = unsafe {
        dc.CreateEffect(&CLSID_D2D1WhiteLevelAdjustment)
            .map_err(|e| CoreError::DeviceLost(format!("WhiteLevelAdjustment failed: {e:?}")))?
    };
    unsafe {
        white_adj.SetInput(0, Some(source_image), true);
        if fp16_supported {
            let _ = white_adj.SetValue(
                D2D1_PROPERTY_PRECISION.0 as u32,
                D2D1_PROPERTY_TYPE_ENUM,
                &precision_bytes,
            );
        }
        white_adj
            .SetValue(
                D2D1_WHITELEVELADJUSTMENT_PROP_INPUT_WHITE_LEVEL.0 as u32,
                D2D1_PROPERTY_TYPE_FLOAT,
                &input_white_nits.to_ne_bytes(),
            )
            .map_err(|e| CoreError::DeviceLost(format!("WhiteLevel INPUT failed: {e:?}")))?;
        white_adj
            .SetValue(
                D2D1_WHITELEVELADJUSTMENT_PROP_OUTPUT_WHITE_LEVEL.0 as u32,
                D2D1_PROPERTY_TYPE_FLOAT,
                &output_white_nits.to_ne_bytes(),
            )
            .map_err(|e| CoreError::DeviceLost(format!("WhiteLevel OUTPUT failed: {e:?}")))?;
    }

    // 2. HdrToneMap
    let white_out: ID2D1Image = unsafe {
        white_adj
            .GetOutput()
            .map_err(|e| CoreError::DeviceLost(format!("WhiteLevel GetOutput failed: {e:?}")))?
    };
    let tonemap: ID2D1Effect = unsafe {
        dc.CreateEffect(&CLSID_D2D1HdrToneMap)
            .map_err(|e| CoreError::DeviceLost(format!("HdrToneMap failed: {e:?}")))?
    };
    unsafe {
        tonemap.SetInput(0, Some(&white_out), true);
        if fp16_supported {
            let _ = tonemap.SetValue(
                D2D1_PROPERTY_PRECISION.0 as u32,
                D2D1_PROPERTY_TYPE_ENUM,
                &precision_bytes,
            );
        }
        tonemap
            .SetValue(
                D2D1_HDRTONEMAP_PROP_INPUT_MAX_LUMINANCE.0 as u32,
                D2D1_PROPERTY_TYPE_FLOAT,
                &max_lum.to_ne_bytes(),
            )
            .map_err(|e| CoreError::DeviceLost(format!("HdrToneMap INPUT_MAX failed: {e:?}")))?;
        tonemap
            .SetValue(
                D2D1_HDRTONEMAP_PROP_OUTPUT_MAX_LUMINANCE.0 as u32,
                D2D1_PROPERTY_TYPE_FLOAT,
                &80.0f32.to_ne_bytes(),
            )
            .map_err(|e| CoreError::DeviceLost(format!("HdrToneMap OUTPUT_MAX failed: {e:?}")))?;
        tonemap
            .SetValue(
                D2D1_HDRTONEMAP_PROP_DISPLAY_MODE.0 as u32,
                D2D1_PROPERTY_TYPE_ENUM,
                &(D2D1_HDRTONEMAP_DISPLAY_MODE_SDR.0 as u32).to_ne_bytes(),
            )
            .map_err(|e| CoreError::DeviceLost(format!("HdrToneMap DISPLAY_MODE failed: {e:?}")))?;
    }

    // 3. ColorManagement (scRGB G10 P709 -> sRGB G22 P709)
    let src_cc: ID2D1ColorContext1 = unsafe {
        d2d_context
            .CreateColorContextFromDxgiColorSpace(DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709)
            .map_err(|e| CoreError::DeviceLost(format!("src ColorContext failed: {e:?}")))?
    };
    let dst_cc: ID2D1ColorContext1 = unsafe {
        d2d_context
            .CreateColorContextFromDxgiColorSpace(DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709)
            .map_err(|e| CoreError::DeviceLost(format!("dst ColorContext failed: {e:?}")))?
    };

    let tonemap_out: ID2D1Image = unsafe {
        tonemap
            .GetOutput()
            .map_err(|e| CoreError::DeviceLost(format!("HdrToneMap GetOutput failed: {e:?}")))?
    };
    let color_mgmt: ID2D1Effect = unsafe {
        dc.CreateEffect(&CLSID_D2D1ColorManagement)
            .map_err(|e| CoreError::DeviceLost(format!("ColorManagement failed: {e:?}")))?
    };
    unsafe {
        color_mgmt.SetInput(0, Some(&tonemap_out), true);
        if fp16_supported {
            let _ = color_mgmt.SetValue(
                D2D1_PROPERTY_PRECISION.0 as u32,
                D2D1_PROPERTY_TYPE_ENUM,
                &precision_bytes,
            );
        }
        set_effect_color_context(
            &color_mgmt,
            D2D1_COLORMANAGEMENT_PROP_SOURCE_COLOR_CONTEXT.0 as u32,
            &src_cc
                .cast::<ID2D1ColorContext>()
                .map_err(|e| CoreError::DeviceLost(format!("cast ColorContext: {e:?}")))?,
        )?;
        set_effect_color_context(
            &color_mgmt,
            D2D1_COLORMANAGEMENT_PROP_DESTINATION_COLOR_CONTEXT.0 as u32,
            &dst_cc
                .cast::<ID2D1ColorContext>()
                .map_err(|e| CoreError::DeviceLost(format!("cast ColorContext: {e:?}")))?,
        )?;
    }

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
        dc.CreateBitmap(D2D_SIZE_U { width, height }, None, 0, &target_props)
            .map_err(|e| CoreError::DeviceLost(format!("CreateBitmap target failed: {e:?}")))?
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
        dc.CreateBitmap(D2D_SIZE_U { width, height }, None, 0, &staging_props)
            .map_err(|e| CoreError::DeviceLost(format!("CreateBitmap staging failed: {e:?}")))?
    };

    let out_image: ID2D1Image = unsafe {
        color_mgmt
            .GetOutput()
            .map_err(|e| CoreError::DeviceLost(format!("ColorManagement GetOutput: {e:?}")))?
    };
    unsafe {
        dc.SetTarget(&target_bmp);
        dc.BeginDraw();
        dc.Clear(None);
        dc.DrawImage(
            &out_image,
            Some(&D2D_POINT_2F { x: 0.0, y: 0.0 }),
            Some(&D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: width as f32,
                bottom: height as f32,
            }),
            D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
            D2D1_COMPOSITE_MODE_SOURCE_OVER,
        );
        dc.EndDraw(None, None)
            .map_err(|e| CoreError::DeviceLost(format!("HDR EndDraw failed: {e:?}")))?;
        dc.SetTarget(None);
        staging_bmp
            .CopyFromBitmap(None, &target_bmp, None)
            .map_err(|e| CoreError::DeviceLost(format!("CopyFromBitmap failed: {e:?}")))?;
    }

    let mapped = unsafe {
        staging_bmp
            .Map(D2D1_MAP_OPTIONS_READ)
            .map_err(|e| CoreError::DeviceLost(format!("Map staging failed: {e:?}")))?
    };
    let row_bytes = (width * 4) as usize;
    let mut out = vec![0u8; row_bytes * height as usize];
    for y in 0..height as usize {
        unsafe {
            let src_row = mapped.bits.add(y * mapped.pitch as usize);
            let dst_row = out.as_mut_ptr().add(y * row_bytes);
            std::ptr::copy_nonoverlapping(src_row, dst_row, row_bytes);
        }
    }
    unsafe {
        let _ = staging_bmp.Unmap();
    }

    Ok((out, start.elapsed().as_secs_f64() * 1000.0))
}

pub fn tonemap_dxgi_texture(
    d2d_context: &ID2D1DeviceContext5,
    tex: &ID3D11Texture2D,
    width: u32,
    height: u32,
    sdr_white_level_raw: u32,
    max_luminance: f32,
) -> Result<(Vec<u8>, f64), CoreError> {
    let surface: IDXGISurface = tex
        .cast()
        .map_err(|e| CoreError::DeviceLost(format!("cast IDXGISurface failed: {e:?}")))?;
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
        ..Default::default()
    };
    let src_bmp = unsafe {
        d2d_context
            .CreateBitmapFromDxgiSurface(&surface, Some(&props))
            .map_err(|e| CoreError::DeviceLost(format!("CreateBitmapFromDxgiSurface: {e:?}")))?
    };
    let src_img: ID2D1Image = src_bmp
        .cast()
        .map_err(|e| CoreError::DeviceLost(format!("cast ID2D1Image failed: {e:?}")))?;
    run_hdr_tonemap_graph(
        d2d_context,
        &src_img,
        width,
        height,
        sdr_white_level_raw,
        max_luminance,
    )
}

pub fn tonemap_fp16_buffer(
    d2d_context: &ID2D1DeviceContext5,
    fp16_bytes: &[u8],
    width: u32,
    height: u32,
    sdr_white_level_raw: u32,
    max_luminance: f32,
) -> Result<(Vec<u8>, f64), CoreError> {
    let props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    };
    let src_bmp = unsafe {
        d2d_context
            .CreateBitmap(
                D2D_SIZE_U { width, height },
                Some(fp16_bytes.as_ptr().cast()),
                width * 8,
                &props,
            )
            .map_err(|e| CoreError::DeviceLost(format!("CreateBitmap FP16 failed: {e:?}")))?
    };
    let src_img: ID2D1Image = src_bmp
        .cast()
        .map_err(|e| CoreError::DeviceLost(format!("cast ID2D1Image failed: {e:?}")))?;
    run_hdr_tonemap_graph(
        d2d_context,
        &src_img,
        width,
        height,
        sdr_white_level_raw,
        max_luminance,
    )
}

pub fn stitch_plan_gpu(
    d2d_context: &ID2D1DeviceContext,
    plan: &StitchPlan,
    frames: &[MonitorFrame],
) -> Result<Arc<RgbaBuffer>, CoreError> {
    // Fast 1:1 physical copy when cropping within a single monitor
    if plan.segments.len() == 1 && !plan.segments[0].needs_resample {
        let seg = &plan.segments[0];
        let frame = frames
            .iter()
            .find(|f| f.monitor_id == seg.monitor_id)
            .ok_or_else(|| {
                CoreError::CaptureUnsupported("missing monitor frame for stitch".into())
            })?;
        let src_w = seg.src_rect_local_px.width() as usize;
        let src_h = seg.src_rect_local_px.height() as usize;
        let src_x = seg.src_rect_local_px.left.max(0) as usize;
        let src_y = seg.src_rect_local_px.top.max(0) as usize;
        let mut rgba = vec![0u8; src_w * src_h * 4];
        let full_stride = (frame.width * 4) as usize;
        for row in 0..src_h {
            let sy = src_y + row;
            if sy >= frame.height as usize {
                break;
            }
            for col in 0..src_w {
                let sx = src_x + col;
                if sx >= frame.width as usize {
                    break;
                }
                let si = sy * full_stride + sx * 4;
                let di = (row * src_w + col) * 4;
                rgba[di] = frame.bgra_bytes[si + 2];
                rgba[di + 1] = frame.bgra_bytes[si + 1];
                rgba[di + 2] = frame.bgra_bytes[si];
                rgba[di + 3] = 255;
            }
        }
        return Ok(Arc::new(RgbaBuffer {
            width: src_w as u32,
            height: src_h as u32,
            bytes: rgba,
        }));
    }

    let w = plan.target_width_px.max(1);
    let h = plan.target_height_px.max(1);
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
        d2d_context
            .CreateBitmap(
                D2D_SIZE_U {
                    width: w,
                    height: h,
                },
                None,
                0,
                &target_props,
            )
            .map_err(|e| CoreError::DeviceLost(format!("stitch target bitmap failed: {e:?}")))?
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
        d2d_context
            .CreateBitmap(
                D2D_SIZE_U {
                    width: w,
                    height: h,
                },
                None,
                0,
                &staging_props,
            )
            .map_err(|e| CoreError::DeviceLost(format!("stitch staging bitmap failed: {e:?}")))?
    };

    let mut segment_bitmaps = Vec::with_capacity(plan.segments.len());
    for seg in &plan.segments {
        let frame = frames
            .iter()
            .find(|f| f.monitor_id == seg.monitor_id)
            .ok_or_else(|| {
                CoreError::CaptureUnsupported("missing monitor frame for stitch".into())
            })?;
        let bmp_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let src_bmp = unsafe {
            d2d_context
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: frame.width,
                        height: frame.height,
                    },
                    Some(frame.bgra_bytes.as_ptr().cast()),
                    frame.width * 4,
                    &bmp_props,
                )
                .map_err(|e| CoreError::DeviceLost(format!("stitch src bitmap failed: {e:?}")))?
        };
        segment_bitmaps.push((seg, src_bmp));
    }

    unsafe {
        d2d_context.SetTarget(&target_bmp);
        d2d_context.SetDpi(96.0, 96.0);
        d2d_context.BeginDraw();
        d2d_context.Clear(None);
        for (seg, src_bmp) in &segment_bitmaps {
            let src_rect = D2D_RECT_F {
                left: seg.src_rect_local_px.left as f32,
                top: seg.src_rect_local_px.top as f32,
                right: seg.src_rect_local_px.right as f32,
                bottom: seg.src_rect_local_px.bottom as f32,
            };
            let dst_rect = D2D_RECT_F {
                left: seg.dst_rect_px.left as f32,
                top: seg.dst_rect_px.top as f32,
                right: seg.dst_rect_px.right as f32,
                bottom: seg.dst_rect_px.bottom as f32,
            };
            let interp = if seg.needs_resample {
                D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC
            } else {
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR
            };
            d2d_context.DrawBitmap(src_bmp, Some(&dst_rect), 1.0, interp, Some(&src_rect), None);
        }
        d2d_context
            .EndDraw(None, None)
            .map_err(|e| CoreError::DeviceLost(format!("stitch EndDraw failed: {e:?}")))?;
        d2d_context.SetTarget(None);
        staging_bmp
            .CopyFromBitmap(None, &target_bmp, None)
            .map_err(|e| CoreError::DeviceLost(format!("stitch CopyFromBitmap failed: {e:?}")))?;
    }

    let mapped = unsafe {
        staging_bmp
            .Map(D2D1_MAP_OPTIONS_READ)
            .map_err(|e| CoreError::DeviceLost(format!("stitch Map failed: {e:?}")))?
    };
    let row_bytes = (w * 4) as usize;
    let mut bgra = vec![0u8; row_bytes * h as usize];
    for y in 0..h as usize {
        unsafe {
            let src_row = mapped.bits.add(y * mapped.pitch as usize);
            let dst_row = bgra.as_mut_ptr().add(y * row_bytes);
            std::ptr::copy_nonoverlapping(src_row, dst_row, row_bytes);
        }
    }
    unsafe {
        let _ = staging_bmp.Unmap();
    }

    RgbaBuffer::from_bgra_opaque(w, h, &bgra)
        .map(Arc::new)
        .ok_or_else(|| CoreError::DeviceLost("stitch buffer length mismatch".into()))
}

unsafe fn set_effect_color_context(
    effect: &ID2D1Effect,
    index: u32,
    ctx: &ID2D1ColorContext,
) -> Result<(), CoreError> {
    let raw: *mut c_void = ctx.as_raw();
    let ptr_bytes = std::slice::from_raw_parts(
        (&raw as *const *mut c_void).cast::<u8>(),
        size_of::<*mut c_void>(),
    );
    effect
        .SetValue(index, D2D1_PROPERTY_TYPE_COLOR_CONTEXT, ptr_bytes)
        .map_err(|e| CoreError::DeviceLost(format!("SetValue ColorContext failed: {e:?}")))
}
