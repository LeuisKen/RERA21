use super::*;
use crate::canvas::as_pixels;

#[test]
fn bitmap_cell_uses_cached_ink_inside_the_slot_even_with_native_labels() {
    let mut c = Canvas::new();
    c.labels.begin();
    let ink = [210, 80, 12, 255];
    let cell = (3, 4, 14, 16);
    if !with_engine_value(|eng| eng.has_glyph('A')).unwrap_or(false) {
        assert!(!fill_bitmap_cell(&mut c, 'A', cell, ink));
        return;
    }
    assert!(fill_bitmap_cell(&mut c, 'A', cell, ink));
    assert!(c.labels.ops.is_empty());
    let mut visible = false;
    for (i, px) in as_pixels(&c.pixels).iter().enumerate() {
        if px[3] == 0 {
            continue;
        }
        assert!((3..17).contains(&(i % c.w)) && (4..20).contains(&(i / c.w)));
        visible |= px[0] > px[1] && px[1] > px[2];
    }
    assert!(visible);
}

#[test]
fn platform_font_renders_regular_and_bold_overlay_and_canvas() {
    struct MockFont;

    impl PlatformFont for MockFont {
        fn metrics(&self, _bold: bool, ppem: f32) -> FontMetrics {
            FontMetrics {
                ascent: ppem * 0.8,
                descent: ppem * 0.2,
            }
        }

        fn has_glyph(&self, _bold: bool, ch: char) -> bool {
            ch != '\0'
        }

        fn advance(&self, _bold: bool, ch: char, size: f32) -> Option<f32> {
            Some(if ch.is_ascii() { size * 0.6 } else { size })
        }

        fn rasterize(&self, bold: bool, ch: char, ppem: u32) -> Option<RasterGlyph> {
            if ch == ' ' {
                return Some(RasterGlyph {
                    mask: Vec::new(),
                    left: 0,
                    top: 0,
                    width: 0,
                    height: 0,
                });
            }
            let w = ppem.max(2);
            let h = ppem.max(2);
            let cover = if bold { 255u8 } else { 140u8 };
            Some(RasterGlyph {
                mask: vec![cover; (w * h) as usize],
                left: 0,
                top: (h * 4 / 5) as i32,
                width: w,
                height: h,
            })
        }
    }

    let provider: Arc<dyn PlatformFont> = Arc::new(MockFont);
    let mut regular = FontEngine::from_platform(Arc::clone(&provider), false);
    let mut bold = regular.bold_face();
    let mut c_reg = Canvas::new();
    let mut c_bold = Canvas::new();
    regular.paint(
        &mut c_reg,
        "红A",
        10,
        10,
        200,
        16,
        false,
        [255, 220, 0, 255],
        None,
        1.0,
    );
    bold.paint(
        &mut c_bold,
        "红A",
        10,
        10,
        200,
        16,
        false,
        [255, 220, 0, 255],
        None,
        1.0,
    );
    assert!(
        as_pixels(&c_reg.pixels)
            .iter()
            .any(|p| p[0] > 100 && p[3] > 0)
    );
    assert!(
        as_pixels(&c_bold.pixels)
            .iter()
            .any(|p| p[0] > 200 && p[3] > 0)
    );
    assert_ne!(c_reg.pixels, c_bold.pixels);
}

#[cfg(target_os = "macos")]
#[test]
fn hvgl_only_font_is_rejected_by_read_face() {
    let path = "/System/Library/PrivateFrameworks/FontServices.framework/Resources/Reserved/PingFangUI.ttc";
    if std::path::Path::new(path).exists() {
        assert!(read_face(path).is_none());
    }
}

#[test]
fn bold_layer_invalidates_cached_text_and_resets_before_menu() {
    let mut labels = Labels::default();
    let mut overlay = Overlay::new(320, 240);
    let line = |q: &mut Labels| q.line("RERA21", 8, 8, 180, 22, false, [255; 4], None, 320);
    labels.begin();
    line(&mut labels);
    assert!(overlay.update(&labels));
    let regular = overlay.pixels.pixels.clone();
    labels.begin_bold();
    line(&mut labels);
    assert!(overlay.update(&labels));
    assert!(!overlay.update(&labels));
    labels.clear();
    line(&mut labels);
    assert!(overlay.update(&labels));
    assert_eq!(labels.weight, Weight::Regular);
    assert_eq!(overlay.pixels.pixels, regular);
}

#[test]
fn native_utf8_lines_reuse_storage_and_stop_at_the_row_edge() {
    if with_engine_value(|_| ()).is_none() {
        return;
    }
    let mut c = Canvas::new();
    c.labels.begin();
    let msg = "HUD 123";
    c.text(msg, 2, 20, 14, [255; 4]);
    assert_eq!(&c.labels.text, msg);
    assert!(!c.labels.intersects(700, 20, 32, 16, 1280));
    let n = c.labels.text.capacity();
    c.labels.begin();
    assert_eq!(c.labels.text.capacity(), n);
    label(
        &mut c,
        "A中B",
        0,
        14,
        line_width("A中", 14),
        14,
        false,
        [255; 4],
    );
    assert_eq!(&c.labels.text, "A中");
    c.labels.begin();
    world_label(&mut c, "UNIT", 120, 80, 14, [255; 4]);
    assert!(c.labels.ops.is_empty());
    assert!(c.pixels.iter().any(|&v| v > 0));
    c.clear([0, 0, 0, 255]);
    let mut layer = Overlay::new(1280, 960);
    layer.update(&c.labels);
    assert_eq!(layer.capture(&c).pixels, c.pixels);
}

#[test]
fn regular_shadow_composes_premultiplied_coverage() {
    let mut c = Canvas {
        labels: Default::default(),
        w: 1,
        h: 1,
        pixels: vec![0; 4],
    };
    blend_pixel(&mut c, 0, 0, SHADOW, 255);
    assert_eq!(c.pixels, [0, 0, 0, 89]);
    blend_pixel(&mut c, 0, 0, [255, 214, 0, 255], 128);
    assert_eq!(c.pixels, [128, 107, 0, 172]);
}

#[test]
fn native_ink_is_cached_then_erased_on_transition() {
    if with_engine_value(|_| ()).is_none() {
        return;
    }
    let mut q = Labels::default();
    q.begin();
    q.line(
        "Test",
        640,
        201,
        144,
        15,
        true,
        [255, 214, 0, 255],
        None,
        800,
    );
    let mut layer = Overlay::new(1120, 840);
    assert!(layer.update(&q));
    assert!(as_pixels(&layer.pixels.pixels).iter().any(|p| p[0] > 180));
    assert!(!layer.update(&q));
    q.cover(630, 195, 170, 42, 800);
    assert!(layer.update(&q));
    assert!(layer.pixels.pixels.iter().all(|&v| v == 0));
    q.begin();
    q.line(
        "Test",
        640,
        201,
        144,
        15,
        true,
        [255, 214, 0, 255],
        None,
        800,
    );
    assert!(layer.update(&q));
    q.begin();
    assert!(layer.update(&q));
    assert!(layer.pixels.pixels.iter().all(|&v| v == 0));
    assert!(layer.dirty.iter().any(|b| *b));
}

#[test]
fn native_cursor_preserves_transparent_gaps_over_text() {
    let mut q = Labels::default();
    q.begin();
    q.line("Text", 100, 100, 80, 15, false, [255; 4], None, 800);
    let mut pixels = vec![255; 12];
    pixels[7] = 0;
    let img = crate::canvas::Image::new(3, 1, pixels);
    q.cursor(&img, 0, 0, 1280);
    assert_eq!(q.ops.len(), 1);
    q.cursor(&img, 160, 160, 1280);
    assert!(matches!(q.ops[1], Op::Cover { x: 160, w: 1, .. }));
    assert!(matches!(q.ops[2], Op::Cover { x: 162, w: 1, .. }));
}

#[cfg(target_os = "macos")]
#[test]
fn installed_regular_face_is_selected_by_name() {
    if std::env::var_os("RERA21_FONT").is_some() || system_regular().is_none() {
        return;
    }
    let (data, _) = system_regular().unwrap();
    let reg_idx = pick_index(&data).unwrap();
    let actual = FontRef::from_index(&data, reg_idx)
        .unwrap()
        .localized_strings()
        .find_by_id(swash::StringId::PostScript, None)
        .unwrap()
        .to_string();
    assert_eq!(actual, "PingFangSC-Regular");
    if let Some(bold_idx) = pick_bold_index(&data) {
        let bold_name = FontRef::from_index(&data, bold_idx)
            .unwrap()
            .localized_strings()
            .find_by_id(swash::StringId::PostScript, None)
            .unwrap()
            .to_string();
        assert!(
            matches!(
                bold_name.as_str(),
                "PingFangSC-Semibold" | "PingFangSC-Medium"
            ),
            "unexpected bold face: {bold_name}"
        );
    }
    println!("selected face {actual}");
}

fn unit_adv(ch: char) -> i32 {
    if ch == ' ' {
        1
    } else if (ch as u32) > 0x7f {
        2
    } else {
        1
    }
}

#[test]
fn wrap_plain_breaks_cjk_per_glyph() {
    // width 6 → three CJK glyphs (adv 2) fit one line; fourth wraps.
    let lines = wrap_plain("中文换行测", 6, unit_adv);
    assert_eq!(lines, vec!["中文换".to_string(), "行测".to_string()]);
}

#[test]
fn wrap_plain_breaks_latin_on_words() {
    let lines = wrap_plain("one two three", 7, unit_adv);
    assert_eq!(lines, vec!["one two".to_string(), "three".to_string(),]);
}

#[test]
fn wrap_plain_keeps_csf_newlines() {
    let lines = wrap_plain("甲乙\n丙丁", 100, unit_adv);
    assert_eq!(lines, vec!["甲乙".to_string(), "丙丁".to_string()]);
    let crlf = wrap_plain("ab\r\ncd", 100, unit_adv);
    assert_eq!(crlf, vec!["ab".to_string(), "cd".to_string()]);
    let trailing = wrap_plain("ok\n", 100, unit_adv);
    assert_eq!(trailing, vec!["ok".to_string(), String::new()]);
}

#[test]
fn wrap_plain_splits_overlong_latin_word() {
    let lines = wrap_plain("abcdefghij", 4, unit_adv);
    assert_eq!(
        lines,
        vec!["abcd".to_string(), "efgh".to_string(), "ij".to_string(),]
    );
}

#[test]
fn wrap_plain_bounds_empty_width_and_exact_fit() {
    assert!(wrap_plain("hello", 0, unit_adv).is_empty());
    assert!(wrap_plain("hello", -3, unit_adv).is_empty());
    let exact = wrap_plain("abcd", 4, unit_adv);
    assert_eq!(exact, vec!["abcd".to_string()]);
    // Soft wrap must not leave a leading space on the next line.
    let spaced = wrap_plain("aa bb", 2, unit_adv);
    assert_eq!(spaced, vec!["aa".to_string(), "bb".to_string()]);
}

#[test]
fn wrap_plain_mixed_cjk_latin_inside_skirmish_width() {
    // Synthetic advances: CJK 14, ASCII 8, space 4 — skirmish box is 394.
    let adv = |ch: char| {
        if ch == ' ' {
            4
        } else if (ch as u32) > 0x7f {
            14
        } else {
            8
        }
    };
    let text = "特种部队可空降至战场。Airborne troops land behind enemy lines.";
    let lines = wrap_plain(text, 394, adv);
    assert!(
        lines.len() >= 2,
        "expected wrap inside 394px, got {lines:?}"
    );
    for line in &lines {
        let w: i32 = line.chars().map(adv).sum();
        assert!(w <= 394, "line {line:?} width {w} exceeds box");
    }
    // Three lines of size-14 text at step 15 fit the ~46px skirmish box.
    let line_h = 14i32 + WRAP_LINE_GAP;
    assert!(line_h.saturating_mul(3) <= 46);
}

#[test]
fn label_wrap_smoke_handles_newline_and_long_token() {
    let mut c = Canvas {
        labels: Default::default(),
        w: 64,
        h: 64,
        pixels: vec![0; 64 * 64 * 4],
    };
    // Must not panic or re-enter the font mutex via label(); empty pixels OK if
    // the host has no CJK face and the bitmap fallback skips some glyphs.
    label_wrap(
        &mut c,
        "Hello\nWorld-and-a-very-long-token",
        2,
        2,
        40,
        46,
        14,
        [255, 255, 0, 255],
    );
    let lines = wrap_plain("Hello\nWorld-and-a-very-long-token", 40, |_| {
        fallback_advance(14)
    });
    assert!(
        lines.len() >= 3,
        "newline + long token should wrap: {lines:?}"
    );
}

#[test]
fn measure_wrap_shrinks_short_text_and_wraps_long() {
    let short = measure_wrap("就绪", 280, 12);
    assert!(
        short.0 > 0 && short.0 < 280,
        "short tip must hug content: {short:?}"
    );
    assert_eq!(short.1, wrap_line_height(12));

    let long = measure_wrap("abcdefghijklmnopqrstuvwxyzABCDEF", 40, 12);
    assert!(long.0 <= 40, "wrapped width must stay in max: {long:?}");
    assert!(
        long.1 >= wrap_line_height(12) * 2,
        "long ASCII must wrap to multiple lines: {long:?}"
    );

    assert_eq!(measure_wrap("", 40, 12), (0, 0));
    assert_eq!(measure_wrap("x", 0, 12), (0, 0));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn bottom_corner_upload_can_read_every_aligned_row() {
    let mut overlay = Overlay::new(2670, 1200);
    let first = overlay.dirty.len() - 3;
    overlay.dirty[first..].fill(true);
    let mut pixels = 0;
    overlay.for_each_upload(|origin, size, data, pitch| {
        assert_eq!(origin.x, 2304);
        assert_eq!(origin.y, 1152 + pixels / 366);
        assert_eq!(size.width, 366);
        let row_bytes = size.width * 4;
        for alignment in [4, 16, 64, 256, 512] {
            let copy = row_bytes.next_multiple_of(alignment).min(pitch);
            let end = ((size.height - 1) * pitch + copy) as usize;
            assert!(
                end <= data.len(),
                "read ends at {end}, only {} bytes available",
                data.len()
            );
        }
        pixels += size.width * size.height;
    });
    assert_eq!(pixels, 366 * 48);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn partial_overlay_uploads_preserve_row_pixels_and_dirty_coverage() {
    // Test single scanlines, exact tile edges, clipped runs and disjoint updates.
    for (w, h) in [
        (1, 1),
        (129, 1),
        (257, 128),
        (385, 129),
        (512, 256),
        (513, 263),
        (287, 681),
    ] {
        let mut overlay = Overlay::new(w, h);
        let (w, h) = (w as usize, h as usize);
        let stride = w.div_ceil(TILE);
        let pixels = crate::canvas::as_pixels_mut(&mut overlay.pixels.pixels);
        for (index, pixel) in pixels.iter_mut().enumerate() {
            *pixel = (index as u32 + 1).to_le_bytes();
        }
        for pattern in [0u8, 1, 2, 3] {
            for (i, bit) in overlay.dirty.iter_mut().enumerate() {
                *bit = match pattern {
                    0 => false,
                    1 => true,
                    2 => (i % stride + i / stride) % 2 == 1,
                    _ => i % stride != 0,
                };
            }
            let mut covered = vec![false; w * h];
            let mut uploads = 0;
            overlay.for_each_upload(|origin, size, data, pitch| {
                uploads += 1;
                let (x, y) = (origin.x as usize, origin.y as usize);
                let (width, height) = (size.width as usize, size.height as usize);
                let pitch = pitch as usize;
                assert!(width != 0 && height != 0 && x + width <= w && y + height <= h);
                assert_eq!(data.len(), pitch * height);
                for row in 0..height {
                    let start = (y + row) * w + x;
                    let bytes = &data[row * pitch..row * pitch + width * 4];
                    assert_eq!(
                        bytes,
                        &overlay.pixels.pixels[start * 4..(start + width) * 4]
                    );
                    for pixel in &mut covered[start..start + width] {
                        assert!(!*pixel);
                        *pixel = true;
                    }
                }
            });
            for (i, &sent) in covered.iter().enumerate() {
                let tile = (i / w / TILE) * stride + (i % w / TILE);
                assert_eq!(sent, overlay.dirty[tile]);
            }
            if pattern == 0 {
                assert_eq!(uploads, 0);
            } else if pattern == 1 {
                assert_eq!(uploads, h.div_ceil(TILE));
            }
        }
    }
}

#[test]
fn dialog_rebase_moves_native_text_clipping_and_occlusion_together() {
    let mut labels = Labels::default();
    labels.begin();
    labels.line("Test", 250, 202, 123, 15, true, [255; 4], Some(218), 1280);
    labels.cover(246, 200, 65, 20, 1280);
    labels.rebase(240, 180, 800);
    let mut expected = Labels::default();
    expected.begin();
    expected.line("Test", 10, 22, 123, 15, true, [255; 4], Some(38), 800);
    expected.cover(6, 20, 65, 20, 800);
    assert_eq!(labels, expected);
}
