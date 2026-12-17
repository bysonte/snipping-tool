use snip_core::ports::CoreError;
use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Device, ID2D1DeviceContext, ID2D1Factory1,
    D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_FACTORY_OPTIONS, D2D1_FACTORY_TYPE_MULTI_THREADED,
};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED,
};
use windows::Win32::Graphics::Dxgi::{IDXGIDevice, IDXGIDevice3};

pub struct RenderDevice {
    pub d3d_device: Option<ID3D11Device>,
    pub d3d_context: Option<ID3D11DeviceContext>,
    pub d2d_factory: Option<ID2D1Factory1>,
    pub d2d_device: Option<ID2D1Device>,
    pub dwrite_factory: Option<IDWriteFactory>,
}

impl RenderDevice {
    pub fn new_hardware() -> Result<Self, CoreError> {
        Self::create(D3D_DRIVER_TYPE_HARDWARE)
    }

    pub fn new_warp() -> Result<Self, CoreError> {
        Self::create(D3D_DRIVER_TYPE_WARP)
    }

    fn create(
        driver_type: windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE,
    ) -> Result<Self, CoreError> {
        let mut d3d_device = None;
        let mut d3d_context = None;
        unsafe {
            D3D11CreateDevice(
                None,
                driver_type,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d_device),
                None,
                Some(&mut d3d_context),
            )
            .map_err(|e| CoreError::DeviceLost(format!("D3D11CreateDevice failed: {e:?}")))?;
        }
        let d3d_device =
            d3d_device.ok_or_else(|| CoreError::DeviceLost("missing D3D11 device".into()))?;
        let d3d_context =
            d3d_context.ok_or_else(|| CoreError::DeviceLost("missing D3D11 context".into()))?;

        if let Ok(mt) = d3d_device.cast::<ID3D11Multithread>() {
            unsafe {
                let _ = mt.SetMultithreadProtected(true);
            }
        }

        let dxgi_device: IDXGIDevice = d3d_device
            .cast()
            .map_err(|e| CoreError::DeviceLost(format!("IDXGIDevice cast failed: {e:?}")))?;

        let d2d_factory: ID2D1Factory1 = unsafe {
            D2D1CreateFactory(
                D2D1_FACTORY_TYPE_MULTI_THREADED,
                Some(&D2D1_FACTORY_OPTIONS::default()),
            )
            .map_err(|e| CoreError::DeviceLost(format!("D2D1CreateFactory failed: {e:?}")))?
        };
        let d2d_device = unsafe {
            d2d_factory
                .CreateDevice(&dxgi_device)
                .map_err(|e| CoreError::DeviceLost(format!("CreateDevice D2D failed: {e:?}")))?
        };
        let dwrite_factory: IDWriteFactory = unsafe {
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| CoreError::DeviceLost(format!("DWriteCreateFactory failed: {e:?}")))?
        };

        Ok(Self {
            d3d_device: Some(d3d_device),
            d3d_context: Some(d3d_context),
            d2d_factory: Some(d2d_factory),
            d2d_device: Some(d2d_device),
            dwrite_factory: Some(dwrite_factory),
        })
    }

    pub fn create_context(&self) -> Result<ID2D1DeviceContext, CoreError> {
        let d2d_device = self
            .d2d_device
            .as_ref()
            .ok_or_else(|| CoreError::DeviceLost("RenderDevice already torn down".into()))?;
        unsafe {
            d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| CoreError::DeviceLost(format!("CreateDeviceContext failed: {e:?}")))
        }
    }

    pub fn dwrite(&self) -> Option<&IDWriteFactory> {
        self.dwrite_factory.as_ref()
    }

    pub fn teardown(&mut self) {
        self.dwrite_factory = None;
        self.d2d_device = None;
        self.d2d_factory = None;
        if let Some(ref ctx) = self.d3d_context {
            unsafe {
                ctx.ClearState();
                ctx.Flush();
            }
        }
        if let Some(ref dev) = self.d3d_device {
            if let Ok(dxgi3) = dev.cast::<IDXGIDevice3>() {
                unsafe {
                    dxgi3.Trim();
                }
            }
        }
        self.d3d_context = None;
        self.d3d_device = None;
    }

    pub fn is_active(&self) -> bool {
        self.d3d_device.is_some() && self.d2d_device.is_some()
    }
}
