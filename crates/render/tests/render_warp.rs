use std::sync::Arc;

use snip_core::document::{
    Annotation, AnnotationId, CaptureId, ColorRgba8, Document, PointF, RectF, RedactionRegion,
    RedactionStyle, RgbaBuffer, ShapeKind, TextBgStyle, DEFAULT_TEXT_TRANSLUCENT_BG,
};
use snip_core::geometry::PhysicalRect;
use snip_render::device::RenderDevice;
use snip_render::export::{
    burn_redactions, decode_png, encode_dibv5, encode_png, generate_thumbnail,
    rasterize_document_offscreen, resize_max_long_edge, OffscreenRenderer, THUMB_MAX_WIDTH_PX,
};

fn build_gradient_image(w: u32, h: u32) -> RgbaBuffer {
    let mut bytes = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            bytes.push(((x * 255) / w.max(1)) as u8);
            bytes.push(((y * 255) / h.max(1)) as u8);
            bytes.push(((x ^ y) & 0xff) as u8);
            bytes.push(255);
        }
    }
    RgbaBuffer::new_checked(w, h, bytes).unwrap()
}

#[test]
fn warp_device_lifecycle_and_resize_and_thumbnail() {
    let mut dev = RenderDevice::new_warp().expect("WARP RenderDevice should initialize");
    assert!(dev.is_active());
    let dc = dev.create_context().expect("D2D context from WARP");

    let large = build_gradient_image(800, 400);
    let capped = resize_max_long_edge(Some(&dc), &large, Some(400)).unwrap();
    assert_eq!(capped.width, 400);
    assert_eq!(capped.height, 200);

    let thumb = generate_thumbnail(Some(&dc), &large).unwrap();
    assert_eq!(thumb.width, THUMB_MAX_WIDTH_PX);
    assert_eq!(thumb.height, 160);

    // Small capture must not upscale thumbnail
    let small = build_gradient_image(120, 80);
    let small_thumb = generate_thumbnail(Some(&dc), &small).unwrap();
    assert_eq!(small_thumb.width, 120);
    assert_eq!(small_thumb.height, 80);

    drop(dc);
    dev.teardown();
    assert!(!dev.is_active());
}

#[test]
fn burn_redactions_solid_and_mosaic_eliminates_original_pixels() {
    let w = 64u32;
    let h = 64u32;
    let src = build_gradient_image(w, h);

    let solid_color = ColorRgba8::new(10, 20, 30, 255);
    let solid_rect = PhysicalRect::from_xywh(8, 8, 16, 16);
    let mosaic_rect = PhysicalRect::from_xywh(32, 32, 16, 16);

    let redacted = burn_redactions(
        &src,
        &[
            RedactionRegion {
                id: AnnotationId::new_v7(),
                rect: solid_rect,
                style: RedactionStyle::Solid(solid_color),
            },
            RedactionRegion {
                id: AnnotationId::new_v7(),
                rect: mosaic_rect,
                style: RedactionStyle::Mosaic { block_px: 16 },
            },
        ],
    );

    // Every pixel in solid region equals solid_color
    for y in solid_rect.top..solid_rect.bottom {
        for x in solid_rect.left..solid_rect.right {
            let i = ((y as u32 * w + x as u32) * 4) as usize;
            assert_eq!(&redacted.bytes[i..i + 4], &[10, 20, 30, 255]);
        }
    }

    // Every pixel inside the 16x16 mosaic block has identical uniform average
    let first_idx = ((mosaic_rect.top as u32 * w + mosaic_rect.left as u32) * 4) as usize;
    let block_rgb = [
        redacted.bytes[first_idx],
        redacted.bytes[first_idx + 1],
        redacted.bytes[first_idx + 2],
        redacted.bytes[first_idx + 3],
    ];
    for y in mosaic_rect.top..mosaic_rect.bottom {
        for x in mosaic_rect.left..mosaic_rect.right {
            let i = ((y as u32 * w + x as u32) * 4) as usize;
            assert_eq!(&redacted.bytes[i..i + 4], &block_rgb);
        }
    }
}

#[test]
fn png_roundtrip_and_dibv5_header_format() {
    let mut buf = RgbaBuffer::new_checked(2, 2, vec![0; 16]).unwrap();
    // Top row: Red, Green; Bottom row: Blue, White
    buf.bytes = vec![
        255, 0, 0, 255, 0, 255, 0, 255, // y=0
        0, 0, 255, 255, 255, 255, 255, 255, // y=1
    ];

    let png_bytes = encode_png(&buf).expect("encode_png");
    let decoded = decode_png(&png_bytes).expect("decode_png");
    assert_eq!(decoded, buf);

    let dib = encode_dibv5(&buf);
    assert_eq!(dib.len(), 124 + 16);
    assert_eq!(u32::from_le_bytes(dib[0..4].try_into().unwrap()), 124);
    assert_eq!(i32::from_le_bytes(dib[4..8].try_into().unwrap()), 2);
    assert_eq!(i32::from_le_bytes(dib[8..12].try_into().unwrap()), 2); // bottom-up
    assert_eq!(u16::from_le_bytes(dib[14..16].try_into().unwrap()), 32);
    assert_eq!(u32::from_le_bytes(dib[16..20].try_into().unwrap()), 3); // BI_BITFIELDS
                                                                        // Bottom-up first row in DIB must be y=1 (Blue in BGRA: [255, 0, 0, 255])
    assert_eq!(&dib[124..128], &[255, 0, 0, 255]);
    // Bottom-up second row, pixel 0 must be y=0 (Red in BGRA: [0, 0, 255, 255])
    assert_eq!(&dib[132..136], &[0, 0, 255, 255]);
}

#[test]
fn highlighter_tints_paper_without_covering_dark_text() {
    let dev = RenderDevice::new_warp().expect("WARP");
    let dc = dev.create_context().expect("dc");
    let mut base = RgbaBuffer::new_checked(80, 32, vec![255; 80 * 32 * 4]).unwrap();
    let offset = |x: usize| (16 * 80 + x) * 4;
    for (x, gray) in [(20, 0), (30, 48), (40, 128)] {
        base.bytes[offset(x)..offset(x) + 3].fill(gray);
    }
    let mut doc = Document::new(CaptureId::new_v7(), Arc::new(base));
    doc.annotations.push(Annotation::Highlighter {
        id: AnnotationId::new_v7(),
        points: vec![PointF { x: 10.0, y: 16.0 }, PointF { x: 60.0, y: 16.0 }],
        stroke_px: 14.0,
        color: ColorRgba8::new(250, 204, 21, 110),
    });

    let blend = unsafe { dc.GetPrimitiveBlend() };
    let out = rasterize_document_offscreen(&dc, dev.dwrite().unwrap(), &doc).unwrap();
    assert_eq!(unsafe { dc.GetPrimitiveBlend() }, blend);
    let pixel = |x| &out.bytes[offset(x)..offset(x) + 4];
    assert_eq!(pixel(20), [0, 0, 0, 255]);
    assert_eq!(pixel(30), [48, 48, 48, 255]);
    assert_eq!(pixel(40), [128, 128, 128, 255]);
    let paper = pixel(50);
    assert!(
        paper[0] > 245 && paper[1] > 220 && paper[2] < 180,
        "{paper:?}"
    );
    assert_eq!(pixel(75), [255; 4]);
}

#[test]
fn highlighter_keeps_dense_glyphs_uniform_across_tile_boundaries() {
    let dev = RenderDevice::new_warp().expect("WARP");
    let dc = dev.create_context().unwrap();
    let offset = |x: usize, y: usize| (y * 96 + x) * 4;
    for (paper, ink) in [(32, 208), (255, 32)] {
        let mut base =
            RgbaBuffer::new_checked(96, 40, [paper, paper, paper, 255].repeat(96 * 40)).unwrap();
        // Repeated thin and bold stems can line up with a regular sampling grid.
        for y in 14..26 {
            for x in 20..76 {
                let thickness = if x < 48 { 1 } else { 2 };
                if (x - 20) % 3 < thickness {
                    let i = offset(x, y);
                    base.bytes[i..i + 3].fill(ink);
                }
            }
        }
        let mut doc = Document::new(CaptureId::new_v7(), Arc::new(base));
        doc.annotations.push(Annotation::Highlighter {
            id: AnnotationId::new_v7(),
            points: vec![PointF { x: 4.0, y: 20.0 }, PointF { x: 92.0, y: 20.0 }],
            stroke_px: 18.0,
            color: ColorRgba8::new(239, 68, 68, 110),
        });
        let out = rasterize_document_offscreen(&dc, dev.dwrite().unwrap(), &doc).unwrap();
        let pixel = |x, y| &out.bytes[offset(x, y)..offset(x, y) + 4];
        let tinted = pixel(10, 20);
        assert_ne!(tinted, [paper, paper, paper, 255]);
        for y in 14..26 {
            for x in 20..76 {
                let i = offset(x, y);
                let original = &doc.base_image.bytes[i..i + 4];
                let expected = if original[0] == ink { original } else { tinted };
                assert_eq!(pixel(x, y), expected, "paper={paper}, x={x}, y={y}");
            }
        }
    }
}

#[test]
fn highlighter_adapts_across_dark_and_light_panels_in_one_stroke() {
    let dev = RenderDevice::new_warp().expect("WARP");
    let dc = dev.create_context().expect("dc");
    let row = [
        [24, 26, 32, 255].repeat(80),
        [255; 4].repeat(72),
        [128, 128, 128, 255].repeat(48),
    ]
    .concat();
    let mut base = RgbaBuffer::new_checked(200, 40, row.repeat(40)).unwrap();
    let offset = |x: usize| (20 * 200 + x) * 4;
    for (x, gray) in [(24, 255), (32, 210), (48, 140), (112, 0)] {
        base.bytes[offset(x)..offset(x) + 3].fill(gray);
    }
    let mut doc = Document::new(CaptureId::new_v7(), Arc::new(base));
    doc.annotations.push(Annotation::Highlighter {
        id: AnnotationId::new_v7(),
        points: vec![PointF { x: 16.0, y: 20.0 }, PointF { x: 184.0, y: 20.0 }],
        stroke_px: 14.0,
        color: ColorRgba8::new(250, 204, 21, 110),
    });

    let out = rasterize_document_offscreen(&dc, dev.dwrite().unwrap(), &doc).unwrap();
    let pixel = |x| &out.bytes[offset(x)..offset(x) + 4];
    let dark = pixel(60);
    assert!(dark[0] > 95 && dark[1] > 75 && dark[2] <= 32, "{dark:?}");
    assert_eq!(pixel(24), [255; 4]);
    assert_eq!(pixel(32), [210, 210, 210, 255]);
    assert_eq!(pixel(48), [140, 140, 140, 255]);
    assert_eq!(pixel(112), [0, 0, 0, 255]);
    assert!(pixel(128)[2] < 180);
    assert!(pixel(168)[0] > 165 && pixel(168)[2] < 100);
    assert_eq!(pixel(4), [24, 26, 32, 255]);

    doc.crop_rect = Some(PhysicalRect::from_xywh(13, 9, 172, 22));
    let crop = rasterize_document_offscreen(&dc, dev.dwrite().unwrap(), &doc).unwrap();
    let row = 11 * 172 * 4;
    assert_eq!(
        &crop.bytes[row..row + 172 * 4],
        &out.bytes[offset(13)..offset(185)]
    );
}

#[test]
fn highlighter_ignores_pixels_hidden_by_redactions() {
    let dev = RenderDevice::new_warp().expect("WARP");
    let dc = dev.create_context().unwrap();
    let base = RgbaBuffer::new_checked(80, 32, [0, 0, 0, 255].repeat(80 * 32)).unwrap();
    let mut doc = Document::new(CaptureId::new_v7(), Arc::new(base));
    doc.annotations.push(Annotation::Highlighter {
        id: AnnotationId::new_v7(),
        points: vec![PointF { x: 4.0, y: 16.0 }, PointF { x: 76.0, y: 16.0 }],
        stroke_px: 14.0,
        color: ColorRgba8::new(59, 130, 246, 110),
    });
    let render =
        |doc: &Document| rasterize_document_offscreen(&dc, dev.dwrite().unwrap(), doc).unwrap();
    let dark = render(&doc);
    assert!(dark.bytes[(16 * 80 + 40) * 4 + 2] > 100);

    doc.redactions.push(RedactionRegion {
        id: AnnotationId::new_v7(),
        rect: PhysicalRect::from_xywh(24, 0, 32, 32),
        style: RedactionStyle::default(),
    });
    let before = render(&doc);
    for row in Arc::make_mut(&mut doc.base_image)
        .bytes
        .as_chunks_mut::<{ 80 * 4 }>()
        .0
    {
        row[24 * 4..56 * 4].fill(255);
    }
    assert_eq!(render(&doc), before);
}

#[test]
fn render_document_export_composes_all_annotations_and_crop() {
    let dev = RenderDevice::new_warp().expect("WARP");
    let dc = dev.create_context().expect("dc");
    let dwrite = dev.dwrite().expect("dwrite");

    let base = Arc::new(RgbaBuffer::new_checked(240, 180, vec![25u8; 240 * 180 * 4]).unwrap());
    let mut doc = Document::new(CaptureId::new_v7(), base);
    doc.crop_rect = Some(PhysicalRect::from_xywh(20, 10, 200, 150));
    doc.redactions.push(RedactionRegion {
        id: AnnotationId::new_v7(),
        rect: PhysicalRect::from_xywh(30, 20, 32, 16),
        style: RedactionStyle::Solid(ColorRgba8::new(12, 14, 18, 255)),
    });
    doc.annotations.push(Annotation::Highlighter {
        id: AnnotationId::new_v7(),
        points: vec![PointF { x: 40.0, y: 60.0 }, PointF { x: 180.0, y: 60.0 }],
        stroke_px: 14.0,
        color: ColorRgba8::new(250, 204, 21, 110),
    });
    doc.annotations.push(Annotation::Freehand {
        id: AnnotationId::new_v7(),
        points: vec![
            PointF { x: 40.0, y: 90.0 },
            PointF { x: 80.0, y: 110.0 },
            PointF { x: 120.0, y: 95.0 },
        ],
        stroke_px: 3.0,
        color: ColorRgba8::new(56, 189, 248, 255),
    });
    doc.annotations.push(Annotation::Shape {
        id: AnnotationId::new_v7(),
        kind: ShapeKind::Rect,
        bounds: RectF {
            left: 140.0,
            top: 80.0,
            right: 195.0,
            bottom: 130.0,
        },
        stroke_px: 3.0,
        fill: None,
        color: ColorRgba8::new(239, 68, 68, 255),
    });
    doc.annotations.push(Annotation::Arrow {
        id: AnnotationId::new_v7(),
        start: PointF { x: 30.0, y: 140.0 },
        end: PointF { x: 130.0, y: 140.0 },
        stroke_px: 4.0,
        color: ColorRgba8::new(34, 197, 94, 255),
    });
    doc.annotations.push(Annotation::StepBadge {
        id: AnnotationId::new_v7(),
        center: PointF { x: 170.0, y: 35.0 },
        radius_px: 13.0,
        color: ColorRgba8::new(239, 68, 68, 255),
    });
    doc.annotations.push(Annotation::Text {
        id: AnnotationId::new_v7(),
        rect: RectF {
            left: 70.0,
            top: 22.0,
            right: 160.0,
            bottom: 50.0,
        },
        content: "Paso crítico".into(),
        font_size_px: 16.0,
        color: ColorRgba8::new(255, 255, 255, 255),
        bg: TextBgStyle::Pill(ColorRgba8::new(15, 23, 42, 220)),
    });

    let out1 = rasterize_document_offscreen(&dc, dwrite, &doc).expect("rasterize 1");
    let out2 = rasterize_document_offscreen(&dc, dwrite, &doc).expect("rasterize 2");
    assert_eq!(out1.width, 200);
    assert_eq!(out1.height, 150);
    assert_eq!(out1, out2);

    // Verify redaction pixel (cropped (30-20=10, 20-10=10)) equals solid redaction RGB
    let red_idx = (10 * 200 + 10) * 4;
    assert_eq!(&out1.bytes[red_idx..red_idx + 3], &[12, 14, 18]);

    // Verify step badge at cropped (170-20=150, 35-10=25) was painted (non-background)
    let badge_idx = (25 * 200 + 150) * 4;
    assert_ne!(&out1.bytes[badge_idx..badge_idx + 3], &[25, 25, 25]);
}

#[test]
fn offscreen_renderer_rasterize_resize_and_teardown() {
    let mut renderer = OffscreenRenderer::new();
    assert!(!renderer.is_active());
    assert_eq!(renderer.backend_name(), "inactive");

    let base = Arc::new(build_gradient_image(800, 400));
    let mut doc = Document::new(CaptureId::new_v7(), base);
    doc.annotations.push(Annotation::StepBadge {
        id: AnnotationId::new_v7(),
        center: PointF { x: 80.0, y: 80.0 },
        radius_px: 14.0,
        color: ColorRgba8::new(56, 189, 248, 255),
    });

    let rendered = renderer.rasterize_document(&doc).expect("rasterize");
    assert_eq!(rendered.width, 800);
    assert_eq!(rendered.height, 400);
    assert!(renderer.is_active());
    assert_ne!(renderer.backend_name(), "inactive");

    let resized = renderer
        .resize_max_long_edge(&rendered, Some(400))
        .expect("resize");
    assert_eq!(resized.width, 400);
    assert_eq!(resized.height, 200);

    let thumb = renderer.generate_thumbnail(&rendered).expect("thumb");
    assert_eq!(thumb.width, THUMB_MAX_WIDTH_PX);
    assert_eq!(thumb.height, 160);

    renderer.teardown();
    assert!(!renderer.is_active());
    assert_eq!(renderer.backend_name(), "inactive");
}

#[test]
fn thin_stroke_and_elevation_shadows_render_distinctly_on_white() {
    let dev = RenderDevice::new_warp().expect("WARP");
    let dc = dev.create_context().expect("dc");
    let dwrite = dev.dwrite().expect("dwrite");

    let count_non_white = |stroke_px: f32| -> usize {
        let base = Arc::new(RgbaBuffer::new_checked(160, 60, vec![255u8; 160 * 60 * 4]).unwrap());
        let mut doc = Document::new(CaptureId::new_v7(), base);
        doc.annotations.push(Annotation::Shape {
            id: AnnotationId::new_v7(),
            kind: ShapeKind::Line,
            bounds: RectF {
                left: 20.0,
                top: 25.0,
                right: 140.0,
                bottom: 25.0,
            },
            stroke_px,
            fill: None,
            color: ColorRgba8::new(239, 68, 68, 255),
        });
        let out = rasterize_document_offscreen(&dc, dwrite, &doc).expect("rasterize line");
        out.bytes
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[0] < 252 || px[1] < 252 || px[2] < 252)
            .count()
    };

    let thin_px = count_non_white(1.0);
    let thick_px = count_non_white(5.0);
    assert!(thin_px > 0);
    assert!(
        thin_px < thick_px,
        "thin={thin_px} should be < thick={thick_px}"
    );

    let white_bg = Arc::new(RgbaBuffer::new_checked(240, 160, vec![255u8; 240 * 160 * 4]).unwrap());
    let mut doc = Document::new(CaptureId::new_v7(), white_bg);
    doc.annotations.push(Annotation::Shape {
        id: AnnotationId::new_v7(),
        kind: ShapeKind::Rect,
        bounds: RectF {
            left: 20.0,
            top: 20.0,
            right: 90.0,
            bottom: 60.0,
        },
        stroke_px: 2.0,
        fill: None,
        color: ColorRgba8::new(59, 130, 246, 255),
    });
    doc.annotations.push(Annotation::Arrow {
        id: AnnotationId::new_v7(),
        start: PointF { x: 110.0, y: 40.0 },
        end: PointF { x: 210.0, y: 40.0 },
        stroke_px: 2.5,
        color: ColorRgba8::new(239, 68, 68, 255),
    });
    doc.annotations.push(Annotation::Text {
        id: AnnotationId::new_v7(),
        rect: RectF {
            left: 20.0,
            top: 90.0,
            right: 120.0,
            bottom: 120.0,
        },
        content: "Etiqueta".into(),
        font_size_px: 15.0,
        color: ColorRgba8::new(255, 255, 255, 255),
        bg: TextBgStyle::Outline(ColorRgba8::new(59, 130, 246, 255)),
    });
    doc.annotations.push(Annotation::StepBadge {
        id: AnnotationId::new_v7(),
        center: PointF { x: 185.0, y: 110.0 },
        radius_px: 12.0,
        color: ColorRgba8::new(250, 204, 21, 255),
    });

    let out1 = rasterize_document_offscreen(&dc, dwrite, &doc).expect("rasterize shadows 1");
    let out2 = rasterize_document_offscreen(&dc, dwrite, &doc).expect("rasterize shadows 2");
    assert_eq!(out1, out2);

    let px_at = |x: usize, y: usize| -> [u8; 3] {
        let i = (y * 240 + x) * 4;
        [out1.bytes[i], out1.bytes[i + 1], out1.bytes[i + 2]]
    };

    // 8 px above the rect (x=55, y=10) stays pure white
    assert_eq!(px_at(55, 10), [255, 255, 255]);
    // 3 px below the rect bottom edge (x=55, y=63) has subtle neutral shadow
    let rect_shadow = px_at(55, 63);
    assert!(
        rect_shadow[0] < 255 && rect_shadow[0] > 150,
        "rect shadow: {rect_shadow:?}"
    );

    // 8 px above arrow shaft (x=150, y=30) stays pure white
    assert_eq!(px_at(150, 30), [255, 255, 255]);
    // 3 px below arrow shaft (x=150, y=43) has subtle shadow
    let arrow_shadow = px_at(150, 43);
    assert!(
        arrow_shadow[0] < 255 && arrow_shadow[0] > 150,
        "arrow shadow: {arrow_shadow:?}"
    );

    // 8 px above text pill (x=55, y=80) stays pure white
    assert_eq!(px_at(55, 80), [255, 255, 255]);
    // 3 px below text pill bottom casts subtle shadow (search around y=118..126)
    let pill_shadow = (116..=126)
        .map(|y| px_at(55, y))
        .find(|rgb| rgb[0] < 255 && rgb[0] > 150 && rgb[0] == rgb[1] && rgb[1] == rgb[2]);
    assert!(
        pill_shadow.is_some(),
        "expected subtle neutral shadow below text pill"
    );
}

#[test]
fn translucent_text_backdrop_blends_subtly_over_bright_background() {
    let dev = RenderDevice::new_warp().expect("WARP");
    let dc = dev.create_context().expect("dc");
    let dwrite = dev.dwrite().expect("dwrite");

    let white_bg = Arc::new(RgbaBuffer::new_checked(200, 80, vec![255u8; 200 * 80 * 4]).unwrap());
    let mut doc = Document::new(CaptureId::new_v7(), white_bg);
    doc.annotations.push(Annotation::Text {
        id: AnnotationId::new_v7(),
        rect: RectF {
            left: 20.0,
            top: 20.0,
            right: 160.0,
            bottom: 52.0,
        },
        content: "   ".into(),
        font_size_px: 16.0,
        color: ColorRgba8::new(239, 68, 68, 255),
        bg: TextBgStyle::Translucent(DEFAULT_TEXT_TRANSLUCENT_BG),
    });

    let out = rasterize_document_offscreen(&dc, dwrite, &doc).expect("rasterize translucent");
    let i = (34 * 200 + 34) * 4;
    let rgb = [out.bytes[i], out.bytes[i + 1], out.bytes[i + 2]];
    assert!(
        rgb[0] > 110 && rgb[0] < 210,
        "expected translucent backdrop (~44% dark over white), got {rgb:?}"
    );
}
