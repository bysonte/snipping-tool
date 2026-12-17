use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MonitorId(pub isize);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalPoint {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl PhysicalRect {
    pub fn from_xywh(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            left: x,
            top: y,
            right: x + width.max(0),
            bottom: y + height.max(0),
        }
    }

    pub fn width(self) -> i32 {
        (self.right - self.left).max(0)
    }

    pub fn height(self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    pub fn is_empty(self) -> bool {
        self.width() <= 0 || self.height() <= 0
    }

    pub fn intersect(self, other: Self) -> Option<Self> {
        let left = self.left.max(other.left);
        let top = self.top.max(other.top);
        let right = self.right.min(other.right);
        let bottom = self.bottom.min(other.bottom);
        if right > left && bottom > top {
            Some(Self {
                left,
                top,
                right,
                bottom,
            })
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LogicalPoint {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LogicalRect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl LogicalRect {
    pub fn from_points(a: LogicalPoint, b: LogicalPoint) -> Self {
        Self {
            left: a.x.min(b.x),
            top: a.y.min(b.y),
            right: a.x.max(b.x),
            bottom: a.y.max(b.y),
        }
    }

    pub fn width(self) -> f32 {
        (self.right - self.left).max(0.0)
    }

    pub fn height(self) -> f32 {
        (self.bottom - self.top).max(0.0)
    }

    pub fn intersect(self, other: Self) -> Option<Self> {
        let left = self.left.max(other.left);
        let top = self.top.max(other.top);
        let right = self.right.min(other.right);
        let bottom = self.bottom.min(other.bottom);
        if right > left && bottom > top {
            Some(Self {
                left,
                top,
                right,
                bottom,
            })
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DpiScale {
    pub dpi: u32,
}

impl DpiScale {
    pub fn new(dpi: u32) -> Self {
        Self { dpi: dpi.max(96) }
    }

    pub fn factor(self) -> f32 {
        self.dpi as f32 / 96.0
    }
}

impl Default for DpiScale {
    fn default() -> Self {
        Self { dpi: 96 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorDescriptor {
    pub id: MonitorId,
    pub device_name: String,
    pub rect_px: PhysicalRect,
    pub dpi_x: u32,
    pub dpi_y: u32,
    pub adapter_index: Option<u32>,
    pub output_index: Option<u32>,
    pub is_hdr: bool,
    pub sdr_white_level: u32,
    pub max_luminance: f32,
}

impl MonitorDescriptor {
    pub fn dpi_scale(&self) -> DpiScale {
        DpiScale::new(self.dpi_x)
    }

    pub fn sdr_white_nits(&self) -> f32 {
        (self.sdr_white_level.max(1000) as f32 / 1000.0) * 80.0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LogicalMonitorLayout {
    pub monitor_id: MonitorId,
    pub physical_rect_px: PhysicalRect,
    pub logical_rect_dip: LogicalRect,
    pub dpi: DpiScale,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StitchSegment {
    pub monitor_id: MonitorId,
    pub src_rect_local_px: PhysicalRect,
    pub dst_rect_px: PhysicalRect,
    pub src_dpi: DpiScale,
    pub needs_resample: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StitchPlan {
    pub target_width_px: u32,
    pub target_height_px: u32,
    pub ref_dpi: DpiScale,
    pub segments: Vec<StitchSegment>,
}

pub fn build_logical_layout(monitors: &[MonitorDescriptor]) -> Vec<LogicalMonitorLayout> {
    if monitors.is_empty() {
        return Vec::new();
    }

    let anchor_idx = monitors
        .iter()
        .position(|m| m.rect_px.left == 0 && m.rect_px.top == 0)
        .unwrap_or(0);

    let mut placed: Vec<Option<LogicalMonitorLayout>> = vec![None; monitors.len()];
    let anchor = &monitors[anchor_idx];
    let anchor_scale = anchor.dpi_scale().factor();
    placed[anchor_idx] = Some(LogicalMonitorLayout {
        monitor_id: anchor.id,
        physical_rect_px: anchor.rect_px,
        logical_rect_dip: LogicalRect {
            left: anchor.rect_px.left as f32 / anchor_scale,
            top: anchor.rect_px.top as f32 / anchor_scale,
            right: anchor.rect_px.right as f32 / anchor_scale,
            bottom: anchor.rect_px.bottom as f32 / anchor_scale,
        },
        dpi: anchor.dpi_scale(),
    });

    // Place adjacent monitors in continuous DIP space along shared edges
    let mut progress = true;
    while progress {
        progress = false;
        for i in 0..monitors.len() {
            if placed[i].is_some() {
                continue;
            }
            let cand = &monitors[i];
            let cand_scale = cand.dpi_scale().factor();
            let w_dip = cand.rect_px.width() as f32 / cand_scale;
            let h_dip = cand.rect_px.height() as f32 / cand_scale;

            if let Some(layout) = find_adjacent_dip(&placed, cand, w_dip, h_dip) {
                placed[i] = Some(layout);
                progress = true;
            }
        }
    }

    for (i, slot) in placed.iter_mut().enumerate() {
        if slot.is_none() {
            let m = &monitors[i];
            let scale = m.dpi_scale().factor();
            *slot = Some(LogicalMonitorLayout {
                monitor_id: m.id,
                physical_rect_px: m.rect_px,
                logical_rect_dip: LogicalRect {
                    left: m.rect_px.left as f32 / scale,
                    top: m.rect_px.top as f32 / scale,
                    right: m.rect_px.right as f32 / scale,
                    bottom: m.rect_px.bottom as f32 / scale,
                },
                dpi: m.dpi_scale(),
            });
        }
    }

    placed.into_iter().flatten().collect()
}

fn find_adjacent_dip(
    placed: &[Option<LogicalMonitorLayout>],
    cand: &MonitorDescriptor,
    w_dip: f32,
    h_dip: f32,
) -> Option<LogicalMonitorLayout> {
    for ref_layout in placed.iter().flatten() {
        let rp = ref_layout.physical_rect_px;
        let rl = ref_layout.logical_rect_dip;
        let rscale = ref_layout.dpi.factor();

        let overlaps_y = cand.rect_px.bottom > rp.top && cand.rect_px.top < rp.bottom;
        let overlaps_x = cand.rect_px.right > rp.left && cand.rect_px.left < rp.right;

        let (left, top) = if cand.rect_px.left == rp.right && overlaps_y {
            (
                rl.right,
                rl.top + (cand.rect_px.top - rp.top) as f32 / rscale,
            )
        } else if cand.rect_px.right == rp.left && overlaps_y {
            (
                rl.left - w_dip,
                rl.top + (cand.rect_px.top - rp.top) as f32 / rscale,
            )
        } else if cand.rect_px.top == rp.bottom && overlaps_x {
            (
                rl.left + (cand.rect_px.left - rp.left) as f32 / rscale,
                rl.bottom,
            )
        } else if cand.rect_px.bottom == rp.top && overlaps_x {
            (
                rl.left + (cand.rect_px.left - rp.left) as f32 / rscale,
                rl.top - h_dip,
            )
        } else {
            continue;
        };

        return Some(LogicalMonitorLayout {
            monitor_id: cand.id,
            physical_rect_px: cand.rect_px,
            logical_rect_dip: LogicalRect {
                left,
                top,
                right: left + w_dip,
                bottom: top + h_dip,
            },
            dpi: cand.dpi_scale(),
        });
    }
    None
}

pub fn plan_stitch(
    selection_dip: LogicalRect,
    ref_dpi: DpiScale,
    monitors: &[MonitorDescriptor],
) -> Option<StitchPlan> {
    let layouts = build_logical_layout(monitors);
    let mut intersected: Vec<(&LogicalMonitorLayout, LogicalRect)> = Vec::new();

    for layout in &layouts {
        if let Some(inter) = selection_dip.intersect(layout.logical_rect_dip) {
            if inter.width() > 0.0 && inter.height() > 0.0 {
                intersected.push((layout, inter));
            }
        }
    }

    if intersected.is_empty() {
        return None;
    }

    // Single-monitor path: 1:1 native physical pixel copy without resampling
    if intersected.len() == 1 {
        let (layout, inter) = intersected[0];
        let mon_scale = layout.dpi.factor();
        let src_left = ((inter.left - layout.logical_rect_dip.left) * mon_scale)
            .floor()
            .max(0.0) as i32;
        let src_top = ((inter.top - layout.logical_rect_dip.top) * mon_scale)
            .floor()
            .max(0.0) as i32;
        let src_right = ((inter.right - layout.logical_rect_dip.left) * mon_scale)
            .ceil()
            .min(layout.physical_rect_px.width() as f32) as i32;
        let src_bottom = ((inter.bottom - layout.logical_rect_dip.top) * mon_scale)
            .ceil()
            .min(layout.physical_rect_px.height() as f32) as i32;

        let src_rect = PhysicalRect {
            left: src_left,
            top: src_top,
            right: src_right.max(src_left + 1),
            bottom: src_bottom.max(src_top + 1),
        };
        let w = src_rect.width() as u32;
        let h = src_rect.height() as u32;

        return Some(StitchPlan {
            target_width_px: w,
            target_height_px: h,
            ref_dpi: layout.dpi,
            segments: vec![StitchSegment {
                monitor_id: layout.monitor_id,
                src_rect_local_px: src_rect,
                dst_rect_px: PhysicalRect::from_xywh(0, 0, w as i32, h as i32),
                src_dpi: layout.dpi,
                needs_resample: false,
            }],
        });
    }

    let ref_scale = ref_dpi.factor();
    let total_w = (selection_dip.width() * ref_scale).round().max(1.0) as u32;
    let total_h = (selection_dip.height() * ref_scale).round().max(1.0) as u32;
    let mut segments = Vec::with_capacity(intersected.len());

    for (layout, inter) in intersected {
        let mon_scale = layout.dpi.factor();
        let src_left = ((inter.left - layout.logical_rect_dip.left) * mon_scale)
            .round()
            .clamp(0.0, layout.physical_rect_px.width() as f32) as i32;
        let src_top = ((inter.top - layout.logical_rect_dip.top) * mon_scale)
            .round()
            .clamp(0.0, layout.physical_rect_px.height() as f32) as i32;
        let src_right = ((inter.right - layout.logical_rect_dip.left) * mon_scale)
            .round()
            .clamp(src_left as f32, layout.physical_rect_px.width() as f32)
            as i32;
        let src_bottom = ((inter.bottom - layout.logical_rect_dip.top) * mon_scale)
            .round()
            .clamp(src_top as f32, layout.physical_rect_px.height() as f32)
            as i32;

        let dst_left = ((inter.left - selection_dip.left) * ref_scale).round() as i32;
        let dst_top = ((inter.top - selection_dip.top) * ref_scale).round() as i32;
        let dst_right = ((inter.right - selection_dip.left) * ref_scale).round() as i32;
        let dst_bottom = ((inter.bottom - selection_dip.top) * ref_scale).round() as i32;

        if src_right > src_left
            && src_bottom > src_top
            && dst_right > dst_left
            && dst_bottom > dst_top
        {
            segments.push(StitchSegment {
                monitor_id: layout.monitor_id,
                src_rect_local_px: PhysicalRect {
                    left: src_left,
                    top: src_top,
                    right: src_right,
                    bottom: src_bottom,
                },
                dst_rect_px: PhysicalRect {
                    left: dst_left.max(0),
                    top: dst_top.max(0),
                    right: dst_right.min(total_w as i32),
                    bottom: dst_bottom.min(total_h as i32),
                },
                src_dpi: layout.dpi,
                needs_resample: layout.dpi != ref_dpi,
            });
        }
    }

    if segments.is_empty() {
        return None;
    }

    Some(StitchPlan {
        target_width_px: total_w,
        target_height_px: total_h,
        ref_dpi,
        segments,
    })
}
