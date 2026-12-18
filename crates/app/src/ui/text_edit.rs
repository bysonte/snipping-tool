use snip_core::document::{
    contrast_text_for_pill, Annotation, AnnotationId, ColorRgba8, PointF, RectF, TextBgStyle,
    DEFAULT_TEXT_TRANSLUCENT_BG,
};
use snip_core::ports::CoreError;
use snip_render::scene::{
    draw_text_backdrop, draw_text_layout_with_shadow, measure_text_layout, TEXT_CORNER_RADIUS,
    TEXT_PAD_X, TEXT_PAD_Y,
};
use windows::Win32::Foundation::BOOL;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_POINT_2F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::{
    ID2D1DeviceContext, ID2D1Factory, ID2D1StrokeStyle, D2D1_CAP_STYLE_FLAT, D2D1_CAP_STYLE_ROUND,
    D2D1_DASH_STYLE_CUSTOM, D2D1_LINE_JOIN_ROUND, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteTextLayout, DWRITE_HIT_TEST_METRICS,
};

use crate::ui::{create_brush, COLOR_ACCENT_BRIGHT, COLOR_TEXT_PRIMARY};

const MAX_EDIT_UNDO: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextStylePreset {
    Translucent,
    Transparent,
    Pill,
}

impl TextStylePreset {
    pub fn label(self) -> &'static str {
        match self {
            Self::Translucent => "Traslúcido",
            Self::Transparent => "Sin fondo",
            Self::Pill => "Etiqueta",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Translucent => Self::Transparent,
            Self::Transparent => Self::Pill,
            Self::Pill => Self::Translucent,
        }
    }

    pub fn to_annotation_colors(self, palette_color: ColorRgba8) -> (ColorRgba8, TextBgStyle) {
        match self {
            Self::Translucent => (
                palette_color,
                TextBgStyle::Translucent(DEFAULT_TEXT_TRANSLUCENT_BG),
            ),
            Self::Transparent => (palette_color, TextBgStyle::None),
            Self::Pill => (
                contrast_text_for_pill(palette_color),
                TextBgStyle::Pill(palette_color),
            ),
        }
    }

    pub fn from_annotation(color: ColorRgba8, bg: TextBgStyle) -> (Self, ColorRgba8) {
        match bg {
            TextBgStyle::Translucent(_) => (Self::Translucent, color),
            TextBgStyle::None => (Self::Transparent, color),
            TextBgStyle::Pill(c) => (Self::Pill, c),
            TextBgStyle::Outline(c) => (Self::Translucent, c),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditHitZone {
    Interior,
    MoveBorder,
    ResizeRight,
    Outside,
}

pub struct InlineTextEdit {
    pub origin: PointF,
    pub wrap_width: Option<f32>,
    pub content: String,
    pub caret: usize,
    pub anchor: usize,
    pub preferred_x: Option<f32>,
    pub font_size_doc: f32,
    pub palette_color: ColorRgba8,
    pub style: TextStylePreset,
    pub editing_existing: Option<Annotation>,
    pub caret_visible: bool,
    pending_high_surrogate: Option<u16>,
    undo_stack: Vec<(String, usize, usize)>,
    redo_stack: Vec<(String, usize, usize)>,
}

impl InlineTextEdit {
    pub fn new_at(
        click_doc: PointF,
        font_size_doc: f32,
        palette_color: ColorRgba8,
        style: TextStylePreset,
    ) -> Self {
        let origin = PointF {
            x: (click_doc.x - TEXT_PAD_X).max(0.0),
            y: (click_doc.y - TEXT_PAD_Y - font_size_doc * 0.6).max(0.0),
        };
        Self {
            origin,
            wrap_width: None,
            content: String::new(),
            caret: 0,
            anchor: 0,
            preferred_x: None,
            font_size_doc,
            palette_color,
            style,
            editing_existing: None,
            caret_visible: true,
            pending_high_surrogate: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    pub fn from_existing(
        ann: Annotation,
        dwrite: &IDWriteFactory,
        click_doc: Option<PointF>,
    ) -> Option<Self> {
        let Annotation::Text {
            rect,
            content,
            font_size_px,
            color,
            bg,
            ..
        } = &ann
        else {
            return None;
        };

        let left = rect.left.min(rect.right);
        let top = rect.top.min(rect.bottom);
        let width = (rect.right - rect.left).abs();
        let (style, palette_color) = TextStylePreset::from_annotation(*color, *bg);

        let inner_w = (width - TEXT_PAD_X * 2.0).max(24.0);
        let explicit_lines = content.split('\n').count();
        let wrap_width = match measure_text_layout(dwrite, content, *font_size_px, Some(inner_w)) {
            Ok((_, metrics)) if (metrics.lineCount as usize) > explicit_lines => {
                Some(inner_w.max(40.0))
            }
            _ => None,
        };

        let end_pos = content.len();
        let mut edit = Self {
            origin: PointF { x: left, y: top },
            wrap_width,
            content: content.clone(),
            caret: end_pos,
            anchor: end_pos,
            preferred_x: None,
            font_size_doc: *font_size_px,
            palette_color,
            style,
            editing_existing: Some(ann),
            caret_visible: true,
            pending_high_surrogate: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        };

        if let Some(pt) = click_doc {
            let pos = edit.hit_test_caret(dwrite, pt);
            edit.caret = pos;
            edit.anchor = pos;
        }
        Some(edit)
    }

    pub fn has_selection(&self) -> bool {
        self.caret != self.anchor
    }

    pub fn selection_range(&self) -> (usize, usize) {
        if self.caret <= self.anchor {
            (self.caret, self.anchor)
        } else {
            (self.anchor, self.caret)
        }
    }

    pub fn selected_text(&self) -> &str {
        let (s, e) = self.selection_range();
        &self.content[s..e]
    }

    fn push_undo_snapshot(&mut self) {
        if self.undo_stack.len() >= MAX_EDIT_UNDO {
            self.undo_stack.remove(0);
        }
        self.undo_stack
            .push((self.content.clone(), self.caret, self.anchor));
        self.redo_stack.clear();
    }

    fn delete_selection_internal(&mut self) -> bool {
        if !self.has_selection() {
            return false;
        }
        let (s, e) = self.selection_range();
        self.content.replace_range(s..e, "");
        self.caret = s;
        self.anchor = s;
        true
    }

    pub fn handle_wm_char(&mut self, code_unit: u16) -> bool {
        if (0xD800..=0xDBFF).contains(&code_unit) {
            self.pending_high_surrogate = Some(code_unit);
            return false;
        }
        if (0xDC00..=0xDFFF).contains(&code_unit) {
            if let Some(hi) = self.pending_high_surrogate.take() {
                if let Some(Ok(ch)) = char::decode_utf16([hi, code_unit]).next() {
                    let mut buf = [0u8; 4];
                    self.insert_str(ch.encode_utf8(&mut buf));
                    return true;
                }
            }
            return false;
        }
        self.pending_high_surrogate = None;
        if code_unit < 0x20 || code_unit == 0x7F {
            return false;
        }
        if let Some(ch) = char::from_u32(u32::from(code_unit)) {
            let mut buf = [0u8; 4];
            self.insert_str(ch.encode_utf8(&mut buf));
            return true;
        }
        false
    }

    pub fn insert_str(&mut self, text: &str) {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        if normalized.is_empty() && !self.has_selection() {
            return;
        }
        self.push_undo_snapshot();
        self.delete_selection_internal();
        self.content.insert_str(self.caret, &normalized);
        self.caret += normalized.len();
        self.anchor = self.caret;
        self.preferred_x = None;
    }

    pub fn backspace(&mut self, by_word: bool) -> bool {
        if self.has_selection() {
            self.push_undo_snapshot();
            self.delete_selection_internal();
            self.preferred_x = None;
            return true;
        }
        if self.caret == 0 {
            return false;
        }
        let target = if by_word {
            prev_word_boundary(&self.content, self.caret)
        } else {
            prev_char_boundary(&self.content, self.caret)
        };
        if target < self.caret {
            self.push_undo_snapshot();
            self.content.replace_range(target..self.caret, "");
            self.caret = target;
            self.anchor = target;
            self.preferred_x = None;
            return true;
        }
        false
    }

    pub fn delete_forward(&mut self, by_word: bool) -> bool {
        if self.has_selection() {
            self.push_undo_snapshot();
            self.delete_selection_internal();
            self.preferred_x = None;
            return true;
        }
        if self.caret >= self.content.len() {
            return false;
        }
        let target = if by_word {
            next_word_boundary(&self.content, self.caret)
        } else {
            next_char_boundary(&self.content, self.caret)
        };
        if target > self.caret {
            self.push_undo_snapshot();
            self.content.replace_range(self.caret..target, "");
            self.anchor = self.caret;
            self.preferred_x = None;
            return true;
        }
        false
    }

    pub fn move_left(&mut self, extend: bool, by_word: bool) {
        if !extend && self.has_selection() && !by_word {
            let (s, _) = self.selection_range();
            self.caret = s;
            self.anchor = s;
        } else {
            let next = if by_word {
                prev_word_boundary(&self.content, self.caret)
            } else {
                prev_char_boundary(&self.content, self.caret)
            };
            self.caret = next;
            if !extend {
                self.anchor = next;
            }
        }
        self.preferred_x = None;
    }

    pub fn move_right(&mut self, extend: bool, by_word: bool) {
        if !extend && self.has_selection() && !by_word {
            let (_, e) = self.selection_range();
            self.caret = e;
            self.anchor = e;
        } else {
            let next = if by_word {
                next_word_boundary(&self.content, self.caret)
            } else {
                next_char_boundary(&self.content, self.caret)
            };
            self.caret = next;
            if !extend {
                self.anchor = next;
            }
        }
        self.preferred_x = None;
    }

    pub fn move_home(&mut self, extend: bool, whole_doc: bool) {
        let next = if whole_doc {
            0
        } else {
            self.content[..self.caret]
                .rfind('\n')
                .map_or(0, |idx| idx + 1)
        };
        self.caret = next;
        if !extend {
            self.anchor = next;
        }
        self.preferred_x = None;
    }

    pub fn move_end(&mut self, extend: bool, whole_doc: bool) {
        let next = if whole_doc {
            self.content.len()
        } else {
            self.content[self.caret..]
                .find('\n')
                .map_or(self.content.len(), |rel| self.caret + rel)
        };
        self.caret = next;
        if !extend {
            self.anchor = next;
        }
        self.preferred_x = None;
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.content.len();
        self.preferred_x = None;
    }

    pub fn select_word_at(&mut self, byte_pos: usize) {
        let pos = clamp_char_boundary(&self.content, byte_pos);
        let (s, e) = word_span_at(&self.content, pos);
        self.anchor = s;
        self.caret = e;
        self.preferred_x = None;
    }

    pub fn undo(&mut self) -> bool {
        let Some((prev_content, prev_caret, prev_anchor)) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack
            .push((self.content.clone(), self.caret, self.anchor));
        self.content = prev_content;
        self.caret = prev_caret.min(self.content.len());
        self.anchor = prev_anchor.min(self.content.len());
        self.preferred_x = None;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some((next_content, next_caret, next_anchor)) = self.redo_stack.pop() else {
            return false;
        };
        if self.undo_stack.len() >= MAX_EDIT_UNDO {
            self.undo_stack.remove(0);
        }
        self.undo_stack
            .push((self.content.clone(), self.caret, self.anchor));
        self.content = next_content;
        self.caret = next_caret.min(self.content.len());
        self.anchor = next_anchor.min(self.content.len());
        self.preferred_x = None;
        true
    }

    pub fn build_edit_layout(
        &self,
        dwrite: &IDWriteFactory,
    ) -> Result<(IDWriteTextLayout, RectF), CoreError> {
        let (layout, metrics) =
            measure_text_layout(dwrite, &self.content, self.font_size_doc, self.wrap_width)?;

        let end_u16 = utf8_byte_to_utf16_offset(&self.content, self.content.len());
        let mut end_x = 0.0f32;
        let mut end_y = 0.0f32;
        let mut end_metrics = DWRITE_HIT_TEST_METRICS::default();
        let end_bottom = unsafe {
            if layout
                .HitTestTextPosition(end_u16, false, &mut end_x, &mut end_y, &mut end_metrics)
                .is_ok()
            {
                end_y + end_metrics.height
            } else {
                0.0
            }
        };

        let inner_w = match self.wrap_width {
            Some(w) => w.max(32.0),
            None => metrics
                .widthIncludingTrailingWhitespace
                .max(self.font_size_doc * 0.9)
                .max(16.0),
        };
        let inner_h = metrics
            .height
            .max(end_bottom)
            .max(self.font_size_doc * 1.32);

        let rect = RectF {
            left: self.origin.x,
            top: self.origin.y,
            right: self.origin.x + inner_w + TEXT_PAD_X * 2.0,
            bottom: self.origin.y + inner_h + TEXT_PAD_Y * 2.0,
        };
        Ok((layout, rect))
    }

    pub fn hit_test_zone(&self, dwrite: &IDWriteFactory, pt_doc: PointF, zoom: f32) -> EditHitZone {
        let Ok((_, r)) = self.build_edit_layout(dwrite) else {
            return EditHitZone::Outside;
        };
        let z = zoom.max(0.1);
        let handle_tol = 7.0 / z;
        let border_band = 6.0 / z;

        if (pt_doc.x - r.right).abs() <= handle_tol
            && pt_doc.y >= r.top - 4.0 / z
            && pt_doc.y <= r.bottom + 4.0 / z
        {
            return EditHitZone::ResizeRight;
        }

        let in_outer = pt_doc.x >= r.left - border_band
            && pt_doc.x <= r.right + border_band
            && pt_doc.y >= r.top - border_band
            && pt_doc.y <= r.bottom + border_band;
        if !in_outer {
            return EditHitZone::Outside;
        }

        let inner_inset = border_band * 0.6;
        let in_inner = pt_doc.x > r.left + inner_inset
            && pt_doc.x < r.right - inner_inset
            && pt_doc.y > r.top + inner_inset
            && pt_doc.y < r.bottom - inner_inset;
        if in_inner {
            EditHitZone::Interior
        } else {
            EditHitZone::MoveBorder
        }
    }

    pub fn hit_test_caret(&self, dwrite: &IDWriteFactory, pt_doc: PointF) -> usize {
        let Ok((layout, _)) = self.build_edit_layout(dwrite) else {
            return self.content.len();
        };
        let local_x = pt_doc.x - (self.origin.x + TEXT_PAD_X);
        let local_y = pt_doc.y - (self.origin.y + TEXT_PAD_Y);
        let mut is_trailing = BOOL(0);
        let mut is_inside = BOOL(0);
        let mut metrics = DWRITE_HIT_TEST_METRICS::default();
        if unsafe {
            layout.HitTestPoint(
                local_x,
                local_y,
                &mut is_trailing,
                &mut is_inside,
                &mut metrics,
            )
        }
        .is_err()
        {
            return self.content.len();
        }
        let u16_pos = metrics.textPosition
            + if is_trailing.as_bool() {
                metrics.length
            } else {
                0
            };
        utf16_offset_to_utf8_byte(&self.content, u16_pos)
    }

    pub fn move_vertical(&mut self, dwrite: &IDWriteFactory, down: bool, extend: bool) {
        let Ok((layout, rect)) = self.build_edit_layout(dwrite) else {
            return;
        };
        let caret_u16 = utf8_byte_to_utf16_offset(&self.content, self.caret);
        let mut cx = 0.0f32;
        let mut cy = 0.0f32;
        let mut metrics = DWRITE_HIT_TEST_METRICS::default();
        if unsafe { layout.HitTestTextPosition(caret_u16, false, &mut cx, &mut cy, &mut metrics) }
            .is_err()
        {
            return;
        }
        let target_x = *self.preferred_x.get_or_insert(cx);
        let step_y = metrics.height.max(self.font_size_doc * 1.15);
        let target_y = if down {
            cy + step_y * 1.5
        } else {
            cy - step_y * 0.5
        };

        let inner_h = rect.height() - TEXT_PAD_Y * 2.0;
        let next = if target_y < 0.0 {
            0
        } else if target_y > inner_h + 1.0 {
            self.content.len()
        } else {
            let mut is_trailing = BOOL(0);
            let mut is_inside = BOOL(0);
            let mut ht = DWRITE_HIT_TEST_METRICS::default();
            if unsafe {
                layout.HitTestPoint(
                    target_x,
                    target_y,
                    &mut is_trailing,
                    &mut is_inside,
                    &mut ht,
                )
            }
            .is_ok()
            {
                let u16_pos = ht.textPosition + if is_trailing.as_bool() { ht.length } else { 0 };
                utf16_offset_to_utf8_byte(&self.content, u16_pos)
            } else {
                self.caret
            }
        };

        self.caret = next;
        if !extend {
            self.anchor = next;
        }
    }

    pub fn to_committed_annotation(&self, dwrite: &IDWriteFactory) -> Option<Annotation> {
        if self.content.trim().is_empty() {
            return None;
        }
        let (_, metrics) =
            measure_text_layout(dwrite, &self.content, self.font_size_doc, self.wrap_width).ok()?;
        let final_w = self.wrap_width.unwrap_or(metrics.width.max(20.0)) + TEXT_PAD_X * 2.0 + 1.0;
        let final_h = metrics.height.max(self.font_size_doc) + TEXT_PAD_Y * 2.0;
        let id = self
            .editing_existing
            .as_ref()
            .map_or_else(AnnotationId::new_v7, Annotation::id);
        let (color, bg) = self.style.to_annotation_colors(self.palette_color);
        Some(Annotation::Text {
            id,
            rect: RectF {
                left: self.origin.x,
                top: self.origin.y,
                right: self.origin.x + final_w,
                bottom: self.origin.y + final_h,
            },
            content: self.content.clone(),
            font_size_px: self.font_size_doc,
            color,
            bg,
        })
    }

    pub fn draw_doc_space(
        &self,
        dc: &ID2D1DeviceContext,
        dwrite: &IDWriteFactory,
        zoom: f32,
    ) -> Result<RectF, CoreError> {
        let (layout, box_rect) = self.build_edit_layout(dwrite)?;
        let (text_color, bg) = self.style.to_annotation_colors(self.palette_color);

        let d2d_box = D2D_RECT_F {
            left: box_rect.left,
            top: box_rect.top,
            right: box_rect.right,
            bottom: box_rect.bottom,
        };
        draw_text_backdrop(dc, d2d_box, bg, true)?;

        let ox = self.origin.x + TEXT_PAD_X;
        let oy = self.origin.y + TEXT_PAD_Y;

        if self.has_selection() {
            let (s_byte, e_byte) = self.selection_range();
            let s_u16 = utf8_byte_to_utf16_offset(&self.content, s_byte);
            let e_u16 = utf8_byte_to_utf16_offset(&self.content, e_byte);
            let len_u16 = e_u16.saturating_sub(s_u16);
            if len_u16 > 0 {
                let mut count = 0u32;
                let _ =
                    unsafe { layout.HitTestTextRange(s_u16, len_u16, ox, oy, None, &mut count) };
                if count > 0 {
                    let mut hit_rects = vec![DWRITE_HIT_TEST_METRICS::default(); count as usize];
                    if unsafe {
                        layout.HitTestTextRange(
                            s_u16,
                            len_u16,
                            ox,
                            oy,
                            Some(&mut hit_rects),
                            &mut count,
                        )
                    }
                    .is_ok()
                    {
                        let sel_brush = create_brush(
                            dc,
                            D2D1_COLOR_F {
                                r: 0.231,
                                g: 0.510,
                                b: 0.965,
                                a: 0.38,
                            },
                        )?;
                        for m in hit_rects.iter().take(count as usize) {
                            let sr = D2D_RECT_F {
                                left: m.left,
                                top: m.top,
                                right: m.left + m.width.max(3.0),
                                bottom: m.top + m.height,
                            };
                            unsafe {
                                dc.FillRectangle(&sr, &sel_brush);
                            }
                        }
                    }
                }
            }
        }

        draw_text_layout_with_shadow(dc, &layout, D2D_POINT_2F { x: ox, y: oy }, text_color, bg)?;

        if self.caret_visible {
            let caret_u16 = utf8_byte_to_utf16_offset(&self.content, self.caret);
            let mut cx = 0.0f32;
            let mut cy = 0.0f32;
            let mut metrics = DWRITE_HIT_TEST_METRICS::default();
            if unsafe {
                layout.HitTestTextPosition(caret_u16, false, &mut cx, &mut cy, &mut metrics)
            }
            .is_ok()
            {
                let caret_x = ox + cx;
                let caret_top = oy + cy + 1.0;
                let caret_bot = oy + cy + metrics.height.max(self.font_size_doc) - 1.0;
                let caret_w = (1.6 / zoom.max(0.25)).clamp(1.0, 2.5);
                let shadow_w = caret_w + (1.2 / zoom.max(0.25)).clamp(0.8, 1.8);
                let caret_shadow = create_brush(
                    dc,
                    D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.55,
                    },
                )?;
                let caret_brush = create_brush(
                    dc,
                    D2D1_COLOR_F {
                        r: f32::from(text_color.r) / 255.0,
                        g: f32::from(text_color.g) / 255.0,
                        b: f32::from(text_color.b) / 255.0,
                        a: 1.0,
                    },
                )?;
                unsafe {
                    dc.DrawLine(
                        D2D_POINT_2F {
                            x: caret_x,
                            y: caret_top,
                        },
                        D2D_POINT_2F {
                            x: caret_x,
                            y: caret_bot,
                        },
                        &caret_shadow,
                        shadow_w,
                        None,
                    );
                    dc.DrawLine(
                        D2D_POINT_2F {
                            x: caret_x,
                            y: caret_top,
                        },
                        D2D_POINT_2F {
                            x: caret_x,
                            y: caret_bot,
                        },
                        &caret_brush,
                        caret_w,
                        None,
                    );
                }
            }
        }

        Ok(box_rect)
    }

    pub fn draw_chrome_dip(
        &self,
        dc: &ID2D1DeviceContext,
        dip_rect: D2D_RECT_F,
    ) -> Result<(), CoreError> {
        let expanded = D2D_RECT_F {
            left: dip_rect.left - 1.5,
            top: dip_rect.top - 1.5,
            right: dip_rect.right + 1.5,
            bottom: dip_rect.bottom + 1.5,
        };
        let rr = D2D1_ROUNDED_RECT {
            rect: expanded,
            radiusX: TEXT_CORNER_RADIUS + 1.0,
            radiusY: TEXT_CORNER_RADIUS + 1.0,
        };

        let dash_style = create_dashed_stroke(dc)?;
        let halo_brush = create_brush(
            dc,
            D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.35,
            },
        )?;
        let accent_brush = create_brush(
            dc,
            D2D1_COLOR_F {
                r: COLOR_ACCENT_BRIGHT.r,
                g: COLOR_ACCENT_BRIGHT.g,
                b: COLOR_ACCENT_BRIGHT.b,
                a: 0.90,
            },
        )?;
        let white_brush = create_brush(dc, COLOR_TEXT_PRIMARY)?;

        unsafe {
            dc.DrawRoundedRectangle(&rr, &halo_brush, 2.0, &dash_style);
            dc.DrawRoundedRectangle(&rr, &accent_brush, 1.25, &dash_style);

            let cy = (expanded.top + expanded.bottom) * 0.5;
            let pill_half_h = ((expanded.bottom - expanded.top) * 0.28).clamp(5.0, 8.5);
            let pill = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: expanded.right - 2.5,
                    top: cy - pill_half_h,
                    right: expanded.right + 2.5,
                    bottom: cy + pill_half_h,
                },
                radiusX: 2.5,
                radiusY: 2.5,
            };
            dc.FillRoundedRectangle(&pill, &white_brush);
            dc.DrawRoundedRectangle(&pill, &accent_brush, 1.25, None);
        }
        Ok(())
    }
}

fn create_dashed_stroke(dc: &ID2D1DeviceContext) -> Result<ID2D1StrokeStyle, CoreError> {
    let factory: ID2D1Factory = unsafe {
        dc.GetFactory()
            .map_err(|e| CoreError::DeviceLost(format!("dashed GetFactory: {e:?}")))?
    };
    let props = D2D1_STROKE_STYLE_PROPERTIES {
        startCap: D2D1_CAP_STYLE_ROUND,
        endCap: D2D1_CAP_STYLE_ROUND,
        dashCap: D2D1_CAP_STYLE_FLAT,
        lineJoin: D2D1_LINE_JOIN_ROUND,
        miterLimit: 4.0,
        dashStyle: D2D1_DASH_STYLE_CUSTOM,
        dashOffset: 0.0,
    };
    unsafe {
        factory
            .CreateStrokeStyle(&props, Some(&[4.0, 3.0]))
            .map_err(|e| CoreError::DeviceLost(format!("CreateStrokeStyle dashed: {e:?}")))
    }
}

pub fn utf8_byte_to_utf16_offset(s: &str, byte_offset: usize) -> u32 {
    let clamped = clamp_char_boundary(s, byte_offset);
    s[..clamped].encode_utf16().count() as u32
}

pub fn utf16_offset_to_utf8_byte(s: &str, utf16_offset: u32) -> usize {
    let mut u16_count = 0u32;
    for (byte_idx, ch) in s.char_indices() {
        if u16_count >= utf16_offset {
            return byte_idx;
        }
        u16_count += ch.len_utf16() as u32;
    }
    s.len()
}

fn clamp_char_boundary(s: &str, pos: usize) -> usize {
    let mut p = pos.min(s.len());
    while p > 0 && !s.is_char_boundary(p) {
        p -= 1;
    }
    p
}

fn prev_char_boundary(s: &str, pos: usize) -> usize {
    let p = clamp_char_boundary(s, pos);
    if p == 0 {
        return 0;
    }
    s[..p].char_indices().next_back().map_or(0, |(idx, _)| idx)
}

fn next_char_boundary(s: &str, pos: usize) -> usize {
    let p = clamp_char_boundary(s, pos);
    if p >= s.len() {
        return s.len();
    }
    s[p..]
        .chars()
        .next()
        .map_or(s.len(), |ch| p + ch.len_utf8())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Whitespace,
    Word,
    Punct,
}

fn classify_char(ch: char) -> CharClass {
    if ch.is_whitespace() {
        CharClass::Whitespace
    } else if ch.is_alphanumeric() || ch == '_' {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}

fn prev_word_boundary(s: &str, pos: usize) -> usize {
    let mut p = clamp_char_boundary(s, pos);
    if p == 0 {
        return 0;
    }
    let mut iter = s[..p].char_indices().rev().peekable();
    while let Some(&(_, ch)) = iter.peek() {
        if ch.is_whitespace() {
            p = iter.next().expect("peeked").0;
        } else {
            break;
        }
    }
    if let Some(&(idx, first_ch)) = iter.peek() {
        let cls = classify_char(first_ch);
        p = idx;
        iter.next();
        for (i, ch) in iter {
            if classify_char(ch) != cls {
                break;
            }
            p = i;
        }
    }
    p
}

fn next_word_boundary(s: &str, pos: usize) -> usize {
    let start_p = clamp_char_boundary(s, pos);
    let mut p = start_p;
    if p >= s.len() {
        return s.len();
    }
    let mut iter = s[start_p..].char_indices().peekable();
    if let Some(&(_, first_ch)) = iter.peek() {
        let cls = classify_char(first_ch);
        if cls != CharClass::Whitespace {
            while let Some(&(rel, ch)) = iter.peek() {
                if classify_char(ch) == cls {
                    p = start_p + rel + ch.len_utf8();
                    iter.next();
                } else {
                    break;
                }
            }
        }
    }
    while let Some(&(rel, ch)) = iter.peek() {
        if ch.is_whitespace() {
            p = start_p + rel + ch.len_utf8();
            iter.next();
        } else {
            break;
        }
    }
    p
}

fn word_span_at(s: &str, pos: usize) -> (usize, usize) {
    if s.is_empty() {
        return (0, 0);
    }
    let p = clamp_char_boundary(s, pos);
    let target_idx = if p < s.len() {
        p
    } else {
        prev_char_boundary(s, p)
    };
    let Some(ch) = s[target_idx..].chars().next() else {
        return (0, 0);
    };
    let cls = classify_char(ch);
    let mut start = target_idx;
    for (idx, prev_ch) in s[..target_idx].char_indices().rev() {
        if classify_char(prev_ch) != cls {
            break;
        }
        start = idx;
    }
    let mut end = target_idx + ch.len_utf8();
    for (rel, next_ch) in s[end..].char_indices() {
        if classify_char(next_ch) != cls {
            break;
        }
        end = target_idx + ch.len_utf8() + rel + next_ch.len_utf8();
    }
    (start, end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_edit(text: &str) -> InlineTextEdit {
        let mut edit = InlineTextEdit::new_at(
            PointF { x: 40.0, y: 40.0 },
            16.0,
            ColorRgba8::new(239, 68, 68, 255),
            TextStylePreset::Translucent,
        );
        edit.insert_str(text);
        edit
    }

    #[test]
    fn utf8_and_utf16_offsets_roundtrip_accents_and_emojis() {
        let s = "Hola áéíóúñ 🔥!";
        let mut byte_idx = 0usize;
        for ch in s.chars() {
            let u16_off = utf8_byte_to_utf16_offset(s, byte_idx);
            assert_eq!(utf16_offset_to_utf8_byte(s, u16_off), byte_idx);
            byte_idx += ch.len_utf8();
        }
        let end_u16 = utf8_byte_to_utf16_offset(s, s.len());
        assert_eq!(utf16_offset_to_utf8_byte(s, end_u16), s.len());
        assert_eq!(utf16_offset_to_utf8_byte(s, end_u16 + 10), s.len());
    }

    #[test]
    fn wm_char_handles_surrogate_pairs_and_control_filtering() {
        let mut edit = sample_edit("");
        assert!(!edit.handle_wm_char(0x0008)); // Backspace control ignored
        assert!(!edit.handle_wm_char(0x001B)); // Esc control ignored
        assert!(edit.handle_wm_char('A' as u16));
        assert!(!edit.handle_wm_char(0xD83D)); // High surrogate of 🔥
        assert!(edit.handle_wm_char(0xDD25)); // Low surrogate of 🔥
        assert_eq!(edit.content, "A🔥");
        assert_eq!(edit.caret, "A🔥".len());
    }

    #[test]
    fn editing_selection_navigation_and_undo_redo() {
        let mut edit = sample_edit("Hola mundo cruel");
        edit.select_word_at(6); // inside "mundo"
        assert_eq!(edit.selected_text(), "mundo");

        edit.insert_str("Rust");
        assert_eq!(edit.content, "Hola Rust cruel");

        assert!(edit.undo());
        assert_eq!(edit.content, "Hola mundo cruel");
        assert!(edit.redo());
        assert_eq!(edit.content, "Hola Rust cruel");

        edit.move_home(false, false);
        assert_eq!(edit.caret, 0);
        edit.move_right(true, true); // select "Hola "
        assert_eq!(edit.selected_text(), "Hola ");
        assert!(edit.backspace(false));
        assert_eq!(edit.content, "Rust cruel");

        edit.move_end(false, true);
        assert!(edit.backspace(true)); // delete "cruel"
        assert_eq!(edit.content, "Rust ");
        assert!(edit.backspace(true)); // delete "Rust "
        assert_eq!(edit.content, "");

        edit.insert_str("Línea 1\r\nLínea 2");
        assert_eq!(edit.content, "Línea 1\nLínea 2");
        edit.move_home(false, false);
        assert_eq!(&edit.content[edit.caret..], "Línea 2");
        edit.move_home(true, true);
        assert_eq!(edit.selected_text(), "Línea 1\n");
        assert!(edit.delete_forward(false));
        assert_eq!(edit.content, "Línea 2");
    }
}
