use std::mem::size_of;

use windows::core::Interface;
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
    DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_SDR_WHITE_LEVEL, DISPLAYCONFIG_SOURCE_DEVICE_NAME, QDC_ONLY_ACTIVE_PATHS,
};
use windows::Win32::Foundation::{BOOL, LPARAM, LUID, RECT, TRUE};
use windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory6, IDXGIOutput, IDXGIOutput6, DXGI_OUTPUT_DESC,
    DXGI_OUTPUT_DESC1,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

#[derive(Debug, Clone)]
pub struct MonitorInfo {
    pub hmonitor_raw: isize,
    pub device_name: String,
    pub rect_px: RECT,
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub adapter_index: Option<u32>,
    pub output_index: Option<u32>,
    pub is_hdr: bool,
    pub max_luminance: f32,
    pub sdr_white_level_raw: u32,
    pub sdr_white_nits: f32,
}

impl MonitorInfo {
    pub fn scale_x(&self) -> f32 {
        self.dpi_x as f32 / 96.0
    }

    pub fn width_px(&self) -> i32 {
        (self.rect_px.right - self.rect_px.left).max(1)
    }

    pub fn height_px(&self) -> i32 {
        (self.rect_px.bottom - self.rect_px.top).max(1)
    }
}

struct EnumMonitorRow {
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

pub fn query_topology() -> windows::core::Result<Vec<MonitorInfo>> {
    let mut rows: Vec<EnumMonitorRow> = Vec::new();
    let rows_ptr: *mut Vec<EnumMonitorRow> = &mut rows;
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(enum_monitor_proc),
            LPARAM(rows_ptr as isize),
        );
    }

    let dxgi_outputs = collect_dxgi_outputs()?;
    let sdr_levels = collect_sdr_white_levels();

    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        let dxgi = dxgi_outputs.iter().find(|(hm, _)| *hm == row.hmonitor);
        let (adapter_index, output_index, is_hdr, max_luminance) = match dxgi {
            Some((_, m)) => (
                Some(m.adapter_index),
                Some(m.output_index),
                m.is_hdr,
                if m.max_luminance > 0.0 {
                    m.max_luminance
                } else {
                    1000.0
                },
            ),
            None => (None, None, false, 1000.0),
        };

        let sdr_white_level_raw = sdr_levels
            .iter()
            .find(|(name, _)| *name == row.device_name)
            .map(|(_, lvl)| *lvl)
            .filter(|&lvl| lvl > 0)
            .unwrap_or(1000);
        let sdr_white_nits = (sdr_white_level_raw as f32 / 1000.0) * 80.0;

        result.push(MonitorInfo {
            hmonitor_raw: row.hmonitor.0 as isize,
            device_name: row.device_name,
            rect_px: row.rect_px,
            dpi_x: row.dpi_x,
            dpi_y: row.dpi_y,
            adapter_index,
            output_index,
            is_hdr,
            max_luminance,
            sdr_white_level_raw,
            sdr_white_nits,
        });
    }

    Ok(result)
}

unsafe extern "system" fn enum_monitor_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _lprect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let rows = &mut *(lparam.0 as *mut Vec<EnumMonitorRow>);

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

    rows.push(EnumMonitorRow {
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
        let adapter_id: LUID = path.sourceInfo.adapterId;
        let source_id = path.sourceInfo.id;
        let target_id = path.targetInfo.id;

        let mut source_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: adapter_id,
                id: source_id,
            },
            ..Default::default()
        };
        if unsafe { DisplayConfigGetDeviceInfo(&mut source_name.header) } != 0 {
            continue;
        }
        let gdi_name_len = source_name
            .viewGdiDeviceName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(source_name.viewGdiDeviceName.len());
        let gdi_name = String::from_utf16_lossy(&source_name.viewGdiDeviceName[..gdi_name_len]);

        let mut white_level = DISPLAYCONFIG_SDR_WHITE_LEVEL {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                size: size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                adapterId: path.targetInfo.adapterId,
                id: target_id,
            },
            SDRWhiteLevel: 1000,
        };
        if unsafe { DisplayConfigGetDeviceInfo(&mut white_level.header) } == 0 {
            results.push((gdi_name, white_level.SDRWhiteLevel));
        }
    }
    results
}

#[allow(dead_code)]
fn _keep_output_desc_fields_used(_: &DXGI_OUTPUT_DESC, _: &DXGI_OUTPUT_DESC1) {}
