use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::rc::Rc;

use snip_core::commands::{CommandStack, EditCommand};
use snip_core::document::{
    clamp_snap_stroke_px, highlighter_stroke_from_base, step_badge_radius_from_stroke,
    text_bg_for_color, text_font_size_from_stroke, Annotation, AnnotationId, ColorRgba8,
    Document, PointF, RectF, RedactionRegion, ResizeHandle, ShapeKind, DEFAULT_STROKE_PX,
    MAX_STROKE_PX, MIN_STROKE_PX, STROKE_STEP_PX,
};
use snip_core::geometry::PhysicalRect;
use snip_core::ports::CoreError;
use snip_core::state::ActiveTool;
use snip_platform_win::capture_dxgi::AdapterBundle;
use snip_render::scene::{build_base_bitmap, render_document, RenderMode};
use snip_storage::config::RedactionPreset;
use windows::core::{w, HSTRING};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, ID2D1Factory, ID2D1SolidColorBrush, ID2D1StrokeStyle,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
    D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1, D2D1_CAP_STYLE_FLAT,
    D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_SOLID, D2D1_DEVICE_CONTEXT_OPTIONS_NONE, D2D1_ELLIPSE,
    D2D1_LINE_JOIN_ROUND, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGISurface, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_NONE, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint, FillRect,
    FrameRect, InvalidateRect, ScreenToClient, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_QUALITY, FF_SWISS, HBRUSH, HFONT, OUT_DEFAULT_PRECIS, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{EM_SETMARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_ADD, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_OEM_4, VK_OEM_6,
    VK_OEM_MINUS, VK_OEM_PLUS, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_SUBTRACT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetCursorPos,
    GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, LoadCursorW, MoveWindow,
    RegisterClassExW, SendMessageW, SetCursor, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowTextW, ShowWindow, SystemParametersInfoW, CS_DBLCLKS, CW_USEDEFAULT, EC_LEFTMARGIN,
    EC_RIGHTMARGIN, ES_AUTOVSCROLL, ES_MULTILINE, ES_WANTRETURN, GWL_USERDATA, IDC_ARROW,
    IDC_CROSS, IDC_HAND, IDC_SIZEALL, SPI_GETWORKAREA, SW_SHOW,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WA_INACTIVE, WM_ACTIVATE, WM_CHAR, WM_CLOSE, WM_CREATE,
    WM_CTLCOLOREDIT, WM_DESTROY, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_MOVE, WM_PAINT,
    WM_SETCURSOR, WM_SIZE, WNDCLASSEXW, WS_CHILD, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
};

use crate::coordinator::ActiveEditorSession;
use crate::ui::icons::{draw_icon, UiIcon};
use crate::ui::{
    apply_modern_window_chrome, create_brush, create_text_format, draw_aligned_text,
    draw_glass_panel, draw_soft_shadow, draw_tooltip_pill, draw_vertical_divider,
    measure_text_width, COLOR_ACCENT, COLOR_ACCENT_BORDER, COLOR_ACCENT_BRIGHT, COLOR_ACCENT_HOVER,
    COLOR_ACCENT_TINT, COLOR_BG_ELEVATED, COLOR_BG_ELEVATED_HOVER, COLOR_BG_SURFACE_SOLID,
    COLOR_BORDER_STRONG, COLOR_BORDER_SUBTLE, COLOR_CANVAS_BG, COLOR_CANVAS_DOT, COLOR_GHOST_HOVER,
    COLOR_SUCCESS, COLOR_TEXT_DISABLED, COLOR_TEXT_MUTED, COLOR_TEXT_PRIMARY, COLOR_TEXT_SECONDARY,
    COLOR_WARNING, COLOR_WARNING_BORDER, COLOR_WARNING_TINT,
};

const TOOLBAR_HEIGHT_DIP: f32 = 56.0;
const STATUSBAR_HEIGHT_DIP: f32 = 28.0;
const CANVAS_PAD_DIP: f32 = 20.0;
const EDIT_CTRL_ID: isize = 2001;
const MIN_MANUAL_ZOOM: f32 = 0.15;
const MAX_MANUAL_ZOOM: f32 = 8.0;
const HANDLE_HALF_DIP: f32 = 4.5;
const STROKE_PRESETS: [f32; 5] = [1.0, 2.0, 3.0, 4.5, 7.0];

const PALETTE: [ColorRgba8; 6] = [
    ColorRgba8::new(239, 68, 68, 255),   // Red
    ColorRgba8::new(250, 204, 21, 255),  // Amber/Yellow
    ColorRgba8::new(34, 197, 94, 255),   // Emerald
    ColorRgba8::new(59, 130, 246, 255),  // Blue
    ColorRgba8::new(168, 85, 247, 255),  // Violet
    ColorRgba8::new(248, 250, 252, 255), // White
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorEvent {
    WindowDeactivated,
    CopyImage,
    CopyPath,
    DragFile,
    ConfirmPrivate,
    RedactionPresetChanged(RedactionPreset),
    RequestClose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolbarItem {
    Tool(ActiveTool),
    Color(usize),
    StrokeTrigger,
    ToggleRedactionStyle,
    Undo,
    Redo,
    ClearCrop,
    CopyImage,
    CopyPath,
    DragFile,
    ConfirmPrivate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StrokePopoverItem {
    Decrement,
    Increment,
    Slider,
    Preset(usize),
    Background,
}

struct StrokePopoverLayout {
    panel: D2D_RECT_F,
    dec_btn: D2D_RECT_F,
    value_rect: D2D_RECT_F,
    inc_btn: D2D_RECT_F,
    preview_rect: D2D_RECT_F,
    slider_hit: D2D_RECT_F,
    track_left: f32,
    track_right: f32,
    track_cy: f32,
    presets: [(f32, D2D_RECT_F); 5],
}

struct EditorActiveEdit {
    host_hwnd: HWND,
    edit_hwnd: HWND,
    hfont: HFONT,
    font_height_px: i32,
    doc_point: PointF,
    doc_box_w: f32,
    doc_box_h: f32,
    font_size_doc: f32,
    color: ColorRgba8,
    editing_existing: Option<Annotation>,
}

struct EditHostState {
    bg_brush: HBRUSH,
}

struct EditSubclassState {
    editor_hwnd: HWND,
    orig_proc: Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>,
}

enum DragDraft {
    TwoPoint {
        tool: ActiveTool,
        start: PointF,
        end: PointF,
    },
    Poly {
        tool: ActiveTool,
        points: Vec<PointF>,
    },
    MoveAnnotation {
        before: Annotation,
        origin_doc: PointF,
        current: Annotation,
    },
    ResizeAnnotation {
        before: Annotation,
        handle: ResizeHandle,
        current: Annotation,
    },
    Pan {
        start_dip: (f32, f32),
        start_pan: (f32, f32),
    },
    StrokeSlider {
        before_selected: Option<Annotation>,
        current_selected: Option<Annotation>,
    },
}

struct EditorSlot {
    hwnd: HWND,
    dpi: u32,
    width_px: u32,
    height_px: u32,
    swapchain: IDXGISwapChain1,
    d2d_context: ID2D1DeviceContext,
    dwrite: IDWriteFactory,
    doc: Document,
    commands: CommandStack,
    private_deferred: bool,
    redaction_preset: RedactionPreset,
    active_tool: ActiveTool,
    selected_id: Option<AnnotationId>,
    color_idx: usize,
    stroke_px: f32,
    zoom_override: Option<f32>,
    pan_dip: (f32, f32),
    space_down: bool,
    cached_base_bmp: Option<ID2D1Bitmap1>,
    base_bmp_dirty: bool,
    drag: Option<DragDraft>,
    active_edit: Option<EditorActiveEdit>,
    edit_bg_brush: HBRUSH,
    hover_item: Option<ToolbarItem>,
    stroke_popover_open: bool,
    hover_popover: Option<StrokePopoverItem>,
    status_hint: String,
    pending_events: Vec<EditorEvent>,
}

impl EditorSlot {
    fn window_dip_size(&self) -> (f32, f32) {
        let scale = self.dpi.max(96) as f32 / 96.0;
        let win_w = (self.width_px as f32 / scale).max(200.0);
        let win_h = (self.height_px as f32 / scale).max(200.0);
        (win_w, win_h)
    }

    fn fit_zoom(&self) -> f32 {
        let (win_w, win_h) = self.window_dip_size();
        let avail_w = (win_w - CANVAS_PAD_DIP * 2.0).max(40.0);
        let avail_h =
            (win_h - TOOLBAR_HEIGHT_DIP - STATUSBAR_HEIGHT_DIP - CANVAS_PAD_DIP * 2.0).max(40.0);
        let doc_w = self.doc.base_image.width.max(1) as f32;
        let doc_h = self.doc.base_image.height.max(1) as f32;
        (avail_w / doc_w).min(avail_h / doc_h).clamp(0.1, 4.0)
    }

    fn canvas_transform(&self) -> (f32, f32, f32) {
        let (win_w, win_h) = self.window_dip_size();
        let avail_h =
            (win_h - TOOLBAR_HEIGHT_DIP - STATUSBAR_HEIGHT_DIP - CANVAS_PAD_DIP * 2.0).max(40.0);
        let doc_w = self.doc.base_image.width.max(1) as f32;
        let doc_h = self.doc.base_image.height.max(1) as f32;
        let zoom = self.zoom_override.unwrap_or_else(|| self.fit_zoom());
        let drawn_w = doc_w * zoom;
        let drawn_h = doc_h * zoom;
        let mut base_ox = (win_w - drawn_w) * 0.5;
        if self.zoom_override.is_none() {
            base_ox = base_ox.max(CANVAS_PAD_DIP);
        }
        let base_oy = TOOLBAR_HEIGHT_DIP + ((avail_h - drawn_h) * 0.5 + CANVAS_PAD_DIP);
        (base_ox + self.pan_dip.0, base_oy + self.pan_dip.1, zoom)
    }

    fn doc_to_dip(&self, pt: PointF) -> (f32, f32) {
        let (ox, oy, zoom) = self.canvas_transform();
        (ox + pt.x * zoom, oy + pt.y * zoom)
    }

    fn dip_to_doc_unclamped(&self, x_dip: f32, y_dip: f32) -> PointF {
        let (ox, oy, zoom) = self.canvas_transform();
        PointF {
            x: (x_dip - ox) / zoom,
            y: (y_dip - oy) / zoom,
        }
    }

    fn dip_to_doc(&self, x_dip: f32, y_dip: f32) -> Option<PointF> {
        let (_, win_h) = self.window_dip_size();
        if y_dip < TOOLBAR_HEIGHT_DIP || y_dip > (win_h - STATUSBAR_HEIGHT_DIP) {
            return None;
        }
        let raw = self.dip_to_doc_unclamped(x_dip, y_dip);
        let doc_w = self.doc.base_image.width as f32;
        let doc_h = self.doc.base_image.height as f32;
        Some(PointF {
            x: raw.x.clamp(0.0, doc_w),
            y: raw.y.clamp(0.0, doc_h),
        })
    }

    fn zoom_around_dip(&mut self, anchor_x_dip: f32, anchor_y_dip: f32, factor: f32) {
        let (old_ox, old_oy, old_zoom) = self.canvas_transform();
        let new_zoom = (old_zoom * factor).clamp(MIN_MANUAL_ZOOM, MAX_MANUAL_ZOOM);
        if (new_zoom - old_zoom).abs() < 0.0001 {
            return;
        }
        let doc_x = (anchor_x_dip - old_ox) / old_zoom;
        let doc_y = (anchor_y_dip - old_oy) / old_zoom;
        self.zoom_override = Some(new_zoom);
        let (cur_ox, cur_oy, _) = self.canvas_transform();
        let desired_ox = anchor_x_dip - doc_x * new_zoom;
        let desired_oy = anchor_y_dip - doc_y * new_zoom;
        self.pan_dip.0 += desired_ox - cur_ox;
        self.pan_dip.1 += desired_oy - cur_oy;
    }

    fn reset_zoom(&mut self) {
        self.zoom_override = None;
        self.pan_dip = (0.0, 0.0);
    }

    fn reconcile_selection(&mut self) {
        if let Some(sel_id) = self.selected_id {
            if !self.doc.annotations.iter().any(|a| a.id() == sel_id) {
                self.selected_id = None;
            }
        }
    }

    fn toolbar_layout(
        &self,
    ) -> (
        D2D_RECT_F,
        f32,
        f32,
        Vec<(ToolbarItem, &'static str, D2D_RECT_F)>,
    ) {
        let (win_w, _) = self.window_dip_size();
        let mut items = Vec::new();
        let tools = [
            ActiveTool::Select,
            ActiveTool::Arrow,
            ActiveTool::Rect,
            ActiveTool::Ellipse,
            ActiveTool::Line,
            ActiveTool::Freehand,
            ActiveTool::Highlighter,
            ActiveTool::Text,
            ActiveTool::StepBadge,
            ActiveTool::Redaction,
            ActiveTool::Crop,
        ];

        let tray_left = 12.0f32;
        let tray_top = 8.0f32;
        let tray_bottom = 48.0f32;
        let mut x = tray_left + 4.0;
        let btn_top = 12.0f32;
        let btn_h = 32.0f32;
        for tool in tools {
            items.push((
                ToolbarItem::Tool(tool),
                "",
                D2D_RECT_F {
                    left: x,
                    top: btn_top,
                    right: x + 32.0,
                    bottom: btn_top + btn_h,
                },
            ));
            x += 34.0;
        }
        let tray_rect = D2D_RECT_F {
            left: tray_left,
            top: tray_top,
            right: x + 2.0,
            bottom: tray_bottom,
        };
        x = tray_rect.right + 10.0;
        let div1_x = x;
        x += 10.0;

        // Color swatches (24x24 hitboxes)
        for (idx, _) in PALETTE.iter().enumerate() {
            items.push((
                ToolbarItem::Color(idx),
                "",
                D2D_RECT_F {
                    left: x,
                    top: btn_top + 4.0,
                    right: x + 24.0,
                    bottom: btn_top + 28.0,
                },
            ));
            x += 25.0;
        }

        x += 6.0;
        let div2_x = x;
        x += 10.0;

        // Stroke selector trigger pill (90x30)
        items.push((
            ToolbarItem::StrokeTrigger,
            "",
            D2D_RECT_F {
                left: x,
                top: btn_top + 1.0,
                right: x + 90.0,
                bottom: btn_top + 31.0,
            },
        ));
        x += 92.0;

        if self.active_tool == ActiveTool::Redaction
            || self.private_deferred
            || self.doc.has_pending_redactions()
        {
            x += 6.0;
            let lbl = match self.redaction_preset {
                RedactionPreset::Solid => "Sólido",
                RedactionPreset::Mosaic => "Mosaico",
            };
            items.push((
                ToolbarItem::ToggleRedactionStyle,
                lbl,
                D2D_RECT_F {
                    left: x,
                    top: btn_top,
                    right: x + 84.0,
                    bottom: btn_top + btn_h,
                },
            ));
            x += 88.0;
        }

        // Right-aligned action cluster
        let show_clear_crop = self.doc.crop_rect.is_some();
        let show_drag = !self.private_deferred && !self.doc.has_pending_redactions();
        let show_confirm = self.private_deferred || self.doc.has_pending_redactions();

        let mut right_w = 30.0 + 3.0 + 30.0 + 10.0 + 68.0 + 6.0 + 84.0; // Undo + Redo + gap + Ruta + Copiar
        if show_clear_crop {
            right_w += 104.0 + 6.0;
        }
        if show_drag {
            right_w += 92.0 + 6.0;
        }
        if show_confirm {
            right_w += 104.0 + 6.0;
        }

        let mut rx = (win_w - 12.0 - right_w).max(x + 10.0);

        items.push((
            ToolbarItem::Undo,
            "",
            D2D_RECT_F {
                left: rx,
                top: btn_top + 1.0,
                right: rx + 30.0,
                bottom: btn_top + 31.0,
            },
        ));
        rx += 33.0;
        items.push((
            ToolbarItem::Redo,
            "",
            D2D_RECT_F {
                left: rx,
                top: btn_top + 1.0,
                right: rx + 30.0,
                bottom: btn_top + 31.0,
            },
        ));
        rx += 39.0;

        let mut add_right = |item: ToolbarItem, label: &'static str, w: f32| {
            items.push((
                item,
                label,
                D2D_RECT_F {
                    left: rx,
                    top: btn_top,
                    right: rx + w,
                    bottom: btn_top + btn_h,
                },
            ));
            rx += w + 6.0;
        };

        if show_clear_crop {
            add_right(ToolbarItem::ClearCrop, "Quitar recorte", 104.0);
        }
        add_right(ToolbarItem::CopyPath, "Ruta", 68.0);
        if show_drag {
            add_right(ToolbarItem::DragFile, "Arrastrar", 92.0);
        }
        if show_confirm {
            add_right(ToolbarItem::CopyImage, "Copiar", 84.0);
            add_right(ToolbarItem::ConfirmPrivate, "Confirmar", 104.0);
        } else {
            add_right(ToolbarItem::CopyImage, "Copiar", 84.0);
        }

        (tray_rect, div1_x, div2_x, items)
    }

    fn toolbar_buttons(&self) -> Vec<(ToolbarItem, &'static str, D2D_RECT_F)> {
        self.toolbar_layout().3
    }

    fn is_item_enabled(&self, item: ToolbarItem) -> bool {
        match item {
            ToolbarItem::Undo => self.commands.undo_len() > 0,
            ToolbarItem::Redo => self.commands.redo_len() > 0,
            _ => true,
        }
    }

    fn tooltip_for_item(&self, item: ToolbarItem) -> (&'static str, Option<&'static str>) {
        match item {
            ToolbarItem::Tool(ActiveTool::Select) => ("Seleccionar", Some("V")),
            ToolbarItem::Tool(ActiveTool::Text) => ("Texto", Some("T")),
            ToolbarItem::Tool(ActiveTool::Arrow) => ("Flecha", Some("A")),
            ToolbarItem::Tool(ActiveTool::Rect) => ("Rectángulo", Some("R")),
            ToolbarItem::Tool(ActiveTool::Ellipse) => ("Elipse", Some("O")),
            ToolbarItem::Tool(ActiveTool::Line) => ("Línea", Some("L")),
            ToolbarItem::Tool(ActiveTool::Freehand) => ("Lápiz", Some("P")),
            ToolbarItem::Tool(ActiveTool::Highlighter) => ("Resaltador", Some("H")),
            ToolbarItem::Tool(ActiveTool::StepBadge) => ("Pasos numerados", Some("N")),
            ToolbarItem::Tool(ActiveTool::Redaction) => ("Censura", Some("B")),
            ToolbarItem::Tool(ActiveTool::Crop) => ("Recortar", Some("C")),
            ToolbarItem::Color(0) => ("Rojo", None),
            ToolbarItem::Color(1) => ("Amarillo", None),
            ToolbarItem::Color(2) => ("Verde", None),
            ToolbarItem::Color(3) => ("Azul", None),
            ToolbarItem::Color(4) => ("Violeta", None),
            ToolbarItem::Color(_) => ("Blanco", None),
            ToolbarItem::StrokeTrigger => ("Grosor de trazo", Some("[ ]")),
            ToolbarItem::ToggleRedactionStyle => match self.redaction_preset {
                RedactionPreset::Solid => ("Cambiar censura a Mosaico", None),
                RedactionPreset::Mosaic => ("Cambiar censura a Sólido", None),
            },
            ToolbarItem::Undo => ("Deshacer", Some("Ctrl+Z")),
            ToolbarItem::Redo => ("Rehacer", Some("Ctrl+Y")),
            ToolbarItem::ClearCrop => ("Quitar recorte", None),
            ToolbarItem::CopyImage => ("Copiar imagen", Some("Ctrl+C")),
            ToolbarItem::CopyPath => ("Copiar ruta", None),
            ToolbarItem::DragFile => ("Arrastrar archivo", None),
            ToolbarItem::ConfirmPrivate => ("Confirmar y publicar", Some("Enter")),
        }
    }

    fn set_stroke_px(&mut self, px: f32, commit_to_selected: bool) {
        let snapped = clamp_snap_stroke_px(px);
        self.stroke_px = snapped;
        if commit_to_selected {
            if let Some(sel_id) = self.selected_id {
                if let Some(before) = self.doc.annotations.iter().find(|a| a.id() == sel_id).cloned()
                {
                    let after = before.with_stroke_px(snapped);
                    if after != before {
                        self.apply_command(EditCommand::ReplaceAnnotation { before, after });
                    }
                }
            }
        }
    }

    fn adjust_stroke_px(&mut self, delta: f32) {
        self.set_stroke_px(self.stroke_px + delta, true);
    }

    fn stroke_popover_layout(&self) -> Option<StrokePopoverLayout> {
        if !self.stroke_popover_open {
            return None;
        }
        let trigger = self
            .toolbar_buttons()
            .into_iter()
            .find(|(item, _, _)| *item == ToolbarItem::StrokeTrigger)?
            .2;
        let (win_w, _) = self.window_dip_size();
        let pop_w = 248.0f32;
        let pop_h = 148.0f32;
        let trigger_cx = (trigger.left + trigger.right) * 0.5;
        let left = (trigger_cx - pop_w * 0.5).clamp(12.0, (win_w - pop_w - 12.0).max(12.0));
        let top = trigger.bottom + 8.0;
        let panel = D2D_RECT_F {
            left,
            top,
            right: left + pop_w,
            bottom: top + pop_h,
        };

        let header_y = top + 10.0;
        let inc_btn = D2D_RECT_F {
            left: panel.right - 12.0 - 22.0,
            top: header_y,
            right: panel.right - 12.0,
            bottom: header_y + 22.0,
        };
        let value_rect = D2D_RECT_F {
            left: inc_btn.left - 54.0,
            top: header_y,
            right: inc_btn.left - 4.0,
            bottom: header_y + 22.0,
        };
        let dec_btn = D2D_RECT_F {
            left: value_rect.left - 24.0,
            top: header_y,
            right: value_rect.left - 2.0,
            bottom: header_y + 22.0,
        };
        let preview_rect = D2D_RECT_F {
            left: left + 12.0,
            top: header_y + 30.0,
            right: panel.right - 12.0,
            bottom: header_y + 58.0,
        };
        let slider_hit = D2D_RECT_F {
            left: left + 10.0,
            top: preview_rect.bottom + 6.0,
            right: panel.right - 10.0,
            bottom: preview_rect.bottom + 34.0,
        };
        let track_left = left + 18.0;
        let track_right = panel.right - 18.0;
        let track_cy = (slider_hit.top + slider_hit.bottom) * 0.5;

        let preset_top = slider_hit.bottom + 6.0;
        let preset_h = 30.0f32;
        let gap = 4.0f32;
        let inner_w = pop_w - 24.0;
        let pill_w = (inner_w - gap * 4.0) / 5.0;
        let mut presets = [(0.0f32, D2D_RECT_F::default()); 5];
        for (i, &val) in STROKE_PRESETS.iter().enumerate() {
            let px_left = left + 12.0 + i as f32 * (pill_w + gap);
            presets[i] = (
                val,
                D2D_RECT_F {
                    left: px_left,
                    top: preset_top,
                    right: px_left + pill_w,
                    bottom: preset_top + preset_h,
                },
            );
        }

        Some(StrokePopoverLayout {
            panel,
            dec_btn,
            value_rect,
            inc_btn,
            preview_rect,
            slider_hit,
            track_left,
            track_right,
            track_cy,
            presets,
        })
    }

    fn hit_test_stroke_popover(&self, x_dip: f32, y_dip: f32) -> Option<StrokePopoverItem> {
        let layout = self.stroke_popover_layout()?;
        if !point_in_rect(x_dip, y_dip, layout.panel) {
            return None;
        }
        if point_in_rect(x_dip, y_dip, layout.dec_btn) {
            return Some(StrokePopoverItem::Decrement);
        }
        if point_in_rect(x_dip, y_dip, layout.inc_btn) {
            return Some(StrokePopoverItem::Increment);
        }
        if point_in_rect(x_dip, y_dip, layout.slider_hit) {
            return Some(StrokePopoverItem::Slider);
        }
        for (i, (_, rect)) in layout.presets.iter().enumerate() {
            if point_in_rect(x_dip, y_dip, *rect) {
                return Some(StrokePopoverItem::Preset(i));
            }
        }
        Some(StrokePopoverItem::Background)
    }

    fn stroke_from_slider_x(&self, x_dip: f32) -> f32 {
        let Some(layout) = self.stroke_popover_layout() else {
            return self.stroke_px;
        };
        let span = (layout.track_right - layout.track_left).max(1.0);
        let t = ((x_dip - layout.track_left) / span).clamp(0.0, 1.0);
        clamp_snap_stroke_px(MIN_STROKE_PX + t * (MAX_STROKE_PX - MIN_STROKE_PX))
    }

    fn hit_test_toolbar(&self, x_dip: f32, y_dip: f32) -> Option<ToolbarItem> {
        if y_dip > TOOLBAR_HEIGHT_DIP {
            return None;
        }
        for (item, _, rect) in self.toolbar_buttons() {
            if point_in_rect(x_dip, y_dip, rect) {
                return Some(item);
            }
        }
        None
    }

    fn ensure_base_bitmap(&mut self, preview_doc: &Document) -> Result<&ID2D1Bitmap1, CoreError> {
        if self.base_bmp_dirty || self.cached_base_bmp.is_none() {
            let bmp = build_base_bitmap(&self.d2d_context, preview_doc, true)?;
            self.cached_base_bmp = Some(bmp);
            self.base_bmp_dirty = false;
        }
        Ok(self.cached_base_bmp.as_ref().expect("cached base bitmap"))
    }

    fn build_preview_document(&self) -> Document {
        let mut doc = self.doc.clone();
        if let Some(ref draft) = self.drag {
            let color = PALETTE[self.color_idx];
            match draft {
                DragDraft::TwoPoint { tool, start, end } => match tool {
                    ActiveTool::Arrow => doc.annotations.push(Annotation::Arrow {
                        id: AnnotationId::new_v7(),
                        start: *start,
                        end: *end,
                        stroke_px: self.stroke_px,
                        color,
                    }),
                    ActiveTool::Rect | ActiveTool::Ellipse | ActiveTool::Line => {
                        let kind = match tool {
                            ActiveTool::Rect => ShapeKind::Rect,
                            ActiveTool::Ellipse => ShapeKind::Ellipse,
                            _ => ShapeKind::Line,
                        };
                        doc.annotations.push(Annotation::Shape {
                            id: AnnotationId::new_v7(),
                            kind,
                            bounds: RectF {
                                left: start.x,
                                top: start.y,
                                right: end.x,
                                bottom: end.y,
                            },
                            stroke_px: self.stroke_px,
                            fill: None,
                            color,
                        });
                    }
                    ActiveTool::Redaction => {
                        doc.redactions.push(RedactionRegion {
                            id: AnnotationId::new_v7(),
                            rect: PhysicalRect {
                                left: start.x.min(end.x).round() as i32,
                                top: start.y.min(end.y).round() as i32,
                                right: start.x.max(end.x).round() as i32,
                                bottom: start.y.max(end.y).round() as i32,
                            },
                            style: self.redaction_preset.to_style(),
                        });
                    }
                    ActiveTool::Crop => {
                        let l = start.x.min(end.x).round() as i32;
                        let t = start.y.min(end.y).round() as i32;
                        let r = start.x.max(end.x).round() as i32;
                        let b = start.y.max(end.y).round() as i32;
                        if r - l >= 4 && b - t >= 4 {
                            doc.crop_rect = Some(PhysicalRect {
                                left: l,
                                top: t,
                                right: r,
                                bottom: b,
                            });
                        }
                    }
                    _ => {}
                },
                DragDraft::Poly { tool, points } => {
                    if *tool == ActiveTool::Highlighter {
                        doc.annotations.push(Annotation::Highlighter {
                            id: AnnotationId::new_v7(),
                            points: points.clone(),
                            stroke_px: highlighter_stroke_from_base(self.stroke_px),
                            color: ColorRgba8::new(color.r, color.g, color.b, 110),
                        });
                    } else {
                        doc.annotations.push(Annotation::Freehand {
                            id: AnnotationId::new_v7(),
                            points: points.clone(),
                            stroke_px: self.stroke_px,
                            color,
                        });
                    }
                }
                DragDraft::MoveAnnotation { current, .. }
                | DragDraft::ResizeAnnotation { current, .. } => {
                    if let Some(slot_ann) =
                        doc.annotations.iter_mut().find(|a| a.id() == current.id())
                    {
                        *slot_ann = current.clone();
                    }
                }
                DragDraft::StrokeSlider {
                    current_selected: Some(current),
                    ..
                } => {
                    if let Some(slot_ann) =
                        doc.annotations.iter_mut().find(|a| a.id() == current.id())
                    {
                        *slot_ann = current.clone();
                    }
                }
                DragDraft::Pan { .. }
                | DragDraft::StrokeSlider {
                    current_selected: None,
                    ..
                } => {}
            }
        }
        doc
    }

    fn render(&mut self) -> Result<(), CoreError> {
        let preview_doc = self.build_preview_document();
        let force_redaction_preview = !preview_doc.redactions.is_empty();
        if force_redaction_preview {
            self.base_bmp_dirty = true;
        }
        let _ = self.ensure_base_bitmap(&preview_doc)?;
        let base_bmp = self.cached_base_bmp.clone().expect("base bmp");
        if force_redaction_preview
            && matches!(
                self.drag,
                Some(DragDraft::TwoPoint {
                    tool: ActiveTool::Redaction,
                    ..
                })
            )
        {
            // Ensure final redaction clears dirty flag after drag finishes
            self.base_bmp_dirty = true;
        }

        let back_buffer: IDXGISurface = unsafe {
            self.swapchain
                .GetBuffer(0)
                .map_err(|e| CoreError::DeviceLost(format!("editor GetBuffer: {e:?}")))?
        };
        let target_props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: self.dpi as f32,
            dpiY: self.dpi as f32,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let target_bmp = unsafe {
            self.d2d_context
                .CreateBitmapFromDxgiSurface(&back_buffer, Some(&target_props))
                .map_err(|e| CoreError::DeviceLost(format!("editor CreateBitmap: {e:?}")))?
        };

        let scale = self.dpi.max(96) as f32 / 96.0;
        let win_w = self.width_px as f32 / scale;
        let win_h = self.height_px as f32 / scale;
        let (ox, oy, zoom) = self.canvas_transform();

        let surface_brush = create_brush(&self.d2d_context, COLOR_BG_SURFACE_SOLID)?;
        let elev_brush = create_brush(&self.d2d_context, COLOR_BG_ELEVATED)?;
        let hover_brush = create_brush(&self.d2d_context, COLOR_BG_ELEVATED_HOVER)?;
        let ghost_hover = create_brush(&self.d2d_context, COLOR_GHOST_HOVER)?;
        let accent_brush = create_brush(&self.d2d_context, COLOR_ACCENT)?;
        let accent_hover_brush = create_brush(&self.d2d_context, COLOR_ACCENT_HOVER)?;
        let accent_bright = create_brush(&self.d2d_context, COLOR_ACCENT_BRIGHT)?;
        let accent_tint = create_brush(&self.d2d_context, COLOR_ACCENT_TINT)?;
        let accent_border = create_brush(&self.d2d_context, COLOR_ACCENT_BORDER)?;
        let border_brush = create_brush(&self.d2d_context, COLOR_BORDER_SUBTLE)?;
        let border_strong = create_brush(&self.d2d_context, COLOR_BORDER_STRONG)?;
        let text_brush = create_brush(&self.d2d_context, COLOR_TEXT_PRIMARY)?;
        let secondary_brush = create_brush(&self.d2d_context, COLOR_TEXT_SECONDARY)?;
        let muted_brush = create_brush(&self.d2d_context, COLOR_TEXT_MUTED)?;
        let disabled_brush = create_brush(&self.d2d_context, COLOR_TEXT_DISABLED)?;
        let success_brush = create_brush(&self.d2d_context, COLOR_SUCCESS)?;
        let warning_brush = create_brush(&self.d2d_context, COLOR_WARNING)?;
        let warning_tint = create_brush(&self.d2d_context, COLOR_WARNING_TINT)?;
        let warning_border = create_brush(&self.d2d_context, COLOR_WARNING_BORDER)?;
        let dot_brush = create_brush(&self.d2d_context, COLOR_CANVAS_DOT)?;
        let doc_frame_brush = create_brush(
            &self.d2d_context,
            D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.11,
            },
        )?;

        let btn_fmt = create_text_format(
            &self.dwrite,
            12.0,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;
        let status_fmt = create_text_format(
            &self.dwrite,
            11.5,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;
        let status_right_fmt = create_text_format(
            &self.dwrite,
            11.5,
            DWRITE_FONT_WEIGHT_MEDIUM,
            DWRITE_TEXT_ALIGNMENT_TRAILING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        )?;

        let doc_transform = Matrix3x2 {
            M11: zoom,
            M12: 0.0,
            M21: 0.0,
            M22: zoom,
            M31: ox,
            M32: oy,
        };
        let identity = Matrix3x2::identity();

        let status_top = win_h - STATUSBAR_HEIGHT_DIP;
        let canvas_clip = D2D_RECT_F {
            left: 0.0,
            top: TOOLBAR_HEIGHT_DIP,
            right: win_w,
            bottom: status_top.max(TOOLBAR_HEIGHT_DIP + 1.0),
        };
        let doc_rect_dip = D2D_RECT_F {
            left: ox,
            top: oy,
            right: ox + self.doc.base_image.width as f32 * zoom,
            bottom: oy + self.doc.base_image.height as f32 * zoom,
        };

        let (tray_rect, div1_x, div2_x, buttons) = self.toolbar_layout();
        let hovered_tooltip = self.hover_item.and_then(|it| {
            buttons
                .iter()
                .find(|(b, _, _)| *b == it)
                .map(|(_, _, r)| (it, *r))
        });

        unsafe {
            self.d2d_context.SetTarget(&target_bmp);
            self.d2d_context.SetDpi(self.dpi as f32, self.dpi as f32);
            self.d2d_context.BeginDraw();
            self.d2d_context.Clear(Some(&COLOR_CANVAS_BG));

            // Canvas document in fitted/manual zoom & pan, clipped between toolbar & status bar
            self.d2d_context
                .PushAxisAlignedClip(&canvas_clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

            // Subtle 28px studio dot grid
            let step = 28.0f32;
            let mut gx = 14.0f32;
            while gx < win_w {
                let mut gy = TOOLBAR_HEIGHT_DIP + 14.0;
                while gy < status_top {
                    self.d2d_context.FillRectangle(
                        &D2D_RECT_F {
                            left: gx - 0.75,
                            top: gy - 0.75,
                            right: gx + 0.75,
                            bottom: gy + 0.75,
                        },
                        &dot_brush,
                    );
                    gy += step;
                }
                gx += step;
            }

            let _ = draw_soft_shadow(&self.d2d_context, doc_rect_dip, 2.0, 16.0);

            self.d2d_context.SetTransform(&doc_transform);
            let render_res = render_document(
                &self.d2d_context,
                &self.dwrite,
                &base_bmp,
                &preview_doc,
                RenderMode::Interactive,
            );
            self.d2d_context.SetTransform(&identity);
            self.d2d_context
                .DrawRectangle(&doc_rect_dip, &doc_frame_brush, 1.0, None);

            if render_res.is_ok() {
                if let Some(sel_id) = self.selected_id {
                    if let Some(ann) = preview_doc.annotations.iter().find(|a| a.id() == sel_id) {
                        draw_selection_overlay(
                            &self.d2d_context,
                            self,
                            ann,
                            &accent_bright,
                            &text_brush,
                            &surface_brush,
                        );
                    }
                }
            }
            self.d2d_context.PopAxisAlignedClip();
            render_res?;

            // Top Toolbar
            self.d2d_context.FillRectangle(
                &D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: win_w,
                    bottom: TOOLBAR_HEIGHT_DIP,
                },
                &surface_brush,
            );
            self.d2d_context.DrawLine(
                D2D_POINT_2F {
                    x: 0.0,
                    y: TOOLBAR_HEIGHT_DIP,
                },
                D2D_POINT_2F {
                    x: win_w,
                    y: TOOLBAR_HEIGHT_DIP,
                },
                &border_brush,
                1.0,
                None,
            );

            // Recessed tool tray pill
            let tray_rr = D2D1_ROUNDED_RECT {
                rect: tray_rect,
                radiusX: 10.0,
                radiusY: 10.0,
            };
            self.d2d_context.FillRoundedRectangle(&tray_rr, &elev_brush);
            self.d2d_context
                .DrawRoundedRectangle(&tray_rr, &border_brush, 1.0, None);

            let _ = draw_vertical_divider(&self.d2d_context, div1_x, 14.0, 42.0);
            let _ = draw_vertical_divider(&self.d2d_context, div2_x, 14.0, 42.0);

            for (item, label, rect) in buttons {
                let enabled = self.is_item_enabled(item);
                let hovered = enabled && self.hover_item == Some(item);
                match item {
                    ToolbarItem::Color(idx) => {
                        let c = PALETTE[idx];
                        let sw_brush = create_brush(
                            &self.d2d_context,
                            D2D1_COLOR_F {
                                r: f32::from(c.r) / 255.0,
                                g: f32::from(c.g) / 255.0,
                                b: f32::from(c.b) / 255.0,
                                a: 1.0,
                            },
                        )?;
                        let cx = (rect.left + rect.right) * 0.5;
                        let cy = (rect.top + rect.bottom) * 0.5;
                        let selected = self.color_idx == idx;
                        if selected {
                            self.d2d_context.DrawEllipse(
                                &D2D1_ELLIPSE {
                                    point: D2D_POINT_2F { x: cx, y: cy },
                                    radiusX: 10.0,
                                    radiusY: 10.0,
                                },
                                &text_brush,
                                1.75,
                                None,
                            );
                        } else if hovered {
                            self.d2d_context.DrawEllipse(
                                &D2D1_ELLIPSE {
                                    point: D2D_POINT_2F { x: cx, y: cy },
                                    radiusX: 10.0,
                                    radiusY: 10.0,
                                },
                                &border_strong,
                                1.25,
                                None,
                            );
                        }
                        self.d2d_context.FillEllipse(
                            &D2D1_ELLIPSE {
                                point: D2D_POINT_2F { x: cx, y: cy },
                                radiusX: 7.0,
                                radiusY: 7.0,
                            },
                            &sw_brush,
                        );
                    }
                    ToolbarItem::StrokeTrigger => {
                        let open = self.stroke_popover_open;
                        let rr = D2D1_ROUNDED_RECT {
                            rect,
                            radiusX: 8.0,
                            radiusY: 8.0,
                        };
                        if open {
                            self.d2d_context.FillRoundedRectangle(&rr, &accent_tint);
                            self.d2d_context
                                .DrawRoundedRectangle(&rr, &accent_border, 1.0, None);
                        } else {
                            self.d2d_context.FillRoundedRectangle(
                                &rr,
                                if hovered { &hover_brush } else { &elev_brush },
                            );
                            self.d2d_context.DrawRoundedRectangle(
                                &rr,
                                if hovered {
                                    &border_strong
                                } else {
                                    &border_brush
                                },
                                1.0,
                                None,
                            );
                        }

                        let cy = (rect.top + rect.bottom) * 0.5;
                        let c = PALETTE[self.color_idx];
                        let sample_brush = create_brush(
                            &self.d2d_context,
                            D2D1_COLOR_F {
                                r: f32::from(c.r) / 255.0,
                                g: f32::from(c.g) / 255.0,
                                b: f32::from(c.b) / 255.0,
                                a: 1.0,
                            },
                        )?;
                        let sample_style = create_round_stroke(&self.d2d_context)?;
                        let sample_w = (self.stroke_px * 0.85).clamp(1.2, 6.5);
                        self.d2d_context.DrawLine(
                            D2D_POINT_2F {
                                x: rect.left + 10.0,
                                y: cy,
                            },
                            D2D_POINT_2F {
                                x: rect.left + 25.0,
                                y: cy,
                            },
                            &sample_brush,
                            sample_w,
                            &sample_style,
                        );

                        let lbl = format_stroke_px(self.stroke_px);
                        draw_aligned_text(
                            &self.d2d_context,
                            &self.dwrite,
                            &lbl,
                            &btn_fmt,
                            D2D_RECT_F {
                                left: rect.left + 31.0,
                                top: rect.top,
                                right: rect.right - 18.0,
                                bottom: rect.bottom,
                            },
                            if open { &accent_bright } else { &text_brush },
                        );

                        let chev_x = rect.right - 11.5;
                        let chev_brush = if open {
                            &accent_bright
                        } else if hovered {
                            &text_brush
                        } else {
                            &secondary_brush
                        };
                        let (cy_a, cy_b) = if open {
                            (cy + 1.5, cy - 1.5)
                        } else {
                            (cy - 1.5, cy + 1.5)
                        };
                        self.d2d_context.DrawLine(
                            D2D_POINT_2F {
                                x: chev_x - 3.2,
                                y: cy_a,
                            },
                            D2D_POINT_2F { x: chev_x, y: cy_b },
                            chev_brush,
                            1.4,
                            &sample_style,
                        );
                        self.d2d_context.DrawLine(
                            D2D_POINT_2F { x: chev_x, y: cy_b },
                            D2D_POINT_2F {
                                x: chev_x + 3.2,
                                y: cy_a,
                            },
                            chev_brush,
                            1.4,
                            &sample_style,
                        );
                    }
                    ToolbarItem::Tool(t) => {
                        let active = t == self.active_tool;
                        let rr = D2D1_ROUNDED_RECT {
                            rect,
                            radiusX: 7.0,
                            radiusY: 7.0,
                        };
                        if active {
                            self.d2d_context.FillRoundedRectangle(&rr, &accent_tint);
                            self.d2d_context
                                .DrawRoundedRectangle(&rr, &accent_border, 1.0, None);
                        } else if hovered {
                            self.d2d_context.FillRoundedRectangle(&rr, &ghost_hover);
                        }
                        let icon = match t {
                            ActiveTool::Select => UiIcon::Select,
                            ActiveTool::Text => UiIcon::Text,
                            ActiveTool::Arrow => UiIcon::Arrow,
                            ActiveTool::Rect => UiIcon::Rect,
                            ActiveTool::Ellipse => UiIcon::Ellipse,
                            ActiveTool::Line => UiIcon::Line,
                            ActiveTool::Freehand => UiIcon::Freehand,
                            ActiveTool::Highlighter => UiIcon::Highlighter,
                            ActiveTool::StepBadge => UiIcon::StepBadge,
                            ActiveTool::Redaction => UiIcon::Redaction,
                            ActiveTool::Crop => UiIcon::Crop,
                        };
                        let brush = if active {
                            &accent_bright
                        } else if hovered {
                            &text_brush
                        } else {
                            &secondary_brush
                        };
                        let _ = draw_icon(
                            &self.d2d_context,
                            icon,
                            (rect.left + rect.right) * 0.5,
                            (rect.top + rect.bottom) * 0.5,
                            16.0,
                            brush,
                        );
                    }
                    ToolbarItem::Undo | ToolbarItem::Redo => {
                        let rr = D2D1_ROUNDED_RECT {
                            rect,
                            radiusX: 7.0,
                            radiusY: 7.0,
                        };
                        if hovered {
                            self.d2d_context.FillRoundedRectangle(&rr, &ghost_hover);
                        }
                        let icon = if item == ToolbarItem::Undo {
                            UiIcon::Undo
                        } else {
                            UiIcon::Redo
                        };
                        let brush = if !enabled {
                            &disabled_brush
                        } else if hovered {
                            &text_brush
                        } else {
                            &secondary_brush
                        };
                        let _ = draw_icon(
                            &self.d2d_context,
                            icon,
                            (rect.left + rect.right) * 0.5,
                            (rect.top + rect.bottom) * 0.5,
                            15.0,
                            brush,
                        );
                    }
                    ToolbarItem::ToggleRedactionStyle => {
                        let is_mosaic = self.redaction_preset == RedactionPreset::Mosaic;
                        let rr = D2D1_ROUNDED_RECT {
                            rect,
                            radiusX: 8.0,
                            radiusY: 8.0,
                        };
                        self.d2d_context.FillRoundedRectangle(
                            &rr,
                            if hovered { &hover_brush } else { &elev_brush },
                        );
                        self.d2d_context.DrawRoundedRectangle(
                            &rr,
                            if is_mosaic {
                                &warning_border
                            } else {
                                &border_brush
                            },
                            1.0,
                            None,
                        );
                        let cy = (rect.top + rect.bottom) * 0.5;
                        let _ = draw_icon(
                            &self.d2d_context,
                            UiIcon::Redaction,
                            rect.left + 15.0,
                            cy,
                            14.0,
                            if is_mosaic {
                                &warning_brush
                            } else {
                                &secondary_brush
                            },
                        );
                        draw_aligned_text(
                            &self.d2d_context,
                            &self.dwrite,
                            label,
                            &btn_fmt,
                            D2D_RECT_F {
                                left: rect.left + 26.0,
                                top: rect.top,
                                right: rect.right - 6.0,
                                bottom: rect.bottom,
                            },
                            &text_brush,
                        );
                    }
                    ToolbarItem::ClearCrop => {
                        let rr = D2D1_ROUNDED_RECT {
                            rect,
                            radiusX: 8.0,
                            radiusY: 8.0,
                        };
                        self.d2d_context.FillRoundedRectangle(
                            &rr,
                            if hovered { &hover_brush } else { &warning_tint },
                        );
                        self.d2d_context
                            .DrawRoundedRectangle(&rr, &warning_border, 1.0, None);
                        let cy = (rect.top + rect.bottom) * 0.5;
                        let _ = draw_icon(
                            &self.d2d_context,
                            UiIcon::ClearCrop,
                            rect.left + 14.0,
                            cy,
                            13.0,
                            &warning_brush,
                        );
                        draw_aligned_text(
                            &self.d2d_context,
                            &self.dwrite,
                            label,
                            &btn_fmt,
                            D2D_RECT_F {
                                left: rect.left + 25.0,
                                top: rect.top,
                                right: rect.right - 6.0,
                                bottom: rect.bottom,
                            },
                            &text_brush,
                        );
                    }
                    ToolbarItem::CopyPath | ToolbarItem::DragFile => {
                        let rr = D2D1_ROUNDED_RECT {
                            rect,
                            radiusX: 8.0,
                            radiusY: 8.0,
                        };
                        self.d2d_context.FillRoundedRectangle(
                            &rr,
                            if hovered { &hover_brush } else { &elev_brush },
                        );
                        self.d2d_context.DrawRoundedRectangle(
                            &rr,
                            if hovered {
                                &border_strong
                            } else {
                                &border_brush
                            },
                            1.0,
                            None,
                        );
                        let icon = if item == ToolbarItem::CopyPath {
                            UiIcon::Path
                        } else {
                            UiIcon::Drag
                        };
                        let cy = (rect.top + rect.bottom) * 0.5;
                        let _ = draw_icon(
                            &self.d2d_context,
                            icon,
                            rect.left + 15.0,
                            cy,
                            13.5,
                            &secondary_brush,
                        );
                        draw_aligned_text(
                            &self.d2d_context,
                            &self.dwrite,
                            label,
                            &btn_fmt,
                            D2D_RECT_F {
                                left: rect.left + 27.0,
                                top: rect.top,
                                right: rect.right - 6.0,
                                bottom: rect.bottom,
                            },
                            &text_brush,
                        );
                    }
                    ToolbarItem::CopyImage => {
                        let is_primary =
                            !self.private_deferred && !self.doc.has_pending_redactions();
                        let rr = D2D1_ROUNDED_RECT {
                            rect,
                            radiusX: 8.0,
                            radiusY: 8.0,
                        };
                        if is_primary {
                            self.d2d_context.FillRoundedRectangle(
                                &rr,
                                if hovered {
                                    &accent_hover_brush
                                } else {
                                    &accent_brush
                                },
                            );
                        } else {
                            self.d2d_context.FillRoundedRectangle(
                                &rr,
                                if hovered { &hover_brush } else { &elev_brush },
                            );
                            self.d2d_context
                                .DrawRoundedRectangle(&rr, &border_brush, 1.0, None);
                        }
                        let cy = (rect.top + rect.bottom) * 0.5;
                        let _ = draw_icon(
                            &self.d2d_context,
                            UiIcon::Copy,
                            rect.left + 16.0,
                            cy,
                            14.0,
                            if is_primary {
                                &text_brush
                            } else {
                                &secondary_brush
                            },
                        );
                        draw_aligned_text(
                            &self.d2d_context,
                            &self.dwrite,
                            label,
                            &btn_fmt,
                            D2D_RECT_F {
                                left: rect.left + 29.0,
                                top: rect.top,
                                right: rect.right - 6.0,
                                bottom: rect.bottom,
                            },
                            &text_brush,
                        );
                    }
                    ToolbarItem::ConfirmPrivate => {
                        let rr = D2D1_ROUNDED_RECT {
                            rect,
                            radiusX: 8.0,
                            radiusY: 8.0,
                        };
                        let cta_fill = create_brush(
                            &self.d2d_context,
                            if hovered {
                                D2D1_COLOR_F {
                                    r: 0.086,
                                    g: 0.639,
                                    b: 0.290,
                                    a: 1.0,
                                }
                            } else {
                                COLOR_SUCCESS
                            },
                        )?;
                        self.d2d_context.FillRoundedRectangle(&rr, &cta_fill);
                        let cy = (rect.top + rect.bottom) * 0.5;
                        let _ = draw_icon(
                            &self.d2d_context,
                            UiIcon::Check,
                            rect.left + 16.0,
                            cy,
                            14.5,
                            &text_brush,
                        );
                        draw_aligned_text(
                            &self.d2d_context,
                            &self.dwrite,
                            label,
                            &btn_fmt,
                            D2D_RECT_F {
                                left: rect.left + 29.0,
                                top: rect.top,
                                right: rect.right - 6.0,
                                bottom: rect.bottom,
                            },
                            &text_brush,
                        );
                    }
                }
            }

            // Bottom status strip
            let zoom_pct = (zoom * 100.0).round() as u32;
            let zoom_label = if self.zoom_override.is_some() {
                format!("{zoom_pct}%")
            } else {
                format!("Ajustar ({zoom_pct}%)")
            };
            self.d2d_context.FillRectangle(
                &D2D_RECT_F {
                    left: 0.0,
                    top: status_top,
                    right: win_w,
                    bottom: win_h,
                },
                &surface_brush,
            );
            self.d2d_context.DrawLine(
                D2D_POINT_2F {
                    x: 0.0,
                    y: status_top,
                },
                D2D_POINT_2F {
                    x: win_w,
                    y: status_top,
                },
                &border_brush,
                1.0,
                None,
            );

            let right_readout = format!(
                "{} × {} px  ·  {zoom_label}",
                self.doc.base_image.width, self.doc.base_image.height
            );
            let right_w = (measure_text_width(&self.dwrite, &right_readout, &status_right_fmt)
                + 16.0)
                .clamp(120.0, 260.0);

            let dot_color = if self.private_deferred || self.doc.has_pending_redactions() {
                &warning_brush
            } else {
                &success_brush
            };
            self.d2d_context.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: 16.0,
                        y: status_top + STATUSBAR_HEIGHT_DIP * 0.5,
                    },
                    radiusX: 3.5,
                    radiusY: 3.5,
                },
                dot_color,
            );

            let left_banner = if self.private_deferred {
                "Modo privado: censurá o editá y pulsá Confirmar (Enter) o Ctrl+C".to_string()
            } else if self.doc.has_pending_redactions() {
                "Censuras pendientes: auto-copia pausada hasta confirmar (Enter o Ctrl+C)"
                    .to_string()
            } else if self.status_hint
                == format!(
                    "{}x{} px",
                    self.doc.base_image.width, self.doc.base_image.height
                )
            {
                "Ctrl+rueda zoom · Espacio+drag pan · Ctrl+0 ajustar · Del borrar".to_string()
            } else {
                self.status_hint.clone()
            };

            draw_aligned_text(
                &self.d2d_context,
                &self.dwrite,
                &left_banner,
                &status_fmt,
                D2D_RECT_F {
                    left: 26.0,
                    top: status_top,
                    right: (win_w - right_w - 16.0).max(80.0),
                    bottom: win_h,
                },
                if self.private_deferred || self.doc.has_pending_redactions() {
                    &warning_brush
                } else {
                    &muted_brush
                },
            );
            draw_aligned_text(
                &self.d2d_context,
                &self.dwrite,
                &right_readout,
                &status_right_fmt,
                D2D_RECT_F {
                    left: (win_w - right_w - 12.0).max(40.0),
                    top: status_top,
                    right: win_w - 14.0,
                    bottom: win_h,
                },
                &secondary_brush,
            );

            // Floating hover tooltip drawn above canvas (suppressed when stroke popover is open)
            if !self.stroke_popover_open {
                if let Some((item, anchor)) = hovered_tooltip {
                    let (lbl, sc) = self.tooltip_for_item(item);
                    let _ = draw_tooltip_pill(
                        &self.d2d_context,
                        &self.dwrite,
                        anchor,
                        lbl,
                        sc,
                        win_w,
                    );
                }
            }

            if let Some(pop_layout) = self.stroke_popover_layout() {
                let _ = draw_stroke_popover(&self.d2d_context, &self.dwrite, self, &pop_layout);
            }

            self.d2d_context
                .EndDraw(None, None)
                .map_err(|e| CoreError::DeviceLost(format!("editor EndDraw: {e:?}")))?;
            self.d2d_context.SetTarget(None);
            self.swapchain
                .Present(0, DXGI_PRESENT(0))
                .ok()
                .map_err(|e| CoreError::DeviceLost(format!("editor Present: {e:?}")))?;
        }
        Ok(())
    }

    fn apply_command(&mut self, cmd: EditCommand) {
        let touches_redaction = cmd.involves_redaction();
        self.commands.apply(&mut self.doc, cmd);
        if touches_redaction {
            self.base_bmp_dirty = true;
        }
    }
}

impl Drop for EditorSlot {
    fn drop(&mut self) {
        if let Some(edit) = self.active_edit.take() {
            cleanup_editor_edit(edit, false, HWND::default());
        }
        unsafe {
            if !self.edit_bg_brush.is_invalid() {
                let _ = DeleteObject(self.edit_bg_brush);
            }
        }
    }
}

pub struct EditorWindow {
    slot: Rc<RefCell<EditorSlot>>,
}

impl EditorWindow {
    pub fn open(
        bundle: &AdapterBundle,
        session: &ActiveEditorSession,
        redaction_preset: RedactionPreset,
    ) -> Result<Self, CoreError> {
        register_editor_class();
        register_edit_host_class();

        let dpi = unsafe { GetDpiForSystem() }.max(96);
        let scale = dpi as f32 / 96.0;

        let mut work = RECT::default();
        unsafe {
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some((&mut work as *mut RECT).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
        }
        let max_w_dip = ((work.right - work.left) as f32 / scale - 48.0).max(860.0);
        let max_h_dip = ((work.bottom - work.top) as f32 / scale - 48.0).max(560.0);

        let desired_w_dip =
            (session.document.base_image.width as f32 + 64.0).clamp(1160.0, max_w_dip);
        let desired_h_dip = (session.document.base_image.height as f32
            + TOOLBAR_HEIGHT_DIP
            + STATUSBAR_HEIGHT_DIP
            + 64.0)
            .clamp(580.0, max_h_dip);

        let w_px = (desired_w_dip * scale).round() as i32;
        let h_px = (desired_h_dip * scale).round() as i32;
        let x_px = work.left + ((work.right - work.left - w_px) / 2).max(0);
        let y_px = work.top + ((work.bottom - work.top - h_px) / 2).max(0);

        let hinstance: HINSTANCE = unsafe {
            GetModuleHandleW(None)
                .map_err(|e| CoreError::CaptureUnsupported(format!("GetModuleHandleW: {e:?}")))?
        }
        .into();

        let title = if session.private_deferred {
            w!("Snipping Tool Rust — Editor (Modo privado)")
        } else {
            w!("Snipping Tool Rust — Editor")
        };

        let hwnd = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("SnipAppEditorClass"),
                title,
                WS_OVERLAPPEDWINDOW,
                x_px,
                y_px,
                w_px,
                h_px,
                None,
                None,
                hinstance,
                None,
            )
            .map_err(|e| CoreError::CaptureUnsupported(format!("CreateWindowExW editor: {e:?}")))?
        };
        apply_modern_window_chrome(hwnd, true);

        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(hwnd, &mut client);
        }
        let cw = (client.right - client.left).max(1) as u32;
        let ch = (client.bottom - client.top).max(1) as u32;
        let win_dpi = unsafe { GetDpiForWindow(hwnd) }.max(dpi).max(96);

        let swap_desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: cw,
            Height: ch,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_NONE,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            Flags: 0,
        };

        let swapchain = unsafe {
            bundle
                .dxgi_factory
                .CreateSwapChainForHwnd(&bundle.d3d_device, hwnd, &swap_desc, None, None)
                .map_err(|e| CoreError::DeviceLost(format!("editor swapchain: {e:?}")))?
        };
        let d2d_dc: ID2D1DeviceContext = unsafe {
            bundle
                .d2d_device
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)
                .map_err(|e| CoreError::DeviceLost(format!("editor dc: {e:?}")))?
        };
        let dwrite: IDWriteFactory = unsafe {
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| CoreError::DeviceLost(format!("editor dwrite: {e:?}")))?
        };

        let initial_tool = if session.private_deferred {
            ActiveTool::Redaction
        } else {
            ActiveTool::Arrow
        };

        let slot = Rc::new(RefCell::new(EditorSlot {
            hwnd,
            dpi: win_dpi,
            width_px: cw,
            height_px: ch,
            swapchain,
            d2d_context: d2d_dc,
            dwrite,
            doc: session.document.clone(),
            commands: CommandStack::new(),
            private_deferred: session.private_deferred,
            redaction_preset,
            active_tool: initial_tool,
            selected_id: None,
            color_idx: 0,
            stroke_px: DEFAULT_STROKE_PX,
            zoom_override: None,
            pan_dip: (0.0, 0.0),
            space_down: false,
            cached_base_bmp: None,
            base_bmp_dirty: true,
            drag: None,
            active_edit: None,
            edit_bg_brush: unsafe { CreateSolidBrush(COLORREF(0x0020_1A18)) },
            hover_item: None,
            stroke_popover_open: false,
            hover_popover: None,
            status_hint: format!(
                "{}x{} px",
                session.document.base_image.width, session.document.base_image.height
            ),
            pending_events: Vec::new(),
        }));

        let raw = Rc::into_raw(Rc::clone(&slot));
        unsafe {
            SetWindowLongPtrW(hwnd, GWL_USERDATA, raw as isize);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(hwnd);
        }
        slot.borrow_mut().render()?;

        Ok(Self { slot })
    }

    pub fn push_into_session(&self, session: &mut ActiveEditorSession) {
        let s = self.slot.borrow();
        session.document.crop_rect = s.doc.crop_rect;
        session.document.redactions = s.doc.redactions.clone();
        session.document.annotations = s.doc.annotations.clone();
        session.document.base_image = s.doc.base_image.clone();
        if s.commands.is_dirty() {
            // Mirror dirty state into coordinator's CommandStack without rewriting history vector
            session.commands.apply(
                &mut Document::new(s.doc.capture_id, s.doc.base_image.clone()),
                EditCommand::SetCrop(s.doc.crop_rect),
            );
        }
    }

    pub fn pull_after_publish(&self, session: &ActiveEditorSession) {
        let mut s = self.slot.borrow_mut();
        s.private_deferred = session.private_deferred;
        s.doc.base_image = session.document.base_image.clone();
        if s.doc.redactions.len() != session.document.redactions.len() {
            s.doc.redactions = session.document.redactions.clone();
            s.commands.clear_redaction_history_on_burn();
            s.base_bmp_dirty = true;
        }
        s.commands.mark_saved();
        let _ = s.render();
    }

    pub fn set_status_hint(&self, hint: impl Into<String>) {
        let mut s = self.slot.borrow_mut();
        s.status_hint = hint.into();
        let _ = s.render();
    }

    pub fn set_redaction_preset(&self, preset: RedactionPreset) {
        self.slot.borrow_mut().redaction_preset = preset;
    }

    pub fn drain_events(&self) -> Vec<EditorEvent> {
        let mut s = self.slot.borrow_mut();
        std::mem::take(&mut s.pending_events)
    }

    pub fn commit_open_text_if_any(&self) {
        commit_active_edit_slot(&self.slot, true, false);
    }
}

impl Drop for EditorWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseCapture();
        }
        let hwnd = self.slot.borrow().hwnd;
        unsafe {
            let ptr = SetWindowLongPtrW(hwnd, GWL_USERDATA, 0);
            let _ = DestroyWindow(hwnd);
            if ptr != 0 {
                drop(Rc::from_raw(ptr as *const RefCell<EditorSlot>));
            }
        }
    }
}

enum TextEditCommit {
    None,
    Add(Annotation),
    Replace {
        before: Annotation,
        after: Annotation,
    },
    Remove(Annotation),
}

fn cleanup_editor_edit(edit: EditorActiveEdit, commit: bool, refocus_hwnd: HWND) -> TextEditCommit {
    unsafe {
        let state_ptr =
            SetWindowLongPtrW(edit.edit_hwnd, GWL_USERDATA, 0) as *mut EditSubclassState;
        if !state_ptr.is_null() {
            let state = Box::from_raw(state_ptr);
            if let Some(orig) = state.orig_proc {
                SetWindowLongPtrW(
                    edit.edit_hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_WNDPROC,
                    orig as usize as isize,
                );
            }
        }
    }

    let result = if commit {
        let content = read_window_text(edit.edit_hwnd).replace("\r\n", "\n");
        let non_empty = !content.trim().is_empty();
        match edit.editing_existing {
            Some(before) => {
                if non_empty {
                    if let Annotation::Text {
                        id,
                        rect,
                        font_size_px,
                        color,
                        bg,
                        ..
                    } = &before
                    {
                        let after = Annotation::Text {
                            id: *id,
                            rect: *rect,
                            content,
                            font_size_px: *font_size_px,
                            color: *color,
                            bg: *bg,
                        };
                        if after != before {
                            TextEditCommit::Replace { before, after }
                        } else {
                            TextEditCommit::None
                        }
                    } else {
                        TextEditCommit::None
                    }
                } else {
                    TextEditCommit::Remove(before)
                }
            }
            None if non_empty => TextEditCommit::Add(Annotation::Text {
                id: AnnotationId::new_v7(),
                rect: RectF {
                    left: edit.doc_point.x,
                    top: edit.doc_point.y,
                    right: edit.doc_point.x + edit.doc_box_w,
                    bottom: edit.doc_point.y + edit.doc_box_h,
                },
                content,
                font_size_px: edit.font_size_doc,
                color: ColorRgba8::new(255, 255, 255, 255),
                bg: text_bg_for_color(edit.color),
            }),
            None => TextEditCommit::None,
        }
    } else {
        TextEditCommit::None
    };

    unsafe {
        let host_ptr = SetWindowLongPtrW(edit.host_hwnd, GWL_USERDATA, 0) as *mut EditHostState;
        let _ = DestroyWindow(edit.edit_hwnd);
        let _ = DestroyWindow(edit.host_hwnd);
        if !host_ptr.is_null() {
            drop(Box::from_raw(host_ptr));
        }
        if !edit.hfont.is_invalid() {
            let _ = DeleteObject(edit.hfont);
        }
        if !refocus_hwnd.0.is_null() {
            let _ = SetFocus(refocus_hwnd);
            let _ = InvalidateRect(refocus_hwnd, None, false);
        }
    }

    result
}

fn commit_active_edit_slot(slot_rc: &Rc<RefCell<EditorSlot>>, commit: bool, restore_focus: bool) {
    let (taken, editor_hwnd) = {
        let mut s = slot_rc.borrow_mut();
        (s.active_edit.take(), s.hwnd)
    };
    if let Some(edit) = taken {
        let target = if restore_focus {
            editor_hwnd
        } else {
            HWND::default()
        };
        match cleanup_editor_edit(edit, commit, target) {
            TextEditCommit::Add(ann) => {
                slot_rc
                    .borrow_mut()
                    .apply_command(EditCommand::AddAnnotation(ann));
            }
            TextEditCommit::Replace { before, after } => {
                slot_rc
                    .borrow_mut()
                    .apply_command(EditCommand::ReplaceAnnotation { before, after });
            }
            TextEditCommit::Remove(before) => {
                let mut s = slot_rc.borrow_mut();
                if let Some((index, _)) = CommandStack::find_annotation(&s.doc, before.id()) {
                    s.apply_command(EditCommand::RemoveAnnotation {
                        index,
                        annotation: before,
                    });
                }
            }
            TextEditCommit::None => {}
        }
        let _ = slot_rc.borrow_mut().render();
    }
}

fn find_text_annotation_at(doc: &Document, pt: PointF) -> Option<Annotation> {
    doc.annotations.iter().rev().find_map(|ann| match ann {
        Annotation::Text { rect, .. }
            if pt.x >= rect.left - 8.0
                && pt.x <= rect.right + 8.0
                && pt.y >= rect.top - 8.0
                && pt.y <= rect.bottom + 8.0 =>
        {
            Some(ann.clone())
        }
        _ => None,
    })
}

fn spawn_editor_text(
    slot_rc: &Rc<RefCell<EditorSlot>>,
    doc_point: PointF,
    existing: Option<Annotation>,
) -> Result<(), CoreError> {
    commit_active_edit_slot(slot_rc, true, false);
    register_edit_host_class();

    let (editor_hwnd, dpi, ox, oy, zoom, bg_brush, palette_color, stroke_px) = {
        let s = slot_rc.borrow();
        let (ox, oy, zoom) = s.canvas_transform();
        (
            s.hwnd,
            s.dpi,
            ox,
            oy,
            zoom,
            s.edit_bg_brush,
            PALETTE[s.color_idx],
            s.stroke_px,
        )
    };

    let (anchor, doc_box_w, doc_box_h, font_size_doc, initial_text, color) = match &existing {
        Some(Annotation::Text {
            rect,
            content,
            font_size_px,
            color,
            ..
        }) => (
            PointF {
                x: rect.left,
                y: rect.top,
            },
            (rect.right - rect.left).max(200.0),
            (rect.bottom - rect.top).max(60.0),
            *font_size_px,
            content.clone(),
            *color,
        ),
        _ => (
            doc_point,
            240.0f32,
            68.0f32,
            text_font_size_from_stroke(stroke_px),
            String::new(),
            palette_color,
        ),
    };

    let scale = dpi.max(96) as f32 / 96.0;
    let canvas_x_dip = ox + anchor.x * zoom;
    let canvas_y_dip = oy + anchor.y * zoom;
    let x_px = (canvas_x_dip * scale).round() as i32;
    let y_px = (canvas_y_dip * scale).round() as i32;
    let w_px = (doc_box_w * zoom * scale).round().clamp(140.0, 520.0) as i32;
    let h_px = (doc_box_h * zoom * scale).round().clamp(44.0, 240.0) as i32;
    let font_height = -((font_size_doc * zoom * scale).round().clamp(12.0, 48.0) as i32);

    let mut screen_tl = POINT { x: x_px, y: y_px };
    unsafe {
        let _ = ClientToScreen(editor_hwnd, &mut screen_tl);
    }

    let hinstance: HINSTANCE = unsafe {
        GetModuleHandleW(None)
            .map_err(|e| CoreError::CaptureUnsupported(format!("GetModuleHandleW: {e:?}")))?
    }
    .into();

    let host_state = Box::into_raw(Box::new(EditHostState { bg_brush }));
    let host_hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("SnipEditorEditHostClass"),
            w!(""),
            WS_POPUP | WS_VISIBLE,
            screen_tl.x,
            screen_tl.y,
            w_px,
            h_px,
            editor_hwnd,
            None,
            hinstance,
            Some(host_state.cast()),
        )
        .map_err(|e| CoreError::CaptureUnsupported(format!("CreateWindowExW edit host: {e:?}")))?
    };
    apply_modern_window_chrome(host_hwnd, false);
    unsafe {
        SetWindowLongPtrW(host_hwnd, GWL_USERDATA, host_state as isize);
    }

    let edit_hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("EDIT"),
            w!(""),
            WS_CHILD
                | WS_VISIBLE
                | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(
                    (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32,
                ),
            2,
            2,
            (w_px - 4).max(16),
            (h_px - 4).max(16),
            host_hwnd,
            windows::Win32::UI::WindowsAndMessaging::HMENU(EDIT_CTRL_ID as *mut c_void),
            hinstance,
            None,
        )
        .map_err(|e| CoreError::CaptureUnsupported(format!("CreateWindowExW EDIT: {e:?}")))?
    };

    let hfont = unsafe {
        CreateFontW(
            font_height,
            0,
            0,
            0,
            600,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            DEFAULT_QUALITY.0 as u32,
            FF_SWISS.0 as u32,
            w!("Segoe UI"),
        )
    };
    unsafe {
        SendMessageW(
            edit_hwnd,
            windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
            WPARAM(hfont.0 as usize),
            LPARAM(1),
        );
        SendMessageW(
            edit_hwnd,
            EM_SETMARGINS,
            WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize),
            LPARAM(6),
        );
        if !initial_text.is_empty() {
            let win_text = initial_text.replace("\r\n", "\n").replace('\n', "\r\n");
            let hstr = HSTRING::from(win_text);
            let _ = SetWindowTextW(edit_hwnd, &hstr);
        }
        let _ = MoveWindow(
            edit_hwnd,
            2,
            2,
            (w_px - 4).max(16),
            (h_px - 4).max(16),
            true,
        );
    }

    let orig_ptr = unsafe {
        SetWindowLongPtrW(
            edit_hwnd,
            windows::Win32::UI::WindowsAndMessaging::GWLP_WNDPROC,
            editor_edit_subclass_proc as *const () as usize as isize,
        )
    };
    let orig_proc = if orig_ptr != 0 {
        Some(unsafe {
            std::mem::transmute::<
                isize,
                unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
            >(orig_ptr)
        })
    } else {
        None
    };

    let sub_state = Box::into_raw(Box::new(EditSubclassState {
        editor_hwnd,
        orig_proc,
    }));
    unsafe {
        SetWindowLongPtrW(edit_hwnd, GWL_USERDATA, sub_state as isize);
        let _ = SetFocus(edit_hwnd);
    }

    slot_rc.borrow_mut().active_edit = Some(EditorActiveEdit {
        host_hwnd,
        edit_hwnd,
        hfont,
        font_height_px: font_height,
        doc_point: anchor,
        doc_box_w,
        doc_box_h,
        font_size_doc,
        color,
        editing_existing: existing,
    });

    Ok(())
}

fn read_window_text(hwnd: HWND) -> String {
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (len + 1) as usize];
    let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..copied.max(0) as usize])
}

fn register_editor_class() {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| unsafe {
        let hinstance: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(editor_wnd_proc),
            hInstance: hinstance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: w!("SnipAppEditorClass"),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    });
}

fn register_edit_host_class() {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| unsafe {
        let hinstance: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(editor_edit_host_wnd_proc),
            hInstance: hinstance,
            lpszClassName: w!("SnipEditorEditHostClass"),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    });
}

unsafe extern "system" fn editor_edit_host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_PAINT {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let ptr = GetWindowLongPtrW(hwnd, GWL_USERDATA) as *const EditHostState;
        if !ptr.is_null() {
            let _ = FillRect(hdc, &rc, (*ptr).bg_brush);
        }
        let accent_brush = CreateSolidBrush(COLORREF(0x00F6_823B));
        let _ = FrameRect(hdc, &rc, accent_brush);
        let _ = DeleteObject(accent_brush);
        let _ = EndPaint(hwnd, &ps);
        return LRESULT(0);
    }
    if msg == WM_CTLCOLOREDIT {
        let hdc = windows::Win32::Graphics::Gdi::HDC(wparam.0 as *mut c_void);
        windows::Win32::Graphics::Gdi::SetTextColor(hdc, COLORREF(0x00F7_F5F4));
        windows::Win32::Graphics::Gdi::SetBkColor(hdc, COLORREF(0x0020_1A18));
        let ptr = GetWindowLongPtrW(hwnd, GWL_USERDATA) as *const EditHostState;
        if !ptr.is_null() {
            return LRESULT((*ptr).bg_brush.0 as isize);
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn editor_edit_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWL_USERDATA) as *const EditSubclassState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = &*ptr;
    let editor_hwnd = state.editor_hwnd;
    let orig_proc = state.orig_proc;

    if msg == WM_KEYDOWN {
        let key = wparam.0 as u16;
        let ctrl_down = (GetKeyState(i32::from(VK_CONTROL.0)) as u16 & 0x8000) != 0;
        if (key == VK_RETURN.0 && ctrl_down) || key == VK_ESCAPE.0 {
            let slot_ptr =
                GetWindowLongPtrW(editor_hwnd, GWL_USERDATA) as *const RefCell<EditorSlot>;
            if !slot_ptr.is_null() {
                let slot_rc = Rc::from_raw(slot_ptr);
                commit_active_edit_slot(&slot_rc, key == VK_RETURN.0, true);
                let _ = Rc::into_raw(slot_rc);
                return LRESULT(0);
            }
        }
    }

    if msg == WM_CHAR && wparam.0 == 0x0A {
        return LRESULT(0);
    }

    if let Some(orig) = orig_proc {
        return CallWindowProcW(Some(orig), hwnd, msg, wparam, lparam);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn editor_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        return LRESULT(0);
    }

    let slot_ptr = GetWindowLongPtrW(hwnd, GWL_USERDATA) as *const RefCell<EditorSlot>;
    if !slot_ptr.is_null() {
        let slot_rc = Rc::from_raw(slot_ptr);
        let handled = match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                let _ = slot_rc.borrow_mut().render();
                let _ = EndPaint(hwnd, &ps);
                Some(LRESULT(0))
            }
            WM_SIZE => {
                let nw = (lparam.0 & 0xffff) as u16 as u32;
                let nh = ((lparam.0 >> 16) & 0xffff) as u16 as u32;
                if nw > 0 && nh > 0 {
                    let mut s = slot_rc.borrow_mut();
                    s.width_px = nw;
                    s.height_px = nh;
                    s.dpi = GetDpiForWindow(hwnd).max(s.dpi).max(96);
                    s.d2d_context.SetTarget(None);
                    let _ = s.swapchain.ResizeBuffers(
                        2,
                        nw,
                        nh,
                        DXGI_FORMAT_B8G8R8A8_UNORM,
                        DXGI_SWAP_CHAIN_FLAG(0),
                    );
                    sync_active_edit_geometry(&mut s);
                    let _ = s.render();
                }
                Some(LRESULT(0))
            }
            WM_MOVE => {
                let mut s = slot_rc.borrow_mut();
                sync_active_edit_geometry(&mut s);
                Some(LRESULT(0))
            }
            WM_ACTIVATE => {
                let state = (wparam.0 & 0xffff) as u32;
                if state == WA_INACTIVE {
                    let other_hwnd = lparam.0;
                    let is_own_edit = {
                        let s = slot_rc.borrow();
                        s.active_edit.as_ref().is_some_and(|e| {
                            e.host_hwnd.0 as isize == other_hwnd
                                || e.edit_hwnd.0 as isize == other_hwnd
                        })
                    };
                    if !is_own_edit {
                        commit_active_edit_slot(&slot_rc, true, false);
                        let mut s = slot_rc.borrow_mut();
                        s.space_down = false;
                        s.stroke_popover_open = false;
                        s.hover_popover = None;
                        s.pending_events.push(EditorEvent::WindowDeactivated);
                    }
                }
                Some(LRESULT(0))
            }
            WM_MBUTTONDOWN => {
                let has_edit = slot_rc.borrow().active_edit.is_some();
                if has_edit {
                    commit_active_edit_slot(&slot_rc, true, true);
                }
                let x_px = (lparam.0 & 0xffff) as i16 as f32;
                let y_px = ((lparam.0 >> 16) & 0xffff) as i16 as f32;
                let mut s = slot_rc.borrow_mut();
                let scale = s.dpi.max(96) as f32 / 96.0;
                let x_dip = x_px / scale;
                let y_dip = y_px / scale;
                s.drag = Some(DragDraft::Pan {
                    start_dip: (x_dip, y_dip),
                    start_pan: s.pan_dip,
                });
                let _ = SetCapture(hwnd);
                let _ = SetFocus(hwnd);
                Some(LRESULT(0))
            }
            WM_MBUTTONUP => {
                let mut s = slot_rc.borrow_mut();
                if matches!(s.drag, Some(DragDraft::Pan { .. })) {
                    s.drag = None;
                    let _ = ReleaseCapture();
                    let _ = s.render();
                    Some(LRESULT(0))
                } else {
                    None
                }
            }
            WM_MOUSEWHEEL => {
                let delta_raw = ((wparam.0 >> 16) as i16) as f32 / 120.0;
                let mut pt_client = POINT {
                    x: (lparam.0 & 0xffff) as i16 as i32,
                    y: ((lparam.0 >> 16) & 0xffff) as i16 as i32,
                };
                let _ = ScreenToClient(hwnd, &mut pt_client);
                let ctrl_down = (GetKeyState(i32::from(VK_CONTROL.0)) as u16 & 0x8000) != 0;
                let shift_down = (GetKeyState(i32::from(VK_SHIFT.0)) as u16 & 0x8000) != 0;
                let mut s = slot_rc.borrow_mut();
                let scale = s.dpi.max(96) as f32 / 96.0;
                let x_dip = pt_client.x as f32 / scale;
                let y_dip = pt_client.y as f32 / scale;
                let over_stroke_ui = s.hit_test_stroke_popover(x_dip, y_dip).is_some()
                    || s.hit_test_toolbar(x_dip, y_dip) == Some(ToolbarItem::StrokeTrigger);
                if over_stroke_ui {
                    let steps = if delta_raw >= 0.0 { 1.0 } else { -1.0 };
                    s.adjust_stroke_px(steps * STROKE_STEP_PX);
                    let _ = s.render();
                } else {
                    if ctrl_down {
                        let factor = if delta_raw > 0.0 {
                            1.15_f32.powf(delta_raw)
                        } else {
                            (1.0 / 1.15_f32).powf(-delta_raw)
                        };
                        s.zoom_around_dip(x_dip, y_dip, factor);
                    } else if shift_down {
                        s.pan_dip.0 += delta_raw * 48.0;
                    } else {
                        s.pan_dip.1 += delta_raw * 48.0;
                    }
                    sync_active_edit_geometry(&mut s);
                    let _ = s.render();
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONDBLCLK => {
                let x_px = (lparam.0 & 0xffff) as i16 as f32;
                let y_px = ((lparam.0 >> 16) & 0xffff) as i16 as f32;
                let (x_dip, y_dip) = {
                    let s = slot_rc.borrow();
                    let scale = s.dpi.max(96) as f32 / 96.0;
                    (x_px / scale, y_px / scale)
                };
                let text_hit = {
                    let s = slot_rc.borrow();
                    if s.active_tool == ActiveTool::Select {
                        s.dip_to_doc(x_dip, y_dip)
                            .and_then(|pt| find_text_annotation_at(&s.doc, pt).map(|ann| (pt, ann)))
                    } else {
                        None
                    }
                };
                if let Some((pt, ann)) = text_hit {
                    let _ = spawn_editor_text(&slot_rc, pt, Some(ann));
                    Some(LRESULT(0))
                } else {
                    None
                }
            }
            WM_LBUTTONDOWN => {
                // Clicking inside canvas commits any open EDIT text first
                let has_edit = slot_rc.borrow().active_edit.is_some();
                if has_edit {
                    commit_active_edit_slot(&slot_rc, true, true);
                }

                let x_px = (lparam.0 & 0xffff) as i16 as f32;
                let y_px = ((lparam.0 >> 16) & 0xffff) as i16 as f32;
                let (x_dip, y_dip) = {
                    let s = slot_rc.borrow();
                    let scale = s.dpi.max(96) as f32 / 96.0;
                    (x_px / scale, y_px / scale)
                };

                let popover_was_open = slot_rc.borrow().stroke_popover_open;
                if popover_was_open {
                    let pop_hit = slot_rc.borrow().hit_test_stroke_popover(x_dip, y_dip);
                    if let Some(pop_item) = pop_hit {
                        let mut s = slot_rc.borrow_mut();
                        match pop_item {
                            StrokePopoverItem::Decrement => {
                                s.adjust_stroke_px(-STROKE_STEP_PX);
                            }
                            StrokePopoverItem::Increment => {
                                s.adjust_stroke_px(STROKE_STEP_PX);
                            }
                            StrokePopoverItem::Preset(idx) => {
                                if let Some(&val) = STROKE_PRESETS.get(idx) {
                                    s.set_stroke_px(val, true);
                                }
                            }
                            StrokePopoverItem::Slider => {
                                let px = s.stroke_from_slider_x(x_dip);
                                s.stroke_px = px;
                                let before_selected = s.selected_id.and_then(|id| {
                                    s.doc.annotations.iter().find(|a| a.id() == id).cloned()
                                });
                                let current_selected =
                                    before_selected.as_ref().map(|ann| ann.with_stroke_px(px));
                                s.drag = Some(DragDraft::StrokeSlider {
                                    before_selected,
                                    current_selected,
                                });
                                let _ = SetCapture(hwnd);
                            }
                            StrokePopoverItem::Background => {}
                        }
                        let _ = s.render();
                        let _ = SetFocus(hwnd);
                    } else {
                        {
                            let mut s = slot_rc.borrow_mut();
                            s.stroke_popover_open = false;
                            s.hover_popover = None;
                        }
                        let toolbar_hit = slot_rc.borrow().hit_test_toolbar(x_dip, y_dip);
                        if toolbar_hit == Some(ToolbarItem::StrokeTrigger) {
                            let _ = slot_rc.borrow_mut().render();
                        } else if let Some(item) = toolbar_hit {
                            handle_toolbar_click(&slot_rc, item);
                        } else {
                            let _ = slot_rc.borrow_mut().render();
                        }
                        let _ = SetFocus(hwnd);
                    }
                    Some(LRESULT(0))
                } else {
                    let toolbar_hit = slot_rc.borrow().hit_test_toolbar(x_dip, y_dip);
                if let Some(item) = toolbar_hit {
                    handle_toolbar_click(&slot_rc, item);
                    Some(LRESULT(0))
                } else if slot_rc.borrow().space_down {
                    let mut s = slot_rc.borrow_mut();
                    let start_pan = s.pan_dip;
                    s.drag = Some(DragDraft::Pan {
                        start_dip: (x_dip, y_dip),
                        start_pan,
                    });
                    let _ = SetCapture(hwnd);
                    let _ = SetFocus(hwnd);
                    Some(LRESULT(0))
                } else {
                    let (tool, doc_pt, color, stroke, zoom) = {
                        let s = slot_rc.borrow();
                        let (_, _, zoom) = s.canvas_transform();
                        (
                            s.active_tool,
                            s.dip_to_doc(x_dip, y_dip),
                            PALETTE[s.color_idx],
                            s.stroke_px,
                            zoom,
                        )
                    };
                    if let Some(pt) = doc_pt {
                        match tool {
                            ActiveTool::Select => {
                                let mut s = slot_rc.borrow_mut();
                                if let Some((before, handle)) =
                                    hit_test_selection_handle(&s, x_dip, y_dip)
                                {
                                    s.drag = Some(DragDraft::ResizeAnnotation {
                                        current: before.clone(),
                                        before,
                                        handle,
                                    });
                                    let _ = SetCapture(hwnd);
                                } else if let Some(hit_id) =
                                    s.doc.hit_test_annotation(pt, 6.0 / zoom.max(0.1))
                                {
                                    s.selected_id = Some(hit_id);
                                    if let Some(ann) =
                                        s.doc.annotations.iter().find(|a| a.id() == hit_id).cloned()
                                    {
                                        s.drag = Some(DragDraft::MoveAnnotation {
                                            current: ann.clone(),
                                            before: ann,
                                            origin_doc: pt,
                                        });
                                        let _ = SetCapture(hwnd);
                                    }
                                    let _ = s.render();
                                } else {
                                    s.selected_id = None;
                                    let _ = s.render();
                                }
                            }
                            ActiveTool::Text => {
                                let existing = find_text_annotation_at(&slot_rc.borrow().doc, pt);
                                let _ = spawn_editor_text(&slot_rc, pt, existing);
                            }
                            ActiveTool::StepBadge => {
                                let mut s = slot_rc.borrow_mut();
                                s.apply_command(EditCommand::AddAnnotation(
                                    Annotation::StepBadge {
                                        id: AnnotationId::new_v7(),
                                        center: pt,
                                        radius_px: step_badge_radius_from_stroke(stroke),
                                        color,
                                    },
                                ));
                                let _ = s.render();
                            }
                            ActiveTool::Freehand | ActiveTool::Highlighter => {
                                slot_rc.borrow_mut().drag = Some(DragDraft::Poly {
                                    tool,
                                    points: vec![pt],
                                });
                                let _ = SetCapture(hwnd);
                            }
                            _ => {
                                slot_rc.borrow_mut().drag = Some(DragDraft::TwoPoint {
                                    tool,
                                    start: pt,
                                    end: pt,
                                });
                                let _ = SetCapture(hwnd);
                            }
                        }
                    }
                    let _ = SetFocus(hwnd);
                    Some(LRESULT(0))
                }
                }
            }
            WM_SETCURSOR => {
                if (lparam.0 & 0xffff) as u32 == 1 {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let _ = ScreenToClient(hwnd, &mut pt);
                    let cursor_id = {
                        let s = slot_rc.borrow();
                        let scale = s.dpi.max(96) as f32 / 96.0;
                        let xd = pt.x as f32 / scale;
                        let yd = pt.y as f32 / scale;
                        if let Some(pop_hit) = s.hit_test_stroke_popover(xd, yd) {
                            match pop_hit {
                                StrokePopoverItem::Background => IDC_ARROW,
                                StrokePopoverItem::Decrement if s.stroke_px <= MIN_STROKE_PX => {
                                    IDC_ARROW
                                }
                                StrokePopoverItem::Increment if s.stroke_px >= MAX_STROKE_PX => {
                                    IDC_ARROW
                                }
                                _ => IDC_HAND,
                            }
                        } else if let Some(hit) = s.hit_test_toolbar(xd, yd) {
                            if s.is_item_enabled(hit) {
                                IDC_HAND
                            } else {
                                IDC_ARROW
                            }
                        } else if yd <= TOOLBAR_HEIGHT_DIP
                            || yd >= s.window_dip_size().1 - STATUSBAR_HEIGHT_DIP
                        {
                            IDC_ARROW
                        } else if s.space_down || matches!(s.drag, Some(DragDraft::Pan { .. })) {
                            IDC_SIZEALL
                        } else if s.active_tool == ActiveTool::Select {
                            IDC_ARROW
                        } else {
                            IDC_CROSS
                        }
                    };
                    if let Ok(cur) = LoadCursorW(None, cursor_id) {
                        SetCursor(cur);
                    }
                    Some(LRESULT(1))
                } else {
                    None
                }
            }
            WM_MOUSELEAVE => {
                let mut s = slot_rc.borrow_mut();
                let changed =
                    s.hover_item.take().is_some() || s.hover_popover.take().is_some();
                if changed {
                    let _ = s.render();
                }
                Some(LRESULT(0))
            }
            WM_MOUSEMOVE => {
                let x_px = (lparam.0 & 0xffff) as i16 as f32;
                let y_px = ((lparam.0 >> 16) & 0xffff) as i16 as f32;
                let (x_dip, y_dip, is_dragging) = {
                    let s = slot_rc.borrow();
                    let scale = s.dpi.max(96) as f32 / 96.0;
                    (x_px / scale, y_px / scale, s.drag.is_some())
                };
                if is_dragging {
                    let mut s = slot_rc.borrow_mut();
                    let pt_unclamped = s.dip_to_doc_unclamped(x_dip, y_dip);
                    let pt_clamped = PointF {
                        x: pt_unclamped.x.clamp(0.0, s.doc.base_image.width as f32),
                        y: pt_unclamped.y.clamp(0.0, s.doc.base_image.height as f32),
                    };
                    let mut updated_pan = false;
                    let slider_px = if matches!(s.drag, Some(DragDraft::StrokeSlider { .. })) {
                        Some(s.stroke_from_slider_x(x_dip))
                    } else {
                        None
                    };
                    if let Some(ref mut draft) = s.drag {
                        match draft {
                            DragDraft::TwoPoint { end, .. } => *end = pt_clamped,
                            DragDraft::Poly { points, .. } => {
                                if let Some(last) = points.last() {
                                    let dist2 = (pt_clamped.x - last.x).powi(2)
                                        + (pt_clamped.y - last.y).powi(2);
                                    if dist2 >= 4.0 {
                                        points.push(pt_clamped);
                                    }
                                } else {
                                    points.push(pt_clamped);
                                }
                            }
                            DragDraft::MoveAnnotation {
                                before,
                                origin_doc,
                                current,
                            } => {
                                let dx = pt_unclamped.x - origin_doc.x;
                                let dy = pt_unclamped.y - origin_doc.y;
                                *current = before.translated(dx, dy);
                            }
                            DragDraft::ResizeAnnotation {
                                before,
                                handle,
                                current,
                            } => {
                                *current = before.resized_with_handle(*handle, pt_unclamped);
                            }
                            DragDraft::Pan {
                                start_dip,
                                start_pan,
                            } => {
                                let next_pan = (
                                    start_pan.0 + (x_dip - start_dip.0),
                                    start_pan.1 + (y_dip - start_dip.1),
                                );
                                s.pan_dip = next_pan;
                                updated_pan = true;
                            }
                            DragDraft::StrokeSlider {
                                before_selected,
                                current_selected,
                            } => {
                                if let Some(px) = slider_px {
                                    *current_selected =
                                        before_selected.as_ref().map(|ann| ann.with_stroke_px(px));
                                }
                            }
                        }
                    }
                    if let Some(px) = slider_px {
                        s.stroke_px = px;
                    }
                    if updated_pan {
                        sync_active_edit_geometry(&mut s);
                    }
                    let _ = s.render();
                } else {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    let pop_hit = slot_rc.borrow().hit_test_stroke_popover(x_dip, y_dip);
                    if pop_hit.is_some() {
                        let mut s = slot_rc.borrow_mut();
                        if s.hover_popover != pop_hit || s.hover_item.is_some() {
                            s.hover_popover = pop_hit;
                            s.hover_item = None;
                            let _ = s.render();
                        }
                    } else {
                        let hit = slot_rc.borrow().hit_test_toolbar(x_dip, y_dip);
                        let mut s = slot_rc.borrow_mut();
                        if hit != s.hover_item || s.hover_popover.is_some() {
                            s.hover_item = hit;
                            s.hover_popover = None;
                            let _ = s.render();
                        }
                    }
                }
                Some(LRESULT(0))
            }
            WM_LBUTTONUP => {
                let taken_drag = slot_rc.borrow_mut().drag.take();
                if let Some(draft) = taken_drag {
                    let _ = ReleaseCapture();
                    let mut s = slot_rc.borrow_mut();
                    commit_drag_draft(&mut s, draft);
                    let _ = s.render();
                    Some(LRESULT(0))
                } else {
                    None
                }
            }
            WM_KEYUP => {
                if (wparam.0 as u16) == VK_SPACE.0 {
                    slot_rc.borrow_mut().space_down = false;
                }
                None
            }
            WM_KEYDOWN => {
                let has_edit = slot_rc.borrow().active_edit.is_some();
                if has_edit {
                    None
                } else {
                    handle_editor_keydown(&slot_rc, wparam.0 as u16)
                }
            }
            WM_CLOSE => {
                commit_active_edit_slot(&slot_rc, true, false);
                slot_rc
                    .borrow_mut()
                    .pending_events
                    .push(EditorEvent::RequestClose);
                Some(LRESULT(0))
            }
            WM_DESTROY => Some(LRESULT(0)),
            _ => None,
        };
        let _ = Rc::into_raw(slot_rc);
        if let Some(res) = handled {
            return res;
        }
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn handle_toolbar_click(slot_rc: &Rc<RefCell<EditorSlot>>, item: ToolbarItem) {
    let mut s = slot_rc.borrow_mut();
    match item {
        ToolbarItem::Tool(t) => {
            s.active_tool = t;
            if t != ActiveTool::Select {
                s.selected_id = None;
            }
        }
        ToolbarItem::Color(idx) => {
            let idx = idx.min(PALETTE.len() - 1);
            s.color_idx = idx;
            let color = PALETTE[idx];
            if let Some(sel_id) = s.selected_id {
                if let Some(before) = s.doc.annotations.iter().find(|a| a.id() == sel_id).cloned() {
                    let after = before.with_color(color);
                    if after != before {
                        s.apply_command(EditCommand::ReplaceAnnotation { before, after });
                    }
                }
            }
        }
        ToolbarItem::StrokeTrigger => {
            s.stroke_popover_open = !s.stroke_popover_open;
            s.hover_popover = None;
        }
        ToolbarItem::ToggleRedactionStyle => {
            let next = match s.redaction_preset {
                RedactionPreset::Solid => RedactionPreset::Mosaic,
                RedactionPreset::Mosaic => RedactionPreset::Solid,
            };
            s.redaction_preset = next;
            s.pending_events
                .push(EditorEvent::RedactionPresetChanged(next));
        }
        ToolbarItem::Undo => {
            let mut doc_clone = s.doc.clone();
            if s.commands.undo(&mut doc_clone) {
                s.doc = doc_clone;
                s.base_bmp_dirty = true;
                s.reconcile_selection();
            }
        }
        ToolbarItem::Redo => {
            let mut doc_clone = s.doc.clone();
            if s.commands.redo(&mut doc_clone) {
                s.doc = doc_clone;
                s.base_bmp_dirty = true;
                s.reconcile_selection();
            }
        }
        ToolbarItem::ClearCrop => {
            if s.doc.crop_rect.is_some() {
                s.apply_command(EditCommand::SetCrop(None));
            }
        }
        ToolbarItem::CopyImage => s.pending_events.push(EditorEvent::CopyImage),
        ToolbarItem::CopyPath => s.pending_events.push(EditorEvent::CopyPath),
        ToolbarItem::DragFile => s.pending_events.push(EditorEvent::DragFile),
        ToolbarItem::ConfirmPrivate => s.pending_events.push(EditorEvent::ConfirmPrivate),
    }
    let _ = s.render();
}

fn commit_drag_draft(s: &mut EditorSlot, draft: DragDraft) {
    let color = PALETTE[s.color_idx];
    let stroke = s.stroke_px;
    let preset = s.redaction_preset;

    match draft {
        DragDraft::MoveAnnotation {
            before, current, ..
        }
        | DragDraft::ResizeAnnotation {
            before, current, ..
        } => {
            if current != before {
                s.apply_command(EditCommand::ReplaceAnnotation {
                    before,
                    after: current,
                });
            }
        }
        DragDraft::Pan { .. } => {}
        DragDraft::StrokeSlider {
            before_selected: Some(before),
            current_selected: Some(after),
        } => {
            if after != before {
                s.apply_command(EditCommand::ReplaceAnnotation { before, after });
            }
        }
        DragDraft::StrokeSlider { .. } => {}
        DragDraft::TwoPoint { tool, start, end } => {
            let dx = (end.x - start.x).abs();
            let dy = (end.y - start.y).abs();
            if dx < 3.0 && dy < 3.0 {
                return;
            }
            match tool {
                ActiveTool::Arrow => {
                    s.apply_command(EditCommand::AddAnnotation(Annotation::Arrow {
                        id: AnnotationId::new_v7(),
                        start,
                        end,
                        stroke_px: stroke,
                        color,
                    }));
                }
                ActiveTool::Rect | ActiveTool::Ellipse | ActiveTool::Line => {
                    let kind = match tool {
                        ActiveTool::Rect => ShapeKind::Rect,
                        ActiveTool::Ellipse => ShapeKind::Ellipse,
                        _ => ShapeKind::Line,
                    };
                    s.apply_command(EditCommand::AddAnnotation(Annotation::Shape {
                        id: AnnotationId::new_v7(),
                        kind,
                        bounds: RectF {
                            left: start.x,
                            top: start.y,
                            right: end.x,
                            bottom: end.y,
                        },
                        stroke_px: stroke,
                        fill: None,
                        color,
                    }));
                }
                ActiveTool::Redaction => {
                    s.apply_command(EditCommand::AddRedaction(RedactionRegion {
                        id: AnnotationId::new_v7(),
                        rect: PhysicalRect {
                            left: start.x.min(end.x).round() as i32,
                            top: start.y.min(end.y).round() as i32,
                            right: start.x.max(end.x).round() as i32,
                            bottom: start.y.max(end.y).round() as i32,
                        },
                        style: preset.to_style(),
                    }));
                }
                ActiveTool::Crop => {
                    let l = start.x.min(end.x).round() as i32;
                    let t = start.y.min(end.y).round() as i32;
                    let r = start.x.max(end.x).round() as i32;
                    let b = start.y.max(end.y).round() as i32;
                    if r - l >= 8 && b - t >= 8 {
                        s.apply_command(EditCommand::SetCrop(Some(PhysicalRect {
                            left: l,
                            top: t,
                            right: r,
                            bottom: b,
                        })));
                    }
                }
                _ => {}
            }
        }
        DragDraft::Poly { tool, points } => {
            if points.len() < 2 {
                return;
            }
            if tool == ActiveTool::Highlighter {
                s.apply_command(EditCommand::AddAnnotation(Annotation::Highlighter {
                    id: AnnotationId::new_v7(),
                    points,
                    stroke_px: highlighter_stroke_from_base(stroke),
                    color: ColorRgba8::new(color.r, color.g, color.b, 110),
                }));
            } else {
                s.apply_command(EditCommand::AddAnnotation(Annotation::Freehand {
                    id: AnnotationId::new_v7(),
                    points,
                    stroke_px: stroke,
                    color,
                }));
            }
        }
    }
}

fn handle_editor_keydown(slot_rc: &Rc<RefCell<EditorSlot>>, key: u16) -> Option<LRESULT> {
    let ctrl_down = unsafe { (GetKeyState(i32::from(VK_CONTROL.0)) as u16 & 0x8000) != 0 };
    let shift_down = unsafe { (GetKeyState(i32::from(VK_SHIFT.0)) as u16 & 0x8000) != 0 };

    if !ctrl_down && key == VK_RETURN.0 {
        let edit_text_ann = {
            let s = slot_rc.borrow();
            if !s.private_deferred && !s.doc.has_pending_redactions() {
                s.selected_id
                    .and_then(|id| s.doc.annotations.iter().find(|a| a.id() == id))
                    .and_then(|ann| match ann {
                        Annotation::Text { rect, .. } => Some((
                            PointF {
                                x: rect.left,
                                y: rect.top,
                            },
                            ann.clone(),
                        )),
                        _ => None,
                    })
            } else {
                None
            }
        };
        if let Some((pt, ann)) = edit_text_ann {
            let _ = spawn_editor_text(slot_rc, pt, Some(ann));
            return Some(LRESULT(0));
        }
    }

    let mut s = slot_rc.borrow_mut();

    if ctrl_down {
        match key {
            k if k == b'Z' as u16 => {
                let mut doc_clone = s.doc.clone();
                let changed = if shift_down {
                    s.commands.redo(&mut doc_clone)
                } else {
                    s.commands.undo(&mut doc_clone)
                };
                if changed {
                    s.doc = doc_clone;
                    s.base_bmp_dirty = true;
                    s.reconcile_selection();
                    let _ = s.render();
                }
                return Some(LRESULT(0));
            }
            k if k == b'Y' as u16 => {
                let mut doc_clone = s.doc.clone();
                if s.commands.redo(&mut doc_clone) {
                    s.doc = doc_clone;
                    s.base_bmp_dirty = true;
                    s.reconcile_selection();
                    let _ = s.render();
                }
                return Some(LRESULT(0));
            }
            k if k == b'C' as u16 => {
                s.pending_events.push(EditorEvent::CopyImage);
                return Some(LRESULT(0));
            }
            k if k == b'0' as u16 || k == 0x60 => {
                s.reset_zoom();
                sync_active_edit_geometry(&mut s);
                let _ = s.render();
                return Some(LRESULT(0));
            }
            k if k == VK_OEM_PLUS.0 || k == VK_ADD.0 => {
                let (win_w, win_h) = s.window_dip_size();
                s.zoom_around_dip(
                    win_w * 0.5,
                    (TOOLBAR_HEIGHT_DIP + win_h - STATUSBAR_HEIGHT_DIP) * 0.5,
                    1.2,
                );
                sync_active_edit_geometry(&mut s);
                let _ = s.render();
                return Some(LRESULT(0));
            }
            k if k == VK_OEM_MINUS.0 || k == VK_SUBTRACT.0 => {
                let (win_w, win_h) = s.window_dip_size();
                s.zoom_around_dip(
                    win_w * 0.5,
                    (TOOLBAR_HEIGHT_DIP + win_h - STATUSBAR_HEIGHT_DIP) * 0.5,
                    1.0 / 1.2,
                );
                sync_active_edit_geometry(&mut s);
                let _ = s.render();
                return Some(LRESULT(0));
            }
            _ => {}
        }
    }

    match key {
        k if k == VK_SPACE.0 => {
            s.space_down = true;
            Some(LRESULT(0))
        }
        k if k == VK_ESCAPE.0 => {
            if s.drag.is_some() {
                s.drag = None;
                unsafe {
                    let _ = ReleaseCapture();
                }
                let _ = s.render();
            } else if s.stroke_popover_open {
                s.stroke_popover_open = false;
                s.hover_popover = None;
                let _ = s.render();
            } else if s.selected_id.is_some() {
                s.selected_id = None;
                let _ = s.render();
            } else {
                s.pending_events.push(EditorEvent::RequestClose);
            }
            Some(LRESULT(0))
        }
        k if !ctrl_down && k == VK_OEM_4.0 => {
            s.adjust_stroke_px(-STROKE_STEP_PX);
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if !ctrl_down && k == VK_OEM_6.0 => {
            s.adjust_stroke_px(STROKE_STEP_PX);
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if k == VK_DELETE.0 || k == VK_BACK.0 => {
            if delete_selected_annotation(&mut s) {
                let _ = s.render();
            }
            Some(LRESULT(0))
        }
        k if k == VK_LEFT.0 || k == VK_RIGHT.0 || k == VK_UP.0 || k == VK_DOWN.0 => {
            let step = if shift_down { 10.0 } else { 1.0 };
            let (dx, dy) = match key {
                k if k == VK_LEFT.0 => (-step, 0.0),
                k if k == VK_RIGHT.0 => (step, 0.0),
                k if k == VK_UP.0 => (0.0, -step),
                _ => (0.0, step),
            };
            if nudge_selected_annotation(&mut s, dx, dy) {
                let _ = s.render();
            }
            Some(LRESULT(0))
        }
        k if k == VK_RETURN.0 && (s.private_deferred || s.doc.has_pending_redactions()) => {
            s.pending_events.push(EditorEvent::ConfirmPrivate);
            Some(LRESULT(0))
        }
        k if k == b'V' as u16 => {
            s.active_tool = ActiveTool::Select;
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if k == b'T' as u16 => {
            s.active_tool = ActiveTool::Text;
            s.selected_id = None;
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if k == b'A' as u16 => {
            s.active_tool = ActiveTool::Arrow;
            s.selected_id = None;
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if k == b'R' as u16 => {
            s.active_tool = ActiveTool::Rect;
            s.selected_id = None;
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if k == b'O' as u16 => {
            s.active_tool = ActiveTool::Ellipse;
            s.selected_id = None;
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if k == b'L' as u16 => {
            s.active_tool = ActiveTool::Line;
            s.selected_id = None;
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if k == b'P' as u16 => {
            s.active_tool = ActiveTool::Freehand;
            s.selected_id = None;
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if k == b'H' as u16 => {
            s.active_tool = ActiveTool::Highlighter;
            s.selected_id = None;
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if k == b'N' as u16 => {
            s.active_tool = ActiveTool::StepBadge;
            s.selected_id = None;
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if k == b'B' as u16 => {
            s.active_tool = ActiveTool::Redaction;
            s.selected_id = None;
            let _ = s.render();
            Some(LRESULT(0))
        }
        k if k == b'C' as u16 => {
            s.active_tool = ActiveTool::Crop;
            s.selected_id = None;
            let _ = s.render();
            Some(LRESULT(0))
        }
        _ => None,
    }
}

fn hit_test_selection_handle(
    s: &EditorSlot,
    x_dip: f32,
    y_dip: f32,
) -> Option<(Annotation, ResizeHandle)> {
    let sel_id = s.selected_id?;
    let ann = s.doc.annotations.iter().find(|a| a.id() == sel_id)?;
    for (handle, doc_pt) in ann.handles() {
        let (hx, hy) = s.doc_to_dip(doc_pt);
        if (hx - x_dip).abs() <= HANDLE_HALF_DIP + 4.0
            && (hy - y_dip).abs() <= HANDLE_HALF_DIP + 4.0
        {
            return Some((ann.clone(), handle));
        }
    }
    None
}

fn delete_selected_annotation(s: &mut EditorSlot) -> bool {
    let Some(sel_id) = s.selected_id else {
        return false;
    };
    let Some((index, ann)) = CommandStack::find_annotation(&s.doc, sel_id) else {
        s.selected_id = None;
        return false;
    };
    let removed = ann.clone();
    s.apply_command(EditCommand::RemoveAnnotation {
        index,
        annotation: removed,
    });
    s.selected_id = None;
    true
}

fn nudge_selected_annotation(s: &mut EditorSlot, dx: f32, dy: f32) -> bool {
    let Some(sel_id) = s.selected_id else {
        return false;
    };
    let Some(before) = s.doc.annotations.iter().find(|a| a.id() == sel_id).cloned() else {
        s.selected_id = None;
        return false;
    };
    let after = before.translated(dx, dy);
    s.apply_command(EditCommand::ReplaceAnnotation { before, after });
    true
}

fn draw_selection_overlay(
    dc: &ID2D1DeviceContext,
    slot: &EditorSlot,
    ann: &Annotation,
    accent_brush: &ID2D1SolidColorBrush,
    handle_fill_brush: &ID2D1SolidColorBrush,
    halo_brush: &ID2D1SolidColorBrush,
) {
    let bbox = ann.bounding_box();
    let (l, t) = slot.doc_to_dip(PointF {
        x: bbox.left,
        y: bbox.top,
    });
    let (r, b) = slot.doc_to_dip(PointF {
        x: bbox.right,
        y: bbox.bottom,
    });
    let box_rect = D2D_RECT_F {
        left: l - 4.0,
        top: t - 4.0,
        right: r + 4.0,
        bottom: b + 4.0,
    };
    unsafe {
        dc.DrawRectangle(&box_rect, accent_brush, 1.25, None);
        for (_, pt) in ann.handles() {
            let (hx, hy) = slot.doc_to_dip(pt);
            dc.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: hx, y: hy },
                    radiusX: HANDLE_HALF_DIP + 1.5,
                    radiusY: HANDLE_HALF_DIP + 1.5,
                },
                halo_brush,
            );
            let circle = D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: hx, y: hy },
                radiusX: HANDLE_HALF_DIP,
                radiusY: HANDLE_HALF_DIP,
            };
            dc.FillEllipse(&circle, handle_fill_brush);
            dc.DrawEllipse(&circle, accent_brush, 1.75, None);
        }
    }
}

fn sync_active_edit_geometry(s: &mut EditorSlot) {
    let (ox, oy, zoom) = s.canvas_transform();
    let scale = s.dpi.max(96) as f32 / 96.0;
    let editor_hwnd = s.hwnd;
    let Some(ref mut edit) = s.active_edit else {
        return;
    };

    let canvas_x_dip = ox + edit.doc_point.x * zoom;
    let canvas_y_dip = oy + edit.doc_point.y * zoom;
    let x_px = (canvas_x_dip * scale).round() as i32;
    let y_px = (canvas_y_dip * scale).round() as i32;
    let w_px = (edit.doc_box_w * zoom * scale).round().clamp(140.0, 520.0) as i32;
    let h_px = (edit.doc_box_h * zoom * scale).round().clamp(44.0, 240.0) as i32;
    let new_font_height = -((edit.font_size_doc * zoom * scale)
        .round()
        .clamp(12.0, 48.0) as i32);

    let mut screen_tl = POINT { x: x_px, y: y_px };
    unsafe {
        let _ = ClientToScreen(editor_hwnd, &mut screen_tl);
        let _ = MoveWindow(edit.host_hwnd, screen_tl.x, screen_tl.y, w_px, h_px, true);
        let _ = MoveWindow(
            edit.edit_hwnd,
            2,
            2,
            (w_px - 4).max(16),
            (h_px - 4).max(16),
            true,
        );

        if new_font_height != edit.font_height_px {
            let new_hfont = CreateFontW(
                new_font_height,
                0,
                0,
                0,
                600,
                0,
                0,
                0,
                DEFAULT_CHARSET.0 as u32,
                OUT_DEFAULT_PRECIS.0 as u32,
                CLIP_DEFAULT_PRECIS.0 as u32,
                DEFAULT_QUALITY.0 as u32,
                FF_SWISS.0 as u32,
                w!("Segoe UI"),
            );
            if !new_hfont.is_invalid() {
                SendMessageW(
                    edit.edit_hwnd,
                    windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
                    WPARAM(new_hfont.0 as usize),
                    LPARAM(1),
                );
                if !edit.hfont.is_invalid() {
                    let _ = DeleteObject(edit.hfont);
                }
                edit.hfont = new_hfont;
                edit.font_height_px = new_font_height;
            }
        }
    }
}

fn point_in_rect(x: f32, y: f32, r: D2D_RECT_F) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

fn format_stroke_px(px: f32) -> String {
    if (px - px.round()).abs() < 0.05 {
        format!("{} px", px.round() as i32)
    } else {
        format!("{px:.1} px")
    }
}

fn format_stroke_short(px: f32) -> String {
    if (px - px.round()).abs() < 0.05 {
        format!("{}", px.round() as i32)
    } else {
        format!("{px:.1}")
    }
}

fn create_round_stroke(dc: &ID2D1DeviceContext) -> Result<ID2D1StrokeStyle, CoreError> {
    let factory: ID2D1Factory = unsafe {
        dc.GetFactory()
            .map_err(|e| CoreError::DeviceLost(format!("editor GetFactory: {e:?}")))?
    };
    let props = D2D1_STROKE_STYLE_PROPERTIES {
        startCap: D2D1_CAP_STYLE_ROUND,
        endCap: D2D1_CAP_STYLE_ROUND,
        dashCap: D2D1_CAP_STYLE_FLAT,
        lineJoin: D2D1_LINE_JOIN_ROUND,
        miterLimit: 4.0,
        dashStyle: D2D1_DASH_STYLE_SOLID,
        dashOffset: 0.0,
    };
    unsafe {
        factory
            .CreateStrokeStyle(&props, None)
            .map_err(|e| CoreError::DeviceLost(format!("editor CreateStrokeStyle: {e:?}")))
    }
}

fn draw_stroke_popover(
    dc: &ID2D1DeviceContext,
    dwrite: &IDWriteFactory,
    slot: &EditorSlot,
    layout: &StrokePopoverLayout,
) -> Result<(), CoreError> {
    draw_soft_shadow(dc, layout.panel, 12.0, 12.0)?;
    draw_glass_panel(
        dc,
        layout.panel,
        12.0,
        COLOR_BG_ELEVATED,
        COLOR_BORDER_STRONG,
    )?;

    let title_fmt = create_text_format(
        dwrite,
        12.0,
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        DWRITE_TEXT_ALIGNMENT_LEADING,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    )?;
    let center_fmt = create_text_format(
        dwrite,
        11.5,
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    )?;
    let pill_fmt = create_text_format(
        dwrite,
        10.5,
        DWRITE_FONT_WEIGHT_MEDIUM,
        DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    )?;

    let text_primary = create_brush(dc, COLOR_TEXT_PRIMARY)?;
    let text_secondary = create_brush(dc, COLOR_TEXT_SECONDARY)?;
    let text_disabled = create_brush(dc, COLOR_TEXT_DISABLED)?;
    let surface_brush = create_brush(dc, COLOR_BG_SURFACE_SOLID)?;
    let canvas_brush = create_brush(dc, COLOR_CANVAS_BG)?;
    let ghost_hover = create_brush(dc, COLOR_GHOST_HOVER)?;
    let border_subtle = create_brush(dc, COLOR_BORDER_SUBTLE)?;
    let border_strong = create_brush(dc, COLOR_BORDER_STRONG)?;
    let accent_brush = create_brush(dc, COLOR_ACCENT)?;
    let accent_bright = create_brush(dc, COLOR_ACCENT_BRIGHT)?;
    let accent_tint = create_brush(dc, COLOR_ACCENT_TINT)?;
    let accent_border = create_brush(dc, COLOR_ACCENT_BORDER)?;
    let round_style = create_round_stroke(dc)?;

    // Header: label + [ - ] [ value ] [ + ]
    draw_aligned_text(
        dc,
        dwrite,
        "Grosor",
        &title_fmt,
        D2D_RECT_F {
            left: layout.panel.left + 14.0,
            top: layout.dec_btn.top,
            right: layout.dec_btn.left - 6.0,
            bottom: layout.dec_btn.bottom,
        },
        &text_primary,
    );

    let can_dec = slot.stroke_px > MIN_STROKE_PX + 0.01;
    let can_inc = slot.stroke_px < MAX_STROKE_PX - 0.01;
    for (btn_rect, item, enabled, sym) in [
        (layout.dec_btn, StrokePopoverItem::Decrement, can_dec, "−"),
        (layout.inc_btn, StrokePopoverItem::Increment, can_inc, "+"),
    ] {
        let hovered = enabled && slot.hover_popover == Some(item);
        let rr = D2D1_ROUNDED_RECT {
            rect: btn_rect,
            radiusX: 6.0,
            radiusY: 6.0,
        };
        unsafe {
            dc.FillRoundedRectangle(
                &rr,
                if hovered {
                    &ghost_hover
                } else {
                    &surface_brush
                },
            );
            dc.DrawRoundedRectangle(
                &rr,
                if hovered {
                    &border_strong
                } else {
                    &border_subtle
                },
                1.0,
                None,
            );
        }
        draw_aligned_text(
            dc,
            dwrite,
            sym,
            &center_fmt,
            btn_rect,
            if !enabled {
                &text_disabled
            } else if hovered {
                &text_primary
            } else {
                &text_secondary
            },
        );
    }

    let val_rr = D2D1_ROUNDED_RECT {
        rect: layout.value_rect,
        radiusX: 6.0,
        radiusY: 6.0,
    };
    unsafe {
        dc.FillRoundedRectangle(&val_rr, &canvas_brush);
        dc.DrawRoundedRectangle(&val_rr, &border_subtle, 1.0, None);
    }
    let val_str = format_stroke_px(slot.stroke_px);
    draw_aligned_text(
        dc,
        dwrite,
        &val_str,
        &center_fmt,
        layout.value_rect,
        &text_primary,
    );

    // Live 1:1 stroke preview well
    let preview_rr = D2D1_ROUNDED_RECT {
        rect: layout.preview_rect,
        radiusX: 7.0,
        radiusY: 7.0,
    };
    unsafe {
        dc.FillRoundedRectangle(&preview_rr, &canvas_brush);
        dc.DrawRoundedRectangle(&preview_rr, &border_subtle, 1.0, None);
    }
    let py = (layout.preview_rect.top + layout.preview_rect.bottom) * 0.5;
    let p_start = D2D_POINT_2F {
        x: layout.preview_rect.left + 16.0,
        y: py,
    };
    let p_end = D2D_POINT_2F {
        x: layout.preview_rect.right - 16.0,
        y: py,
    };
    let shadow_brush = create_brush(
        dc,
        D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.28,
        },
    )?;
    let key_brush = create_brush(
        dc,
        D2D1_COLOR_F {
            r: 0.04,
            g: 0.05,
            b: 0.07,
            a: 0.45,
        },
    )?;
    let pal = PALETTE[slot.color_idx];
    let stroke_brush = create_brush(
        dc,
        D2D1_COLOR_F {
            r: f32::from(pal.r) / 255.0,
            g: f32::from(pal.g) / 255.0,
            b: f32::from(pal.b) / 255.0,
            a: 1.0,
        },
    )?;
    unsafe {
        dc.DrawLine(
            D2D_POINT_2F {
                x: p_start.x,
                y: p_start.y + 1.4,
            },
            D2D_POINT_2F {
                x: p_end.x,
                y: p_end.y + 1.4,
            },
            &shadow_brush,
            slot.stroke_px + 2.0,
            &round_style,
        );
        dc.DrawLine(
            p_start,
            p_end,
            &key_brush,
            slot.stroke_px + 1.2,
            &round_style,
        );
        dc.DrawLine(p_start, p_end, &stroke_brush, slot.stroke_px, &round_style);
    }

    // Continuous slider track + ticks + elevated macOS knob
    let span = (layout.track_right - layout.track_left).max(1.0);
    let t = ((slot.stroke_px - MIN_STROKE_PX) / (MAX_STROKE_PX - MIN_STROKE_PX)).clamp(0.0, 1.0);
    let thumb_x = layout.track_left + t * span;
    let track_rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: layout.track_left,
            top: layout.track_cy - 2.0,
            right: layout.track_right,
            bottom: layout.track_cy + 2.0,
        },
        radiusX: 2.0,
        radiusY: 2.0,
    };
    let fill_rr = D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left: layout.track_left,
            top: layout.track_cy - 2.0,
            right: thumb_x.max(layout.track_left + 4.0),
            bottom: layout.track_cy + 2.0,
        },
        radiusX: 2.0,
        radiusY: 2.0,
    };
    unsafe {
        dc.FillRoundedRectangle(&track_rr, &canvas_brush);
        dc.DrawRoundedRectangle(&track_rr, &border_subtle, 1.0, None);
        dc.FillRoundedRectangle(&fill_rr, &accent_brush);
    }

    for &tick_val in &STROKE_PRESETS {
        let tt = ((tick_val - MIN_STROKE_PX) / (MAX_STROKE_PX - MIN_STROKE_PX)).clamp(0.0, 1.0);
        let tx = layout.track_left + tt * span;
        unsafe {
            dc.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: tx,
                        y: layout.track_cy + 6.5,
                    },
                    radiusX: 1.0,
                    radiusY: 1.0,
                },
                &border_strong,
            );
        }
    }

    let slider_active = slot.hover_popover == Some(StrokePopoverItem::Slider)
        || matches!(slot.drag, Some(DragDraft::StrokeSlider { .. }));
    let knob_r = if slider_active { 7.2 } else { 6.5 };
    unsafe {
        dc.FillEllipse(
            &D2D1_ELLIPSE {
                point: D2D_POINT_2F {
                    x: thumb_x,
                    y: layout.track_cy + 1.2,
                },
                radiusX: knob_r + 1.5,
                radiusY: knob_r + 1.5,
            },
            &shadow_brush,
        );
        let knob = D2D1_ELLIPSE {
            point: D2D_POINT_2F {
                x: thumb_x,
                y: layout.track_cy,
            },
            radiusX: knob_r,
            radiusY: knob_r,
        };
        dc.FillEllipse(&knob, &text_primary);
        dc.DrawEllipse(
            &knob,
            if slider_active {
                &accent_bright
            } else {
                &border_strong
            },
            1.5,
            None,
        );
    }

    // 5 quick preset pills
    for (idx, &(preset_val, pill_rect)) in layout.presets.iter().enumerate() {
        let active = (slot.stroke_px - preset_val).abs() < 0.05;
        let hovered = slot.hover_popover == Some(StrokePopoverItem::Preset(idx));
        let rr = D2D1_ROUNDED_RECT {
            rect: pill_rect,
            radiusX: 7.0,
            radiusY: 7.0,
        };
        unsafe {
            if active {
                dc.FillRoundedRectangle(&rr, &accent_tint);
                dc.DrawRoundedRectangle(&rr, &accent_border, 1.0, None);
            } else if hovered {
                dc.FillRoundedRectangle(&rr, &ghost_hover);
                dc.DrawRoundedRectangle(&rr, &border_subtle, 1.0, None);
            } else {
                dc.FillRoundedRectangle(&rr, &surface_brush);
                dc.DrawRoundedRectangle(&rr, &border_subtle, 1.0, None);
            }
        }
        let dot_r = (0.9 + preset_val * 0.42).clamp(1.2, 4.0);
        let cx = (pill_rect.left + pill_rect.right) * 0.5;
        let dot_y = pill_rect.top + 9.0;
        unsafe {
            dc.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: dot_y },
                    radiusX: dot_r,
                    radiusY: dot_r,
                },
                if active {
                    &accent_bright
                } else if hovered {
                    &text_primary
                } else {
                    &text_secondary
                },
            );
        }
        let short_lbl = format_stroke_short(preset_val);
        draw_aligned_text(
            dc,
            dwrite,
            &short_lbl,
            &pill_fmt,
            D2D_RECT_F {
                left: pill_rect.left,
                top: pill_rect.top + 14.0,
                right: pill_rect.right,
                bottom: pill_rect.bottom - 1.0,
            },
            if active {
                &accent_bright
            } else if hovered {
                &text_primary
            } else {
                &text_secondary
            },
        );
    }

    Ok(())
}

#[allow(dead_code)]
fn _keep_cw_used() -> i32 {
    CW_USEDEFAULT
}
