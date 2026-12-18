use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use snip_core::commands::{CommandStack, EditCommand, MAX_UNDO_STEPS};
use snip_core::document::{
    clamp_snap_stroke_px, contrast_text_for_pill, highlighter_stroke_from_base,
    step_badge_radius_from_stroke, text_bg_for_color, text_font_size_from_stroke, Annotation,
    AnnotationId, CaptureId, ColorRgba8, Document, PointF, RectF, RedactionRegion,
    RedactionStyle, ResizeHandle, RgbaBuffer, ShapeKind, TextBgStyle, DEFAULT_TEXT_TRANSLUCENT_BG,
    MAX_STROKE_PX, MIN_STROKE_PX,
};
use snip_core::geometry::{
    plan_stitch, DpiScale, LogicalPoint, LogicalRect, MonitorDescriptor, MonitorId, PhysicalRect,
};
use snip_core::path_format::{format_cli_path, next_capture_filename, PathProfile};
use snip_core::ports::CoreError;
use snip_core::state::{
    transition, ActiveTool, AppState, CaptureMode, CapturePrivacy, StateAction, StateEvent,
    StateMachine,
};
use time::{Date, Month, PrimitiveDateTime, Time};

fn monitor(id: isize, left: i32, top: i32, width: i32, height: i32, dpi: u32) -> MonitorDescriptor {
    MonitorDescriptor {
        id: MonitorId(id),
        device_name: format!("\\\\.\\DISPLAY{id}"),
        rect_px: PhysicalRect::from_xywh(left, top, width, height),
        dpi_x: dpi,
        dpi_y: dpi,
        adapter_index: Some(0),
        output_index: Some(id as u32),
        is_hdr: false,
        sdr_white_level: 1000,
        max_luminance: 1000.0,
    }
}

#[test]
fn single_monitor_stitch_is_one_to_one_without_resample() {
    let mons = vec![monitor(1, 0, 0, 1920, 1080, 144)]; // 150% DPI
    let sel = LogicalRect::from_points(
        LogicalPoint { x: 100.0, y: 100.0 },
        LogicalPoint { x: 300.0, y: 200.0 },
    );
    let plan = plan_stitch(sel, DpiScale::new(144), &mons).expect("plan expected");
    assert_eq!(plan.segments.len(), 1);
    assert!(!plan.segments[0].needs_resample);
    assert_eq!(plan.target_width_px, 300);
    assert_eq!(plan.target_height_px, 150);
    assert_eq!(
        plan.segments[0].src_rect_local_px,
        PhysicalRect::from_xywh(150, 150, 300, 150)
    );
}

#[test]
fn mixed_dpi_cross_monitor_stitch_matches_segment_heights() {
    // Monitor 1: 2880x1800 @ 150% (144 DPI) -> 1920x1200 DIP
    // Monitor 2: 1920x1080 @ 100% (96 DPI)  -> 1920x1080 DIP, placed adjacent at x=2880 px
    let mons = vec![
        monitor(1, 0, 0, 2880, 1800, 144),
        monitor(2, 2880, 0, 1920, 1080, 96),
    ];
    let sel = LogicalRect::from_points(
        LogicalPoint {
            x: 1720.0,
            y: 100.0,
        },
        LogicalPoint {
            x: 2120.0,
            y: 500.0,
        },
    );
    let plan = plan_stitch(sel, DpiScale::new(144), &mons).expect("plan expected");
    assert_eq!(plan.segments.len(), 2);
    assert_eq!(
        plan.segments[0].dst_rect_px.height(),
        plan.segments[1].dst_rect_px.height()
    );
    assert_eq!(
        plan.segments[0].dst_rect_px.right,
        plan.segments[1].dst_rect_px.left
    );
    assert!(!plan.segments[0].needs_resample);
    assert!(plan.segments[1].needs_resample);
    assert_eq!(plan.target_width_px, 600);
    assert_eq!(plan.target_height_px, 600);
}

#[test]
fn command_stack_respects_max_undo_and_clears_redactions_on_burn() {
    let base = Arc::new(RgbaBuffer::new_checked(100, 100, vec![0; 100 * 100 * 4]).unwrap());
    let mut doc = Document::new(CaptureId::new_v7(), base);
    let mut stack = CommandStack::new();

    for i in 0..120u32 {
        stack.apply(
            &mut doc,
            EditCommand::AddAnnotation(Annotation::StepBadge {
                id: AnnotationId::new_v7(),
                center: PointF {
                    x: i as f32,
                    y: 10.0,
                },
                radius_px: 12.0,
                color: ColorRgba8::new(255, 0, 0, 255),
            }),
        );
    }
    assert_eq!(doc.annotations.len(), 120);
    assert_eq!(stack.undo_len(), MAX_UNDO_STEPS);

    let red_id = AnnotationId::new_v7();
    stack.apply(
        &mut doc,
        EditCommand::AddRedaction(RedactionRegion {
            id: red_id,
            rect: PhysicalRect::from_xywh(10, 10, 20, 20),
            style: RedactionStyle::default(),
        }),
    );
    assert!(doc.has_pending_redactions());

    doc.redactions.clear();
    stack.clear_redaction_history_on_burn();
    assert!(stack.undo(&mut doc));
    assert!(!doc.has_pending_redactions());
}

#[test]
fn step_badges_renumber_sequentially_after_removing_middle_step() {
    let base = Arc::new(RgbaBuffer::new_checked(64, 64, vec![0; 64 * 64 * 4]).unwrap());
    let mut doc = Document::new(CaptureId::new_v7(), base);
    let mut stack = CommandStack::new();

    let id1 = AnnotationId::new_v7();
    let id2 = AnnotationId::new_v7();
    let id3 = AnnotationId::new_v7();

    for (idx, id) in [id1, id2, id3].into_iter().enumerate() {
        stack.apply(
            &mut doc,
            EditCommand::AddAnnotation(Annotation::StepBadge {
                id,
                center: PointF {
                    x: 10.0 * (idx as f32 + 1.0),
                    y: 10.0,
                },
                radius_px: 10.0,
                color: ColorRgba8::new(0, 200, 255, 255),
            }),
        );
    }

    assert_eq!(doc.step_number(id1), Some(1));
    assert_eq!(doc.step_number(id2), Some(2));
    assert_eq!(doc.step_number(id3), Some(3));

    let ann2 = doc.annotations[1].clone();
    stack.apply(
        &mut doc,
        EditCommand::RemoveAnnotation {
            index: 1,
            annotation: ann2,
        },
    );

    assert_eq!(doc.step_number(id1), Some(1));
    assert_eq!(doc.step_number(id2), None);
    assert_eq!(doc.step_number(id3), Some(2));

    assert!(stack.undo(&mut doc));
    assert_eq!(doc.step_number(id3), Some(3));
}

#[test]
fn state_machine_reentrancy_and_private_deferred_discard() {
    let cid = CaptureId::new_v7();
    let sm_private = StateMachine {
        app: AppState::EditorPrivateDeferred {
            capture_id: cid,
            tool: ActiveTool::Redaction,
        },
        ..Default::default()
    };

    let (next, actions) = transition(
        &sm_private,
        StateEvent::HotkeyPressed {
            mode: CaptureMode::Rect,
            privacy: CapturePrivacy::Standard,
        },
    );
    assert!(actions.contains(&StateAction::DiscardPrivateSession { capture_id: cid }));
    assert!(actions.contains(&StateAction::CloseEditorWindow));
    assert!(matches!(next.app, AppState::Capturing { .. }));

    // FrozenOverlay -> StartTimer unfreezes first then starts Countdown
    let sm_frozen = StateMachine {
        app: AppState::FrozenOverlay {
            mode: CaptureMode::Rect,
            privacy: CapturePrivacy::Standard,
        },
        ..Default::default()
    };
    let (next_timer, timer_actions) = transition(
        &sm_frozen,
        StateEvent::StartTimer {
            seconds: 5,
            mode: CaptureMode::Rect,
            privacy: CapturePrivacy::Standard,
        },
    );
    assert_eq!(
        timer_actions,
        vec![
            StateAction::CloseFrozenOverlay,
            StateAction::StartCountdownWindow { seconds: 5 }
        ]
    );
    assert!(matches!(
        next_timer.app,
        AppState::Countdown {
            seconds_left: 5,
            ..
        }
    ));

    // Capturing ignores re-entrant HotkeyPressed
    let sm_capturing = StateMachine {
        app: AppState::Capturing {
            mode: CaptureMode::Rect,
            privacy: CapturePrivacy::Standard,
        },
        ..Default::default()
    };
    let (still_capturing, no_actions) = transition(
        &sm_capturing,
        StateEvent::HotkeyPressed {
            mode: CaptureMode::Rect,
            privacy: CapturePrivacy::Standard,
        },
    );
    assert!(no_actions.is_empty());
    assert_eq!(still_capturing.app, sm_capturing.app);
}

#[test]
fn filename_collisions_and_cli_path_formatting() {
    let dt = PrimitiveDateTime::new(
        Date::from_calendar_date(2026, Month::December, 16).unwrap(),
        Time::from_hms_milli(11, 45, 12, 7).unwrap(),
    )
    .assume_utc();

    let mut existing = HashSet::new();
    let f0 = next_capture_filename(dt, |name| existing.contains(name));
    assert_eq!(f0, "20261216_114512_007.png");
    existing.insert(f0);

    let f1 = next_capture_filename(dt, |name| existing.contains(name));
    assert_eq!(f1, "20261216_114512_007_1.png");
    existing.insert(f1);

    let f2 = next_capture_filename(dt, |name| existing.contains(name));
    assert_eq!(f2, "20261216_114512_007_2.png");

    let spaced = Path::new(r"C:\Users\Ada Lovelace\Pictures\shot 1.png");
    assert_eq!(
        format_cli_path(spaced, PathProfile::Windows).unwrap(),
        r#""C:\Users\Ada Lovelace\Pictures\shot 1.png""#
    );
    assert_eq!(
        format_cli_path(spaced, PathProfile::Wsl).unwrap(),
        "'/mnt/c/Users/Ada Lovelace/Pictures/shot 1.png'"
    );

    let simple = Path::new(r"D:\snips\a.png");
    assert_eq!(
        format_cli_path(simple, PathProfile::Windows).unwrap(),
        r"D:\snips\a.png"
    );
    assert_eq!(
        format_cli_path(simple, PathProfile::Wsl).unwrap(),
        "/mnt/d/snips/a.png"
    );

    let unc = Path::new(r"\\fileserver\share\shot.png");
    assert_eq!(
        format_cli_path(unc, PathProfile::Windows).unwrap(),
        r"\\fileserver\share\shot.png"
    );
    assert!(matches!(
        format_cli_path(unc, PathProfile::Wsl),
        Err(CoreError::InvalidPath(_))
    ));
}

#[test]
fn annotation_hit_test_translate_and_resize_handles() {
    let base = Arc::new(RgbaBuffer::new_checked(400, 300, vec![0; 400 * 300 * 4]).unwrap());
    let mut doc = Document::new(CaptureId::new_v7(), base);

    let arrow_id = AnnotationId::new_v7();
    let rect_id = AnnotationId::new_v7();
    let ellipse_id = AnnotationId::new_v7();
    let line_id = AnnotationId::new_v7();
    let free_id = AnnotationId::new_v7();
    let badge_id = AnnotationId::new_v7();
    let text_id = AnnotationId::new_v7();

    doc.annotations = vec![
        Annotation::Arrow {
            id: arrow_id,
            start: PointF { x: 20.0, y: 20.0 },
            end: PointF { x: 120.0, y: 20.0 },
            stroke_px: 4.0,
            color: ColorRgba8::new(255, 0, 0, 255),
        },
        Annotation::Shape {
            id: rect_id,
            kind: ShapeKind::Rect,
            bounds: RectF {
                left: 50.0,
                top: 50.0,
                right: 150.0,
                bottom: 130.0,
            },
            stroke_px: 4.0,
            fill: None,
            color: ColorRgba8::new(0, 255, 0, 255),
        },
        Annotation::Shape {
            id: ellipse_id,
            kind: ShapeKind::Ellipse,
            bounds: RectF {
                left: 180.0,
                top: 60.0,
                right: 260.0,
                bottom: 120.0,
            },
            stroke_px: 4.0,
            fill: None,
            color: ColorRgba8::new(0, 0, 255, 255),
        },
        Annotation::Shape {
            id: line_id,
            kind: ShapeKind::Line,
            bounds: RectF {
                left: 10.0,
                top: 200.0,
                right: 90.0,
                bottom: 240.0,
            },
            stroke_px: 4.0,
            fill: None,
            color: ColorRgba8::new(255, 255, 0, 255),
        },
        Annotation::Freehand {
            id: free_id,
            points: vec![
                PointF { x: 280.0, y: 180.0 },
                PointF { x: 320.0, y: 200.0 },
                PointF { x: 340.0, y: 240.0 },
            ],
            stroke_px: 4.0,
            color: ColorRgba8::new(255, 255, 255, 255),
        },
        Annotation::StepBadge {
            id: badge_id,
            center: PointF { x: 100.0, y: 90.0 },
            radius_px: 14.0,
            color: ColorRgba8::new(56, 189, 248, 255),
        },
        Annotation::Text {
            id: text_id,
            rect: RectF {
                left: 200.0,
                top: 200.0,
                right: 300.0,
                bottom: 240.0,
            },
            content: "Hello".into(),
            font_size_px: 18.0,
            color: ColorRgba8::new(255, 255, 255, 255),
            bg: TextBgStyle::Pill(ColorRgba8::new(15, 23, 42, 220)),
        },
    ];

    // Hit tests: topmost z-order wins when badge sits inside hollow rect
    assert_eq!(
        doc.hit_test_annotation(PointF { x: 70.0, y: 20.0 }, 4.0),
        Some(arrow_id)
    );
    assert_eq!(
        doc.hit_test_annotation(PointF { x: 50.0, y: 90.0 }, 4.0),
        Some(rect_id)
    );
    // Hollow center of rect misses rect, hits badge at (100, 90)
    assert_eq!(
        doc.hit_test_annotation(PointF { x: 100.0, y: 90.0 }, 4.0),
        Some(badge_id)
    );
    // Hollow center of rect outside badge misses everything
    assert_eq!(
        doc.hit_test_annotation(PointF { x: 70.0, y: 90.0 }, 2.0),
        None
    );
    // Ellipse boundary hits, center misses
    assert_eq!(
        doc.hit_test_annotation(PointF { x: 220.0, y: 60.0 }, 4.0),
        Some(ellipse_id)
    );
    assert_eq!(
        doc.hit_test_annotation(PointF { x: 220.0, y: 90.0 }, 2.0),
        None
    );
    assert_eq!(
        doc.hit_test_annotation(PointF { x: 50.0, y: 220.0 }, 4.0),
        Some(line_id)
    );
    assert_eq!(
        doc.hit_test_annotation(PointF { x: 300.0, y: 190.0 }, 4.0),
        Some(free_id)
    );
    assert_eq!(
        doc.hit_test_annotation(PointF { x: 250.0, y: 220.0 }, 4.0),
        Some(text_id)
    );

    // Translate + resize handles
    let moved_arrow = doc.annotations[0].translated(10.0, 15.0);
    assert_eq!(moved_arrow.handles().len(), 2);
    let resized_arrow =
        moved_arrow.resized_with_handle(ResizeHandle::End, PointF { x: 180.0, y: 50.0 });
    if let Annotation::Arrow { start, end, .. } = resized_arrow {
        assert_eq!(start, PointF { x: 30.0, y: 35.0 });
        assert_eq!(end, PointF { x: 180.0, y: 50.0 });
    } else {
        panic!("expected Arrow");
    }

    let resized_free = doc.annotations[4]
        .resized_with_handle(ResizeHandle::BottomRight, PointF { x: 400.0, y: 300.0 });
    let bb = resized_free.bounding_box();
    assert!((bb.right - 400.0).abs() < 0.01);
    assert!((bb.bottom - 300.0).abs() < 0.01);

    let resized_badge =
        doc.annotations[5].resized_with_handle(ResizeHandle::Radius, PointF { x: 124.0, y: 90.0 });
    if let Annotation::StepBadge { radius_px, .. } = resized_badge {
        assert!((radius_px - 24.0).abs() < 0.01);
    } else {
        panic!("expected StepBadge");
    }
}

#[test]
fn stroke_helpers_clamp_snap_and_update_all_annotations() {
    assert_eq!(clamp_snap_stroke_px(0.2), MIN_STROKE_PX);
    assert_eq!(clamp_snap_stroke_px(1.24), 1.0);
    assert_eq!(clamp_snap_stroke_px(1.26), 1.5);
    assert_eq!(clamp_snap_stroke_px(15.0), MAX_STROKE_PX);

    let color = ColorRgba8::new(59, 130, 246, 255);
    let arrow = Annotation::Arrow {
        id: AnnotationId::new_v7(),
        start: PointF { x: 0.0, y: 0.0 },
        end: PointF { x: 50.0, y: 0.0 },
        stroke_px: 3.0,
        color,
    };
    let shape = Annotation::Shape {
        id: AnnotationId::new_v7(),
        kind: ShapeKind::Rect,
        bounds: RectF {
            left: 10.0,
            top: 10.0,
            right: 60.0,
            bottom: 40.0,
        },
        stroke_px: 3.0,
        fill: None,
        color,
    };
    let freehand = Annotation::Freehand {
        id: AnnotationId::new_v7(),
        points: vec![PointF { x: 0.0, y: 0.0 }, PointF { x: 20.0, y: 20.0 }],
        stroke_px: 3.0,
        color,
    };
    let highlighter = Annotation::Highlighter {
        id: AnnotationId::new_v7(),
        points: vec![PointF { x: 0.0, y: 0.0 }, PointF { x: 20.0, y: 0.0 }],
        stroke_px: 16.0,
        color: ColorRgba8::new(color.r, color.g, color.b, 110),
    };
    let badge = Annotation::StepBadge {
        id: AnnotationId::new_v7(),
        center: PointF { x: 30.0, y: 30.0 },
        radius_px: 13.0,
        color,
    };
    let text = Annotation::Text {
        id: AnnotationId::new_v7(),
        rect: RectF {
            left: 10.0,
            top: 10.0,
            right: 100.0,
            bottom: 40.0,
        },
        content: "Note".into(),
        font_size_px: 16.0,
        color: ColorRgba8::new(255, 255, 255, 255),
        bg: TextBgStyle::Pill(color),
    };

    for s in [1.0f32, 7.0f32] {
        if let Annotation::Arrow { stroke_px, .. } = arrow.with_stroke_px(s) {
            assert_eq!(stroke_px, s);
        } else {
            panic!("expected Arrow");
        }
        if let Annotation::Shape { stroke_px, .. } = shape.with_stroke_px(s) {
            assert_eq!(stroke_px, s);
        } else {
            panic!("expected Shape");
        }
        if let Annotation::Freehand { stroke_px, .. } = freehand.with_stroke_px(s) {
            assert_eq!(stroke_px, s);
        } else {
            panic!("expected Freehand");
        }
        if let Annotation::Highlighter { stroke_px, .. } = highlighter.with_stroke_px(s) {
            assert_eq!(stroke_px, highlighter_stroke_from_base(s));
            if s == 1.0 {
                assert!(stroke_px < 16.0);
            }
        } else {
            panic!("expected Highlighter");
        }
        if let Annotation::StepBadge { radius_px, .. } = badge.with_stroke_px(s) {
            assert_eq!(radius_px, step_badge_radius_from_stroke(s));
            if s == 1.0 {
                assert!(radius_px < 13.0);
            }
        } else {
            panic!("expected StepBadge");
        }
        if let Annotation::Text { font_size_px, .. } = text.with_stroke_px(s) {
            assert_eq!(font_size_px, text_font_size_from_stroke(s));
        } else {
            panic!("expected Text");
        }
    }

    if let Annotation::Text { bg, .. } = text.with_color(color) {
        assert_eq!(bg, TextBgStyle::Pill(color));
    } else {
        panic!("expected Text");
    }

    let yellow = ColorRgba8::new(250, 204, 21, 255);
    if let Annotation::Text {
        color: c_out,
        bg: bg_out,
        ..
    } = text.with_color(yellow)
    {
        assert_eq!(bg_out, TextBgStyle::Pill(yellow));
        assert_eq!(c_out, contrast_text_for_pill(yellow));
    } else {
        panic!("expected Text");
    }

    let translucent_text = Annotation::Text {
        id: AnnotationId::new_v7(),
        rect: RectF {
            left: 10.0,
            top: 10.0,
            right: 100.0,
            bottom: 40.0,
        },
        content: "Translucent".into(),
        font_size_px: 16.0,
        color: ColorRgba8::new(255, 255, 255, 255),
        bg: TextBgStyle::Translucent(DEFAULT_TEXT_TRANSLUCENT_BG),
    };
    if let Annotation::Text { color: tc, bg, .. } = translucent_text.with_color(color) {
        assert_eq!(tc, color);
        assert_eq!(bg, TextBgStyle::Translucent(DEFAULT_TEXT_TRANSLUCENT_BG));
    } else {
        panic!("expected Text");
    }

    let plain_text = Annotation::Text {
        id: AnnotationId::new_v7(),
        rect: RectF {
            left: 10.0,
            top: 10.0,
            right: 100.0,
            bottom: 40.0,
        },
        content: "Plain".into(),
        font_size_px: 16.0,
        color: ColorRgba8::new(255, 255, 255, 255),
        bg: TextBgStyle::None,
    };
    if let Annotation::Text { color: tc, bg, .. } = plain_text.with_color(color) {
        assert_eq!(tc, color);
        assert_eq!(bg, TextBgStyle::None);
    } else {
        panic!("expected Text");
    }

    let outline_text = Annotation::Text {
        id: AnnotationId::new_v7(),
        rect: RectF {
            left: 10.0,
            top: 10.0,
            right: 100.0,
            bottom: 40.0,
        },
        content: "Outline".into(),
        font_size_px: 16.0,
        color: ColorRgba8::new(255, 255, 255, 255),
        bg: text_bg_for_color(yellow),
    };
    if let Annotation::Text { bg, .. } = outline_text.with_color(color) {
        assert_eq!(bg, TextBgStyle::Outline(color));
    } else {
        panic!("expected Text");
    }
}
