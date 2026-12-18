use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use snip_core::document::RgbaBuffer;
use snip_core::geometry::{MonitorDescriptor, StitchPlan};
use snip_core::ports::{CapturePort, CoreError, DesktopSnapshot, MonitorFrame};
use windows::core::Interface;
use windows::Win32::Foundation::{E_ACCESSDENIED, HMODULE};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Device, ID2D1DeviceContext, ID2D1DeviceContext5, ID2D1Factory1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_FACTORY_OPTIONS, D2D1_FACTORY_TYPE_MULTI_THREADED,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIDevice, IDXGIDevice3, IDXGIFactory2, IDXGIFactory6,
    IDXGIOutput5, IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_ACCESS_LOST,
    DXGI_ERROR_UNSUPPORTED, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};

use crate::hdr::{stitch_plan_gpu, tonemap_dxgi_texture, tonemap_fp16_buffer};
use crate::topology::DisplayTopologyCache;

pub struct AdapterBundle {
    pub d3d_device: ID3D11Device,
    pub d3d_context: ID3D11DeviceContext,
    pub dxgi_factory: IDXGIFactory2,
    pub d2d_device: ID2D1Device,
    pub d2d_context: ID2D1DeviceContext5,
}

impl AdapterBundle {
    pub fn new_for_adapter(adapter_index: u32) -> Result<Self, CoreError> {
        let factory6: IDXGIFactory6 = unsafe {
            CreateDXGIFactory1()
                .map_err(|e| CoreError::DeviceLost(format!("CreateDXGIFactory1: {e:?}")))?
        };
        let adapter: IDXGIAdapter1 = unsafe {
            factory6.EnumAdapters1(adapter_index).map_err(|e| {
                CoreError::DeviceLost(format!("EnumAdapters1({adapter_index}): {e:?}"))
            })?
        };
        let dxgi_factory: IDXGIFactory2 = factory6
            .cast()
            .map_err(|e| CoreError::DeviceLost(format!("cast IDXGIFactory2: {e:?}")))?;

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
            )
            .map_err(|e| CoreError::DeviceLost(format!("D3D11CreateDevice: {e:?}")))?;
        }
        Self::build(
            d3d_device.ok_or_else(|| CoreError::DeviceLost("missing D3D11 device".into()))?,
            d3d_context.ok_or_else(|| CoreError::DeviceLost("missing D3D11 context".into()))?,
            dxgi_factory,
        )
    }

    pub fn new_warp() -> Result<Self, CoreError> {
        let dxgi_factory: IDXGIFactory2 = unsafe {
            CreateDXGIFactory1()
                .map_err(|e| CoreError::DeviceLost(format!("CreateDXGIFactory1 WARP: {e:?}")))?
        };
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
            )
            .map_err(|e| CoreError::DeviceLost(format!("D3D11CreateDevice WARP: {e:?}")))?;
        }
        Self::build(
            d3d_device.ok_or_else(|| CoreError::DeviceLost("missing WARP device".into()))?,
            d3d_context.ok_or_else(|| CoreError::DeviceLost("missing WARP context".into()))?,
            dxgi_factory,
        )
    }

    fn build(
        d3d_device: ID3D11Device,
        d3d_context: ID3D11DeviceContext,
        dxgi_factory: IDXGIFactory2,
    ) -> Result<Self, CoreError> {
        if let Ok(mt) = d3d_device.cast::<ID3D11Multithread>() {
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }
        let dxgi_device: IDXGIDevice = d3d_device
            .cast()
            .map_err(|e| CoreError::DeviceLost(format!("IDXGIDevice cast: {e:?}")))?;
        let d2d_factory: ID2D1Factory1 = unsafe {
            D2D1CreateFactory(
                D2D1_FACTORY_TYPE_MULTI_THREADED,
                Some(&D2D1_FACTORY_OPTIONS::default()),
            )
            .map_err(|e| CoreError::DeviceLost(format!("D2D1CreateFactory: {e:?}")))?
        };
        let d2d_device = unsafe {
            d2d_factory
                .CreateDevice(&dxgi_device)
                .map_err(|e| CoreError::DeviceLost(format!("D2D CreateDevice: {e:?}")))?
        };
        let d2d_dc: ID2D1DeviceContext = unsafe {
            d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| CoreError::DeviceLost(format!("CreateDeviceContext: {e:?}")))?
        };
        let d2d_context: ID2D1DeviceContext5 = d2d_dc
            .cast()
            .map_err(|e| CoreError::DeviceLost(format!("cast ID2D1DeviceContext5: {e:?}")))?;

        Ok(Self {
            d3d_device,
            d3d_context,
            dxgi_factory,
            d2d_device,
            d2d_context,
        })
    }

    pub fn as_d2d_base(&self) -> Result<ID2D1DeviceContext, CoreError> {
        self.d2d_context
            .cast()
            .map_err(|e| CoreError::DeviceLost(format!("cast ID2D1DeviceContext: {e:?}")))
    }

    pub fn trim(&self) {
        unsafe {
            self.d3d_context.ClearState();
            self.d3d_context.Flush();
        }
        if let Ok(dxgi3) = self.d3d_device.cast::<IDXGIDevice3>() {
            unsafe {
                dxgi3.Trim();
            }
        }
    }
}

#[derive(Default)]
pub struct AdapterPool {
    adapters: HashMap<u32, AdapterBundle>,
    warp_fallback: Option<AdapterBundle>,
    last_used: Option<Instant>,
}

impl AdapterPool {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active(&self) -> bool {
        !self.adapters.is_empty() || self.warp_fallback.is_some()
    }

    pub fn touch(&mut self) {
        if self.is_active() {
            self.last_used = Some(Instant::now());
        }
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
        for bundle in self.adapters.values() {
            bundle.trim();
        }
        if let Some(ref bundle) = self.warp_fallback {
            bundle.trim();
        }
        self.adapters.clear();
        self.warp_fallback = None;
        self.last_used = None;
    }

    pub fn adapter_bundle_for(
        &mut self,
        adapter_index: Option<u32>,
    ) -> Result<&AdapterBundle, CoreError> {
        self.last_used = Some(Instant::now());
        if let Some(idx) = adapter_index {
            if let std::collections::hash_map::Entry::Vacant(entry) = self.adapters.entry(idx) {
                let bundle = AdapterBundle::new_for_adapter(idx)?;
                entry.insert(bundle);
            }
            return Ok(self.adapters.get(&idx).expect("inserted adapter bundle"));
        }
        if self.warp_fallback.is_none() {
            self.warp_fallback = Some(AdapterBundle::new_warp()?);
        }
        Ok(self.warp_fallback.as_ref().expect("inserted warp bundle"))
    }
}

pub struct DxgiCaptureService {
    topology_cache: DisplayTopologyCache,
    pool: AdapterPool,
}

impl Default for DxgiCaptureService {
    fn default() -> Self {
        Self::new()
    }
}

impl DxgiCaptureService {
    pub fn new() -> Self {
        Self {
            topology_cache: DisplayTopologyCache::new(),
            pool: AdapterPool::new(),
        }
    }

    pub fn invalidate_topology(&mut self) {
        self.topology_cache.invalidate();
    }

    pub fn is_gpu_active(&self) -> bool {
        self.pool.is_active()
    }

    pub fn evict_if_idle(&mut self, ttl: Duration) -> bool {
        self.pool.evict_if_idle(ttl)
    }

    pub fn teardown(&mut self) {
        self.pool.teardown();
    }

    pub fn adapter_bundle_for(
        &mut self,
        adapter_index: Option<u32>,
    ) -> Result<&AdapterBundle, CoreError> {
        self.pool.adapter_bundle_for(adapter_index)
    }

    fn capture_single_monitor(
        &mut self,
        mon: &MonitorDescriptor,
    ) -> Result<MonitorFrame, CoreError> {
        let adapter_index = mon.adapter_index.ok_or_else(|| {
            CoreError::CaptureUnsupported(format!(
                "monitor {} has no DXGI adapter index",
                mon.device_name
            ))
        })?;
        let output_index = mon.output_index.ok_or_else(|| {
            CoreError::CaptureUnsupported(format!(
                "monitor {} has no DXGI output index",
                mon.device_name
            ))
        })?;

        let bundle = self.pool.adapter_bundle_for(Some(adapter_index))?;

        let acquire_start = Instant::now();
        let tex = acquire_output_texture(bundle, adapter_index, output_index, mon.is_hdr)?;
        let acquire_ms = acquire_start.elapsed().as_secs_f64() * 1000.0;

        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { tex.GetDesc(&mut desc) };

        let (bgra_bytes, was_hdr, tonemap_ms) = if desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT {
            match tonemap_dxgi_texture(
                &bundle.d2d_context,
                &tex,
                desc.Width,
                desc.Height,
                mon.sdr_white_level,
                mon.max_luminance,
            ) {
                Ok((sdr, tm_ms)) => (sdr, true, tm_ms),
                Err(err) => {
                    tracing::warn!(
                        "zero-copy tonemap failed ({err}), falling back to CPU readback"
                    );
                    let fp16_bytes = readback_d3d_texture(
                        &bundle.d3d_device,
                        &bundle.d3d_context,
                        &tex,
                        desc.Width,
                        desc.Height,
                        8,
                    )?;
                    let (sdr, tm_ms) = tonemap_fp16_buffer(
                        &bundle.d2d_context,
                        &fp16_bytes,
                        desc.Width,
                        desc.Height,
                        mon.sdr_white_level,
                        mon.max_luminance,
                    )?;
                    (sdr, true, tm_ms)
                }
            }
        } else {
            let sdr = readback_d3d_texture(
                &bundle.d3d_device,
                &bundle.d3d_context,
                &tex,
                desc.Width,
                desc.Height,
                4,
            )?;
            (sdr, false, 0.0)
        };

        Ok(MonitorFrame {
            monitor_id: mon.id,
            width: desc.Width,
            height: desc.Height,
            bgra_bytes,
            was_hdr,
            acquire_ms,
            tonemap_ms,
        })
    }
}

impl CapturePort for DxgiCaptureService {
    fn topology(&mut self) -> Vec<MonitorDescriptor> {
        self.topology_cache.monitors().unwrap_or_default()
    }

    fn capture_desktop(&mut self) -> Result<DesktopSnapshot, CoreError> {
        let monitors = self.topology_cache.monitors()?;
        let mut frames = Vec::with_capacity(monitors.len());
        for mon in &monitors {
            frames.push(self.capture_single_monitor(mon)?);
        }
        self.pool.touch();
        Ok(DesktopSnapshot { monitors, frames })
    }

    fn stitch_crop(
        &mut self,
        snap: &DesktopSnapshot,
        plan: &StitchPlan,
    ) -> Result<Arc<RgbaBuffer>, CoreError> {
        let first_adapter = snap.monitors.first().and_then(|m| m.adapter_index);
        let bundle = self.adapter_bundle_for(first_adapter)?;
        let dc = bundle.as_d2d_base()?;
        stitch_plan_gpu(&dc, plan, &snap.frames)
    }
}

struct FrameReleaseGuard<'a> {
    dupl: &'a IDXGIOutputDuplication,
}

impl<'a> FrameReleaseGuard<'a> {
    fn new(dupl: &'a IDXGIOutputDuplication) -> Self {
        Self { dupl }
    }
}

impl Drop for FrameReleaseGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = self.dupl.ReleaseFrame();
        }
    }
}

fn open_duplication(
    bundle: &AdapterBundle,
    adapter_index: u32,
    output_index: u32,
    is_hdr: bool,
) -> Result<IDXGIOutputDuplication, CoreError> {
    let factory6: IDXGIFactory6 = bundle
        .dxgi_factory
        .cast()
        .map_err(|e| CoreError::DeviceLost(format!("cast IDXGIFactory6: {e:?}")))?;
    let adapter: IDXGIAdapter1 = unsafe {
        factory6
            .EnumAdapters1(adapter_index)
            .map_err(|e| CoreError::DeviceLost(format!("EnumAdapters1: {e:?}")))?
    };
    let output = unsafe {
        adapter
            .EnumOutputs(output_index)
            .map_err(|e| CoreError::CaptureUnsupported(format!("EnumOutputs: {e:?}")))?
    };
    let output5: IDXGIOutput5 = output
        .cast()
        .map_err(|e| CoreError::CaptureUnsupported(format!("IDXGIOutput5 unavailable: {e:?}")))?;

    let formats = if is_hdr {
        [DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM]
    } else {
        [DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT]
    };
    unsafe {
        output5
            .DuplicateOutput1(&bundle.d3d_device, 0, &formats)
            .map_err(|e| {
                let code = e.code();
                if code == DXGI_ERROR_UNSUPPORTED || code == E_ACCESSDENIED {
                    CoreError::CaptureUnsupported(format!(
                        "DXGI DuplicateOutput1 unsupported/denied (0x{:08X})",
                        code.0 as u32
                    ))
                } else {
                    CoreError::DeviceLost(format!(
                        "DXGI DuplicateOutput1 failed (0x{:08X}): {e:?}",
                        code.0 as u32
                    ))
                }
            })
    }
}

fn acquire_output_texture(
    bundle: &AdapterBundle,
    adapter_index: u32,
    output_index: u32,
    is_hdr: bool,
) -> Result<ID3D11Texture2D, CoreError> {
    let mut dupl = open_duplication(bundle, adapter_index, output_index, is_hdr)?;
    let mut recreated = false;

    for attempt in 0..4 {
        let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut desktop_resource: Option<IDXGIResource> = None;
        let res = unsafe { dupl.AcquireNextFrame(50, &mut frame_info, &mut desktop_resource) };

        match res {
            Ok(()) => {
                let _guard = FrameReleaseGuard::new(&dupl);
                if frame_info.LastPresentTime == 0
                    && frame_info.AccumulatedFrames == 0
                    && attempt < 3
                {
                    continue;
                }
                let resource = desktop_resource.ok_or_else(|| {
                    CoreError::CaptureUnsupported("AcquireNextFrame returned null resource".into())
                })?;
                let src_tex: ID3D11Texture2D = resource
                    .cast()
                    .map_err(|e| CoreError::DeviceLost(format!("cast ID3D11Texture2D: {e:?}")))?;
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                unsafe { src_tex.GetDesc(&mut desc) };
                desc.Usage = D3D11_USAGE_DEFAULT;
                desc.BindFlags = D3D11_BIND_SHADER_RESOURCE.0 as u32;
                desc.CPUAccessFlags = 0;
                desc.MiscFlags = 0;

                let mut copy_tex = None;
                unsafe {
                    bundle
                        .d3d_device
                        .CreateTexture2D(&desc, None, Some(&mut copy_tex))
                        .map_err(|e| CoreError::DeviceLost(format!("CreateTexture2D: {e:?}")))?;
                }
                let copy_tex =
                    copy_tex.ok_or_else(|| CoreError::DeviceLost("CreateTexture2D None".into()))?;
                unsafe {
                    bundle.d3d_context.CopyResource(&copy_tex, &src_tex);
                }
                return Ok(copy_tex);
            }
            Err(err) if err.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                if attempt < 3 {
                    std::thread::sleep(Duration::from_millis(12));
                    continue;
                }
                return Err(CoreError::TransientIo(
                    "DXGI AcquireNextFrame timed out".into(),
                ));
            }
            Err(err) if err.code() == DXGI_ERROR_ACCESS_LOST && !recreated => {
                recreated = true;
                dupl = open_duplication(bundle, adapter_index, output_index, is_hdr)?;
            }
            Err(err) => {
                return Err(CoreError::DeviceLost(format!(
                    "AcquireNextFrame failed (0x{:08X}): {err:?}",
                    err.code().0 as u32
                )));
            }
        }
    }

    Err(CoreError::TransientIo(
        "DXGI AcquireNextFrame exceeded attempts".into(),
    ))
}

fn readback_d3d_texture(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    src: &ID3D11Texture2D,
    width: u32,
    height: u32,
    bytes_per_pixel: u32,
) -> Result<Vec<u8>, CoreError> {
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
        device
            .CreateTexture2D(&staging_desc, None, Some(&mut staging))
            .map_err(|e| CoreError::DeviceLost(format!("CreateTexture2D staging: {e:?}")))?;
    }
    let staging =
        staging.ok_or_else(|| CoreError::DeviceLost("CreateTexture2D staging None".into()))?;
    unsafe {
        context.CopyResource(&staging, src);
    }

    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe {
        context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|e| CoreError::DeviceLost(format!("Map staging: {e:?}")))?;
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
