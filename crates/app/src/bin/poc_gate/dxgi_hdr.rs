use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::core::{Interface, HRESULT};
use windows::Win32::Foundation::{E_ACCESSDENIED, HMODULE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COMPOSITE_MODE_SOURCE_OVER,
    D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    CLSID_D2D1ColorManagement, CLSID_D2D1HdrToneMap, CLSID_D2D1WhiteLevelAdjustment,
    D2D1CreateFactory, ID2D1Bitmap1, ID2D1ColorContext, ID2D1ColorContext1, ID2D1Device,
    ID2D1DeviceContext, ID2D1DeviceContext5, ID2D1Effect, ID2D1Factory1, ID2D1Image,
    D2D1_BITMAP_OPTIONS_CANNOT_DRAW, D2D1_BITMAP_OPTIONS_CPU_READ, D2D1_BITMAP_OPTIONS_NONE,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_BUFFER_PRECISION_16BPC_FLOAT,
    D2D1_COLORMANAGEMENT_PROP_DESTINATION_COLOR_CONTEXT,
    D2D1_COLORMANAGEMENT_PROP_SOURCE_COLOR_CONTEXT, D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
    D2D1_FACTORY_OPTIONS, D2D1_FACTORY_TYPE_MULTI_THREADED, D2D1_HDRTONEMAP_DISPLAY_MODE_SDR,
    D2D1_HDRTONEMAP_PROP_DISPLAY_MODE, D2D1_HDRTONEMAP_PROP_INPUT_MAX_LUMINANCE,
    D2D1_HDRTONEMAP_PROP_OUTPUT_MAX_LUMINANCE, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
    D2D1_MAP_OPTIONS_READ, D2D1_PROPERTY_PRECISION, D2D1_PROPERTY_TYPE_COLOR_CONTEXT,
    D2D1_PROPERTY_TYPE_ENUM, D2D1_PROPERTY_TYPE_FLOAT,
    D2D1_WHITELEVELADJUSTMENT_PROP_INPUT_WHITE_LEVEL,
    D2D1_WHITELEVELADJUSTMENT_PROP_OUTPUT_WHITE_LEVEL,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIDevice, IDXGIDevice3, IDXGIFactory2, IDXGIFactory6,
    IDXGIOutput5, IDXGIOutputDuplication, IDXGIResource, IDXGISurface, DXGI_ERROR_ACCESS_LOST,
    DXGI_ERROR_UNSUPPORTED, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};

use crate::metrics::ResourceTracker;
use crate::topology::MonitorInfo;

#[derive(Debug)]
pub enum CaptureError {
    DxgiUnavailable(HRESULT),
    Win32(windows::core::Error),
}

impl From<windows::core::Error> for CaptureError {
    fn from(value: windows::core::Error) -> Self {
        Self::Win32(value)
    }
}

pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub bgra_bytes: Vec<u8>,
    pub acquire_ms: f64,
    pub tonemap_ms: f64,
    pub source_format: &'static str,
}

#[derive(Debug, Clone)]
pub struct HdrWarpCheckResult {
    pub band_luma: [u8; 4],
    pub tonemap_ms: f64,
    pub passed: bool,
}

pub struct AdapterContext {
    pub d3d_device: ID3D11Device,
    pub d3d_context: ID3D11DeviceContext,
    pub dxgi_factory: IDXGIFactory2,
    pub d2d_device: ID2D1Device,
    pub d2d_context: ID2D1DeviceContext5,
    tracker: Arc<ResourceTracker>,
}

impl AdapterContext {
    pub fn new_for_adapter(
        adapter_index: u32,
        tracker: Arc<ResourceTracker>,
    ) -> windows::core::Result<Self> {
        let factory6: IDXGIFactory6 = unsafe { CreateDXGIFactory1()? };
        let adapter: IDXGIAdapter1 = unsafe { factory6.EnumAdapters1(adapter_index)? };
        let dxgi_factory: IDXGIFactory2 = factory6.cast()?;

        let mut d3d_device = None;
        let mut d3d_context = None;
        unsafe {
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d_device),
                None,
                Some(&mut d3d_context),
            )?;
        }
        let d3d_device = d3d_device.expect("D3D11CreateDevice returned None device");
        let d3d_context = d3d_context.expect("D3D11CreateDevice returned None context");

        build_adapter_context(d3d_device, d3d_context, dxgi_factory, tracker)
    }

    pub fn new_warp(tracker: Arc<ResourceTracker>) -> windows::core::Result<Self> {
        let factory2: IDXGIFactory2 = unsafe { CreateDXGIFactory1()? };
        let mut d3d_device = None;
        let mut d3d_context = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d_device),
                None,
                Some(&mut d3d_context),
            )?;
        }
        let d3d_device = d3d_device.expect("D3D11CreateDevice WARP returned None device");
        let d3d_context = d3d_context.expect("D3D11CreateDevice WARP returned None context");

        build_adapter_context(d3d_device, d3d_context, factory2, tracker)
    }
}

impl Drop for AdapterContext {
    fn drop(&mut self) {
        self.tracker.d2d_devices.fetch_sub(1, Ordering::SeqCst);
        self.tracker.d3d_devices.fetch_sub(1, Ordering::SeqCst);
    }
}

fn build_adapter_context(
    d3d_device: ID3D11Device,
    d3d_context: ID3D11DeviceContext,
    dxgi_factory: IDXGIFactory2,
    tracker: Arc<ResourceTracker>,
) -> windows::core::Result<AdapterContext> {
    if let Ok(multithread) = d3d_device.cast::<ID3D11Multithread>() {
        unsafe {
            let _ = multithread.SetMultithreadProtected(true);
        }
    }

    let dxgi_device: IDXGIDevice = d3d_device.cast()?;
    let d2d_factory: ID2D1Factory1 = unsafe {
        D2D1CreateFactory(
            D2D1_FACTORY_TYPE_MULTI_THREADED,
            Some(&D2D1_FACTORY_OPTIONS::default()),
        )?
    };
    let d2d_device = unsafe { d2d_factory.CreateDevice(&dxgi_device)? };
    let d2d_dc: ID2D1DeviceContext =
        unsafe { d2d_device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)? };
    let d2d_context: ID2D1DeviceContext5 = d2d_dc.cast()?;

    tracker.d3d_devices.fetch_add(1, Ordering::SeqCst);
    tracker.d2d_devices.fetch_add(1, Ordering::SeqCst);

    Ok(AdapterContext {
        d3d_device,
        d3d_context,
        dxgi_factory,
        d2d_device,
        d2d_context,
        tracker,
    })
}

pub struct CapturePool {
    adapters: HashMap<u32, AdapterContext>,
    tracker: Arc<ResourceTracker>,
}

impl CapturePool {
    pub fn new(tracker: Arc<ResourceTracker>) -> Self {
        Self {
            adapters: HashMap::new(),
            tracker,
        }
    }

    pub fn get_or_create_adapter(
        &mut self,
        adapter_index: u32,
    ) -> windows::core::Result<&AdapterContext> {
        if !self.adapters.contains_key(&adapter_index) {
            let ctx = AdapterContext::new_for_adapter(adapter_index, Arc::clone(&self.tracker))?;
            self.adapters.insert(adapter_index, ctx);
        }
        Ok(self
            .adapters
            .get(&adapter_index)
            .expect("adapter inserted above"))
    }

    pub fn capture_monitor(
        &mut self,
        monitor: &MonitorInfo,
    ) -> Result<CapturedFrame, CaptureError> {
        let adapter_index = monitor
            .adapter_index
            .ok_or_else(|| CaptureError::DxgiUnavailable(DXGI_ERROR_UNSUPPORTED))?;
        let output_index = monitor
            .output_index
            .ok_or_else(|| CaptureError::DxgiUnavailable(DXGI_ERROR_UNSUPPORTED))?;

        let _ = self.get_or_create_adapter(adapter_index)?;
        let ctx = self
            .adapters
            .get(&adapter_index)
            .expect("adapter available");

        let acquire_start = Instant::now();
        let texture = acquire_output_texture(ctx, adapter_index, output_index, &self.tracker)?;
        let acquire_ms = acquire_start.elapsed().as_secs_f64() * 1000.0;

        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };

        let (bgra_bytes, tonemap_ms, source_format) = if desc.Format
            == DXGI_FORMAT_R16G16B16A16_FLOAT
        {
            let surface_props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_NONE,
                ..Default::default()
            };
            let zero_copy_bmp = texture
                .cast::<IDXGISurface>()
                .ok()
                .and_then(|surface| unsafe {
                    ctx.d2d_context
                        .CreateBitmapFromDxgiSurface(&surface, Some(&surface_props))
                        .ok()
                });
            let src_bmp = if let Some(bmp) = zero_copy_bmp {
                bmp
            } else {
                let mut hdr_bytes = readback_d3d_texture(
                    &ctx.d3d_device,
                    &ctx.d3d_context,
                    &texture,
                    desc.Width,
                    desc.Height,
                    8,
                )?;
                let cpu_props = D2D1_BITMAP_PROPERTIES1 {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                    ..Default::default()
                };
                let bmp = unsafe {
                    ctx.d2d_context.CreateBitmap(
                        D2D_SIZE_U {
                            width: desc.Width,
                            height: desc.Height,
                        },
                        Some(hdr_bytes.as_ptr().cast()),
                        desc.Width * 8,
                        &cpu_props,
                    )?
                };
                hdr_bytes.clear();
                bmp
            };
            let (sdr_bytes, tm_ms) = run_hdr_tonemap_graph(
                &ctx.d2d_context,
                &src_bmp.cast::<ID2D1Image>()?,
                desc.Width,
                desc.Height,
                monitor.sdr_white_level_raw,
                monitor.max_luminance,
            )?;
            (sdr_bytes, tm_ms, "R16G16B16A16_FLOAT")
        } else {
            let sdr_bytes = readback_d3d_texture(
                &ctx.d3d_device,
                &ctx.d3d_context,
                &texture,
                desc.Width,
                desc.Height,
                4,
            )?;
            (sdr_bytes, 0.0, "B8G8R8A8_UNORM")
        };

        Ok(CapturedFrame {
            width: desc.Width,
            height: desc.Height,
            bgra_bytes,
            acquire_ms,
            tonemap_ms,
            source_format,
        })
    }

    pub fn teardown(&mut self) {
        for ctx in self.adapters.values() {
            unsafe {
                ctx.d3d_context.ClearState();
                ctx.d3d_context.Flush();
            }
            if let Ok(dxgi3) = ctx.d3d_device.cast::<IDXGIDevice3>() {
                unsafe {
                    dxgi3.Trim();
                }
            }
        }
        self.adapters.clear();
    }
}

struct TrackedDuplication {
    dupl: IDXGIOutputDuplication,
    tracker: Arc<ResourceTracker>,
}

impl TrackedDuplication {
    fn new(dupl: IDXGIOutputDuplication, tracker: Arc<ResourceTracker>) -> Self {
        tracker.dxgi_duplications.fetch_add(1, Ordering::SeqCst);
        Self { dupl, tracker }
    }
}

impl Drop for TrackedDuplication {
    fn drop(&mut self) {
        self.tracker
            .dxgi_duplications
            .fetch_sub(1, Ordering::SeqCst);
    }
}

struct FrameReleaseGuard<'a> {
    dupl: &'a IDXGIOutputDuplication,
    acquired: bool,
}

impl<'a> FrameReleaseGuard<'a> {
    fn new(dupl: &'a IDXGIOutputDuplication) -> Self {
        Self {
            dupl,
            acquired: true,
        }
    }
}

impl Drop for FrameReleaseGuard<'_> {
    fn drop(&mut self) {
        if self.acquired {
            unsafe {
                let _ = self.dupl.ReleaseFrame();
            }
        }
    }
}

fn open_duplication(
    ctx: &AdapterContext,
    adapter_index: u32,
    output_index: u32,
    tracker: &Arc<ResourceTracker>,
) -> Result<TrackedDuplication, CaptureError> {
    let factory6: IDXGIFactory6 = ctx.dxgi_factory.cast()?;
    let adapter: IDXGIAdapter1 = unsafe { factory6.EnumAdapters1(adapter_index)? };
    let output = unsafe { adapter.EnumOutputs(output_index)? };
    let output5: IDXGIOutput5 = output.cast().map_err(|e| {
        let code = e.code();
        CaptureError::DxgiUnavailable(code)
    })?;

    let formats = [DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM];
    let dupl = unsafe {
        output5
            .DuplicateOutput1(&ctx.d3d_device, 0, &formats)
            .map_err(|e| {
                let code = e.code();
                if code == DXGI_ERROR_UNSUPPORTED || code == E_ACCESSDENIED {
                    CaptureError::DxgiUnavailable(code)
                } else {
                    CaptureError::Win32(e)
                }
            })?
    };

    Ok(TrackedDuplication::new(dupl, Arc::clone(tracker)))
}

fn acquire_output_texture(
    ctx: &AdapterContext,
    adapter_index: u32,
    output_index: u32,
    tracker: &Arc<ResourceTracker>,
) -> Result<ID3D11Texture2D, CaptureError> {
    let mut tracked_dupl = open_duplication(ctx, adapter_index, output_index, tracker)?;
    let mut recreated = false;

    for attempt in 0..4 {
        let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut desktop_resource: Option<IDXGIResource> = None;
        let res = unsafe {
            tracked_dupl
                .dupl
                .AcquireNextFrame(50, &mut frame_info, &mut desktop_resource)
        };

        match res {
            Ok(()) => {
                let _guard = FrameReleaseGuard::new(&tracked_dupl.dupl);
                if frame_info.LastPresentTime == 0
                    && frame_info.AccumulatedFrames == 0
                    && attempt < 3
                {
                    continue;
                }
                let resource = desktop_resource
                    .ok_or_else(|| CaptureError::DxgiUnavailable(DXGI_ERROR_UNSUPPORTED))?;
                let src_tex: ID3D11Texture2D = resource.cast()?;
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                unsafe { src_tex.GetDesc(&mut desc) };
                desc.Usage = D3D11_USAGE_DEFAULT;
                desc.BindFlags = D3D11_BIND_SHADER_RESOURCE.0 as u32;
                desc.CPUAccessFlags = 0;
                desc.MiscFlags = 0;

                let mut copy_tex = None;
                unsafe {
                    ctx.d3d_device
                        .CreateTexture2D(&desc, None, Some(&mut copy_tex))?;
                }
                let copy_tex = copy_tex.expect("CreateTexture2D returned None");
                unsafe {
                    ctx.d3d_context.CopyResource(&copy_tex, &src_tex);
                }
                return Ok(copy_tex);
            }
            Err(err) if err.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                if attempt < 3 {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                }
                return Err(CaptureError::Win32(err));
            }
            Err(err) if err.code() == DXGI_ERROR_ACCESS_LOST && !recreated => {
                recreated = true;
                drop(tracked_dupl);
                tracked_dupl = open_duplication(ctx, adapter_index, output_index, tracker)?;
            }
            Err(err) => return Err(CaptureError::Win32(err)),
        }
    }

    Err(CaptureError::DxgiUnavailable(DXGI_ERROR_WAIT_TIMEOUT))
}

fn readback_d3d_texture(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    src: &ID3D11Texture2D,
    width: u32,
    height: u32,
    bytes_per_pixel: u32,
) -> windows::core::Result<Vec<u8>> {
    let mut src_desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { src.GetDesc(&mut src_desc) };

    let staging_desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: src_desc.Format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };

    let mut staging = None;
    unsafe {
        device.CreateTexture2D(&staging_desc, None, Some(&mut staging))?;
    }
    let staging = staging.expect("CreateTexture2D staging returned None");
    unsafe {
        context.CopyResource(&staging, src);
    }

    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe {
        context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
    }

    let row_bytes = (width * bytes_per_pixel) as usize;
    let mut out = vec![0u8; row_bytes * height as usize];
    for y in 0..height as usize {
        unsafe {
            let src_row = mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize);
            let dst_row = out.as_mut_ptr().add(y * row_bytes);
            std::ptr::copy_nonoverlapping(src_row, dst_row, row_bytes);
        }
    }

    unsafe {
        context.Unmap(&staging, 0);
    }

    Ok(out)
}

pub fn run_hdr_tonemap_graph(
    d2d_context: &ID2D1DeviceContext5,
    source_image: &ID2D1Image,
    width: u32,
    height: u32,
    sdr_white_level_raw: u32,
    max_luminance: f32,
) -> windows::core::Result<(Vec<u8>, f64)> {
    let start = Instant::now();
    let dc: ID2D1DeviceContext = d2d_context.cast()?;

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
            .map_err(|e| {
                tracing::error!("HDR step CreateEffect WhiteLevel failed: {e:?}");
                e
            })?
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
            .map_err(|e| {
                tracing::error!("HDR step WhiteLevel INPUT failed: {e:?}");
                e
            })?;
        white_adj
            .SetValue(
                D2D1_WHITELEVELADJUSTMENT_PROP_OUTPUT_WHITE_LEVEL.0 as u32,
                D2D1_PROPERTY_TYPE_FLOAT,
                &output_white_nits.to_ne_bytes(),
            )
            .map_err(|e| {
                tracing::error!("HDR step WhiteLevel OUTPUT failed: {e:?}");
                e
            })?;
    }

    // 2. HdrToneMap
    let white_out: ID2D1Image = unsafe { white_adj.GetOutput()? };
    let tonemap: ID2D1Effect = unsafe {
        dc.CreateEffect(&CLSID_D2D1HdrToneMap).map_err(|e| {
            tracing::error!("HDR step CreateEffect HdrToneMap failed: {e:?}");
            e
        })?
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
            .map_err(|e| {
                tracing::error!("HDR step HdrToneMap INPUT_MAX failed: {e:?}");
                e
            })?;
        tonemap
            .SetValue(
                D2D1_HDRTONEMAP_PROP_OUTPUT_MAX_LUMINANCE.0 as u32,
                D2D1_PROPERTY_TYPE_FLOAT,
                &80.0f32.to_ne_bytes(),
            )
            .map_err(|e| {
                tracing::error!("HDR step HdrToneMap OUTPUT_MAX failed: {e:?}");
                e
            })?;
        tonemap
            .SetValue(
                D2D1_HDRTONEMAP_PROP_DISPLAY_MODE.0 as u32,
                D2D1_PROPERTY_TYPE_ENUM,
                &(D2D1_HDRTONEMAP_DISPLAY_MODE_SDR.0 as u32).to_ne_bytes(),
            )
            .map_err(|e| {
                tracing::error!("HDR step HdrToneMap DISPLAY_MODE failed: {e:?}");
                e
            })?;
    }

    // 3. ColorManagement (scRGB G10 P709 -> sRGB G22 P709)
    let src_cc: ID2D1ColorContext1 = unsafe {
        d2d_context
            .CreateColorContextFromDxgiColorSpace(DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709)
            .map_err(|e| {
                tracing::error!("HDR step src ColorContext failed: {e:?}");
                e
            })?
    };
    let dst_cc: ID2D1ColorContext1 = unsafe {
        d2d_context
            .CreateColorContextFromDxgiColorSpace(DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709)
            .map_err(|e| {
                tracing::error!("HDR step dst ColorContext failed: {e:?}");
                e
            })?
    };

    let tonemap_out: ID2D1Image = unsafe { tonemap.GetOutput()? };
    let color_mgmt: ID2D1Effect = unsafe { dc.CreateEffect(&CLSID_D2D1ColorManagement)? };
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
            &src_cc.cast::<ID2D1ColorContext>()?,
        )
        .map_err(|e| {
            tracing::error!("HDR step set src ColorContext failed: {e:?}");
            e
        })?;
        set_effect_color_context(
            &color_mgmt,
            D2D1_COLORMANAGEMENT_PROP_DESTINATION_COLOR_CONTEXT.0 as u32,
            &dst_cc.cast::<ID2D1ColorContext>()?,
        )
        .map_err(|e| {
            tracing::error!("HDR step set dst ColorContext failed: {e:?}");
            e
        })?;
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
    let target_bmp: ID2D1Bitmap1 =
        unsafe { dc.CreateBitmap(D2D_SIZE_U { width, height }, None, 0, &target_props)? };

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
    let staging_bmp: ID2D1Bitmap1 =
        unsafe { dc.CreateBitmap(D2D_SIZE_U { width, height }, None, 0, &staging_props)? };

    let out_image: ID2D1Image = unsafe { color_mgmt.GetOutput()? };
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
        dc.EndDraw(None, None).map_err(|e| {
            tracing::error!("HDR step EndDraw failed: {e:?}");
            e
        })?;
        dc.SetTarget(None);
        staging_bmp.CopyFromBitmap(None, &target_bmp, None)?;
    }

    let mapped = unsafe { staging_bmp.Map(D2D1_MAP_OPTIONS_READ)? };
    let row_bytes = (width * 4) as usize;
    let mut out = vec![0u8; row_bytes * height as usize];
    for y in 0..height as usize {
        unsafe {
            let src_row = mapped.bits.add(y * mapped.pitch as usize);
            let dst_row = out.as_mut_ptr().add(y * row_bytes);
            std::ptr::copy_nonoverlapping(src_row, dst_row, row_bytes);
        }
    }
    unsafe { staging_bmp.Unmap()? };

    Ok((out, start.elapsed().as_secs_f64() * 1000.0))
}

unsafe fn set_effect_color_context(
    effect: &ID2D1Effect,
    index: u32,
    ctx: &ID2D1ColorContext,
) -> windows::core::Result<()> {
    let raw: *mut c_void = ctx.as_raw();
    let ptr_bytes = std::slice::from_raw_parts(
        (&raw as *const *mut c_void).cast::<u8>(),
        size_of::<*mut c_void>(),
    );
    effect.SetValue(index, D2D1_PROPERTY_TYPE_COLOR_CONTEXT, ptr_bytes)
}

pub fn verify_hdr_tonemap_warp(
    tracker: Arc<ResourceTracker>,
) -> windows::core::Result<HdrWarpCheckResult> {
    let warp = AdapterContext::new_warp(tracker)?;
    let width = 128u32;
    let height = 32u32;
    let bands = [0.0f32, 1.0f32, 4.0f32, 10.0f32];
    let mut fp16_bytes = Vec::with_capacity((width * height * 8) as usize);

    for _y in 0..height {
        for x in 0..width {
            let band_idx = ((x * 4) / width) as usize;
            let val = f32_to_f16(bands[band_idx]).to_le_bytes();
            let one = f32_to_f16(1.0).to_le_bytes();
            // RGBA FP16 neutral gray at increasing scRGB luminance
            fp16_bytes.extend_from_slice(&val);
            fp16_bytes.extend_from_slice(&val);
            fp16_bytes.extend_from_slice(&val);
            fp16_bytes.extend_from_slice(&one);
        }
    }

    let src_props = D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    };
    let src_bmp = unsafe {
        warp.d2d_context.CreateBitmap(
            D2D_SIZE_U { width, height },
            Some(fp16_bytes.as_ptr().cast()),
            width * 8,
            &src_props,
        )?
    };
    let (sdr_bgra, tonemap_ms) = run_hdr_tonemap_graph(
        &warp.d2d_context,
        &src_bmp.cast::<ID2D1Image>()?,
        width,
        height,
        3000,
        1000.0,
    )?;

    let sample_y = height as usize / 2;
    let sample_xs = [16usize, 48usize, 80usize, 112usize];
    let mut band_luma = [0u8; 4];
    for (idx, &sx) in sample_xs.iter().enumerate() {
        let offset = (sample_y * width as usize + sx) * 4;
        // Neutral gray BGRA -> R channel at +2
        band_luma[idx] = sdr_bgra[offset + 2];
    }

    let passed =
        band_luma[0] < band_luma[1] && band_luma[1] < band_luma[2] && band_luma[2] < band_luma[3];

    drop(src_bmp);
    drop(warp);

    Ok(HdrWarpCheckResult {
        band_luma,
        tonemap_ms,
        passed,
    })
}

pub fn build_synthetic_bgra(width: u32, height: u32) -> Vec<u8> {
    let mut buf = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let idx = ((y * width + x) * 4) as usize;
            let checker = ((x / 32) + (y / 32)) % 2 == 0;
            let base = if checker { 32u8 } else { 44u8 };
            buf[idx] = base.saturating_add(((x * 20) / width.max(1)) as u8);
            buf[idx + 1] = base.saturating_add(((y * 20) / height.max(1)) as u8);
            buf[idx + 2] = base;
            buf[idx + 3] = 255;
        }
    }
    buf
}

fn f32_to_f16(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x007f_ffff;

    if exp == 255 {
        return if mant == 0 {
            sign | 0x7c00
        } else {
            sign | 0x7e00
        };
    }

    let half_exp = exp - 127 + 15;
    if half_exp >= 31 {
        return sign | 0x7c00;
    }
    if half_exp <= 0 {
        if half_exp < -10 {
            return sign;
        }
        let m = (mant | 0x0080_0000) >> (1 - half_exp + 13);
        return sign | (m as u16);
    }

    sign | ((half_exp as u16) << 10) | ((mant >> 13) as u16)
}

#[allow(dead_code)]
fn _keep_alpha_ignore_used() -> i32 {
    D2D1_ALPHA_MODE_IGNORE.0
}
