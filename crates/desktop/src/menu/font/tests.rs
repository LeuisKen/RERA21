use super::*;
use crate::canvas::as_pixels;

#[test]
fn bitmap_cell_uses_cached_ink_inside_the_slot_even_with_native_labels() {
    let mut c = Canvas::new();
    c.labels.begin();
    let ink = [210, 80, 12, 255];
    let cell = (3, 4, 14, 16);
    if with_engine_value(|eng| mapped_glyph(&eng.font_ref(), 'A'))
        .flatten()
        .is_none()
    {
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
    let actual = with_engine_value(|eng| {
        eng.font_ref()
            .localized_strings()
            .find_by_id(swash::StringId::PostScript, None)
            .unwrap()
            .to_string()
    })
    .unwrap();
    assert_eq!(actual, "PingFangSC-Regular");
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
