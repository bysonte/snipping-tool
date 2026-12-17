use std::mem::size_of;

use snip_core::geometry::{MonitorDescriptor, MonitorId, PhysicalRect};
use snip_core::ports::CoreError;
use windows::core::Interface;
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_SDR_WHITE_LEVEL, DISPLAYCONFIG_SOURCE_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS,
};
use windows::Win32::Foundation::{BOOL, LPARAM, RECT, TRUE};
use windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory6, IDXGIOutput, IDXGIOutput6,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

#[derive(Default)]
pub struct DisplayTopologyCache {
    cached: Option<Vec<MonitorDescriptor>>,
}

impl DisplayTopologyCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn invalidate(&mut self) {
        self.cached = None;
    }

    pub fn monitors(&mut self) -> Result<Vec<MonitorDescriptor>, CoreError> {
        if let Some(ref list) = self.cached {
            return Ok(list.clone());
        }
        let queried = query_monitors()?;
        self.cached = Some(queried.clone());
        Ok(queried)
    }
}

struct EnumRow {
    hmonitor: HMONITOR,
    device_name: String,
    rect_px: RECT,
    dpi_x: u32,
    dpi_y: u32,
}

struct DxgiMatch {
    adapter_index: u32,
    output_index: u32,
    is_hdr: bool,
    max_luminance: f32,
}

pub fn query_monitors() -> Result<Vec<MonitorDescriptor>, CoreError> {
    let mut rows: Vec<EnumRow> = Vec::new();
    let rows_ptr: *mut Vec<EnumRow> = &mut rows;
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(enum_monitor_proc),
            LPARAM(rows_ptr as isize),
        );
    }

    let dxgi_outputs = collect_dxgi_outputs().unwrap_or_default();
    let sdr_levels = collect_sdr_white_levels();

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let dxgi = dxgi_outputs.iter().find(|(hm, _)| *hm == row.hmonitor);
        let (adapter_index, output_index, is_hdr, max_luminance) = match dxgi {
            Some((_, m)) => (
                Some(m.adapter_index),
                Some(m.output_index),
                m.is_hdr,
                if m.max_luminance > 80.0 {
                    m.max_luminance
                } else {
                    1000.0
                },
            ),
            None => (None, None, false, 1000.0),
        };

        let sdr_white_level = sdr_levels
            .iter()
            .find(|(name, _)| *name == row.device_name)
            .map(|(_, lvl)| *lvl)
            .filter(|&lvl| lvl > 0)
            .unwrap_or(1000);

        out.push(MonitorDescriptor {
            id: MonitorId(row.hmonitor.0 as isize),
            device_name: row.device_name,
            rect_px: PhysicalRect {
                left: row.rect_px.left,
                top: row.rect_px.top,
                right: row.rect_px.right,
                bottom: row.rect_px.bottom,
            },
            dpi_x: row.dpi_x,
            dpi_y: row.dpi_y,
            adapter_index,
            output_index,
            is_hdr,
            sdr_white_level,
            max_luminance,
        });
    }

    if out.is_empty() {
        return Err(CoreError::CaptureUnsupported(
            "EnumDisplayMonitors returned 0 active displays".into(),
        ));
    }

    Ok(out)
}

unsafe extern "system" fn enum_monitor_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _lprect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let rows = &mut *(lparam.0 as *mut Vec<EnumRow>);

    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if !GetMonitorInfoW(hmonitor, (&mut info as *mut MONITORINFOEXW).cast()).as_bool() {
        return TRUE;
    }

    let len = info
        .szDevice
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(info.szDevice.len());
    let device_name = String::from_utf16_lossy(&info.szDevice[..len]);

    let mut dpi_x = 96u32;
    let mut dpi_y = 96u32;
    let _ = GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);

    rows.push(EnumRow {
        hmonitor,
        device_name,
        rect_px: info.monitorInfo.rcMonitor,
        dpi_x: dpi_x.max(96),
        dpi_y: dpi_y.max(96),
    });

    TRUE
}

fn collect_dxgi_outputs() -> windows::core::Result<Vec<(HMONITOR, DxgiMatch)>> {
    let factory: IDXGIFactory6 = unsafe { CreateDXGIFactory1()? };
    let mut out = Vec::new();
    let mut adapter_index = 0u32;
    loop {
        let adapter: IDXGIAdapter1 = match unsafe { factory.EnumAdapters1(adapter_index) } {
            Ok(a) => a,
            Err(_) => break,
        };
        let mut output_index = 0u32;
        loop {
            let output: IDXGIOutput = match unsafe { adapter.EnumOutputs(output_index) } {
                Ok(o) => o,
                Err(_) => break,
            };
            if let Ok(desc) = unsafe { output.GetDesc() } {
                let (is_hdr, max_luminance) = if let Ok(output6) = output.cast::<IDXGIOutput6>() {
                    match unsafe { output6.GetDesc1() } {
                        Ok(desc1) => {
                            let hdr =
                                desc1.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
                            (hdr, desc1.MaxLuminance)
                        }
                        Err(_) => (false, 1000.0),
                    }
                } else {
                    (false, 1000.0)
                };
                out.push((
                    desc.Monitor,
                    DxgiMatch {
                        adapter_index,
                        output_index,
                        is_hdr,
                        max_luminance,
                    },
                ));
            }
            output_index += 1;
        }
        adapter_index += 1;
    }
    Ok(out)
}

fn collect_sdr_white_levels() -> Vec<(String, u32)> {
    let mut path_count = 0u32;
    let mut mode_count = 0u32;
    let err = unsafe {
        GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
    };
    if err.is_err() || path_count == 0 {
        return Vec::new();
    }

    let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
    let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
    if unsafe {
        QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut path_count,
            paths.as_mut_ptr(),
            &mut mode_count,
            modes.as_mut_ptr(),
            None,
        )
    }
    .is_err()
    {
        return Vec::new();
    }

    let mut results = Vec::new();
    for path in paths.iter().take(path_count as usize) {
        let mut source_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            },
            ..Default::default()
        };
        if unsafe { DisplayConfigGetDeviceInfo(&mut source_name.header) } != 0 {
            continue;
        }
        let gdi_len = source_name
            .viewGdiDeviceName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(source_name.viewGdiDeviceName.len());
        let gdi_name = String::from_utf16_lossy(&source_name.viewGdiDeviceName[..gdi_len]);

        let mut white_level = DISPLAYCONFIG_SDR_WHITE_LEVEL {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                size: size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                adapterId: path.targetInfo.adapterId,
                id: path.targetInfo.id,
            },
            SDRWhiteLevel: 1000,
        };
        if unsafe { DisplayConfigGetDeviceInfo(&mut white_level.header) } == 0 {
            results.push((gdi_name, white_level.SDRWhiteLevel));
        }
    }
    results
}
