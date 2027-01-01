use super::*;

fn px(c: &Canvas, x: usize, y: usize) -> [u8; 4] {
    let i = (y * c.w + x) * 4;
    [
        c.pixels[i],
        c.pixels[i + 1],
        c.pixels[i + 2],
        c.pixels[i + 3],
    ]
}

#[test]
fn mobile_normals_match_scalar_blits_under_clipping_fades_and_changing_light() {
    let mut rgba = Vec::new();
    let mut material = Vec::new();
    for alpha in [255, 173, 128, 0, 255] {
        for m in 0..=255u8 {
            material.push(m);
            if alpha == SHADOW_A {
                rgba.extend([0, 0, 0, alpha]);
            } else {
                rgba.extend([m, 255 - m, m.wrapping_mul(53), alpha]);
            }
        }
    }
    let mut img = Image::new(256, 5, rgba).with_normals(material);
    img.model_bottom = Some(5);
    img.index_coverage();
    let mut direct = Canvas {
        labels: Default::default(),
        w: 268,
        h: 8,
        pixels: [79, 32, 161, 255].repeat(268 * 8),
    };
    let mut cached = direct.clone();
    let mut cache = MobileRaster::default();
    let plain = crate::lighting::BodyLight::from([3157, 4789, 4096]);
    let mut dim = plain;
    dim.emissive = Some(3989);
    dim.designation = Some([0, 140, 63]);
    dim.modulate(137);
    for light in [plain, dim, plain] {
        for (x, y, opacity) in [
            (266, 0, 255),
            (0, 0, 255),
            (-23, -1, 255),
            (72, 4, 83),
            (8, 0, 0),
        ] {
            direct.blit_faded(&img, x, y, light, opacity);
            cached.blit_mobile(&img, (x, y), light, opacity, &mut cache);
            assert_eq!(direct.pixels, cached.pixels);
        }
    }
}

#[test]
fn mobile_raster_reuses_only_exact_planes_and_blends_over_live_backgrounds() {
    let mut img = Image::new(9, 4, [112, 29, 221, 255].repeat(36)).with_normals(vec![104; 36]);
    for (i, pixel) in as_pixels_mut(&mut img.pixels).iter_mut().enumerate() {
        match i % 6 {
            0 => pixel[3] = 0,
            2 => *pixel = [0, 0, 0, 128],
            3 => pixel[3] = 87,
            _ => {}
        }
    }
    img.model_bottom = Some(3);
    let mut raster = MobileRaster::default();
    let mut light = crate::lighting::BodyLight::from([3157, 4789, 4096]);
    for step in 0..5 {
        match step {
            1 => img.pixels[4] ^= 123,
            2 => img.material[1] = EMISSIVE,
            3 => light.designation = Some([110, 42, 0]),
            4 => light.modulate(194),
            _ => {}
        }
        let mut expected = Canvas {
            labels: Default::default(),
            w: 10,
            h: 5,
            pixels: [14, 180, 255, 130].repeat(50),
        };
        let mut actual = expected.clone();
        assert!(!raster.try_blit(&mut actual, &img, (0, 0), light));
        for (x, y) in [(0, 0), (-3, -1), (5, 2), (1, 1)] {
            expected.blit_gain(&img, x, y, light);
            assert!(raster.try_blit(&mut actual, &img, (x, y), light));
            assert_eq!(expected.pixels, actual.pixels);
        }
    }
}

#[test]
fn mobile_raster_declines_oversized_or_incomplete_material_planes() {
    let mut c = Canvas::new();
    let mut raster = MobileRaster::default();
    let light = crate::lighting::BodyLight::from([4096; 3]);
    let large = Image::new(129, 64, vec![]).with_normals(vec![1; 129 * 64]);
    assert!(!raster.try_blit(&mut c, &large, (0, 0), light));
    assert!(!raster.try_blit(&mut c, &large, (0, 0), light));
    let mut partial = Image::new(8, 8, vec![]).with_normals(vec![1; 64]);
    partial.material.pop();
    assert!(!raster.try_blit(&mut c, &partial, (0, 0), light));
    assert!(!raster.try_blit(&mut c, &partial, (0, 0), light));
}

#[test]
fn indexed_opaque_rows_resample_light_after_clipping_and_palette_changes() {
    let mut rgba = vec![];
    for v in 0..=255u8 {
        rgba.extend([v, 255 - v, v.wrapping_mul(37), 255]);
    }
    let mut img = Image::new(256, 1, rgba);
    img.index_coverage();
    let mut c = Canvas::new();
    for left in [0, 1, 17, 215] {
        for gain in [[3101, 4070, 4697], [0, 65535, 2048], [4096; 3], [1719; 3]] {
            for bias in [0, 2048] {
                c.blit_modulated(&img, -(left as i32), 0, gain.into(), bias);
                for x in left..img.w {
                    let mut expected = [255; 4];
                    for channel in 0..3 {
                        let v = u32::from(img.pixels[4 * x + channel]);
                        expected[channel] = ((v * gain[channel] + bias) / 4096).min(255) as u8;
                    }
                    assert_eq!(px(&c, x - left, 0), expected);
                }
            }
        }
    }
}

#[test]
fn cropped_map_rows_match_full_padding_for_clipping_lighting_and_fades() {
    let mut raw = Image::new(17, 9, vec![]);
    for y in 1..8 {
        for x in y..17 - y {
            let offset = (y * 17 + x) * 4;
            let a = match y {
                3 if x != 8 => 0,
                5 => 255,
                _ => [0, 255, 82, 255][(x + y) % 4],
            };
            raw.pixels[offset..offset + 4].copy_from_slice(&[93, 112, 67, a]);
        }
    }
    let mut cached = raw.clone();
    cached.index_coverage();
    assert_eq!(cached.covered_span(0, 0, 17), (0, 0));
    assert_eq!(cached.covered_span(3, 0, 17), (8, 9));
    for x in -17..22 {
        for y in [-7, -1, 0, 6, 10] {
            let render = |image: &Image| {
                let mut c = Canvas {
                    labels: Default::default(),
                    w: 22,
                    h: 11,
                    pixels: [45, 73, 151, 255].repeat(22 * 11),
                };
                c.blit(image, x, y);
                c.blit_gain(image, x - 1, y, [4000, 5070, 1040]);
                c.blit_gain(image, x + 1, y - 2, [5070, 4096, 1800]);
                c.blit_faded(image, x + 1, y + 1, [4096; 3], 127);
                c.pixels
            };
            assert_eq!(render(&cached), render(&raw), "clipped at {x},{y}");
        }
    }
}

#[test]
fn padded_sheets_skip_only_rows_outside_the_body_and_shadow() {
    let mut raw = Image::new(6, 26, vec![]);
    let mut cached = raw.clone();
    cached.index_coverage();
    assert_eq!(cached.empty_rows, (26, 0));

    for (x, y, pixel) in [
        (2, 8, [100, 200, 55, 255]),
        (3, 8, [199, 220, 75, 255]),
        (1, 13, [10, 20, 30, 1]),
        (4, 18, [0, 0, 0, SHADOW_A]),
    ] {
        let offset = 4 * (y * raw.w + x);
        raw.pixels[offset..offset + 4].copy_from_slice(&pixel);
    }
    raw.mark_emissive(8 * raw.w + 3);
    cached = raw.clone();
    cached.index_coverage();
    assert_eq!(cached.empty_rows, (8, 7));

    for hidden in [false, true] {
        if hidden {
            // Foreground scenery masks a body pixel after cache insertion.
            let alpha = 4 * (8 * raw.w + 2) + 3;
            raw.pixels[alpha] = 0;
            cached.pixels[alpha] = 0;
        }
        for y in -26..16 {
            let draw = |image: &Image| {
                let mut canvas = Canvas {
                    labels: Default::default(),
                    w: 7,
                    h: 16,
                    pixels: [51, 82, 117, 220].repeat(7 * 16),
                };
                canvas.blit_gain(image, -1, y, [4112, 3500, 8120]);
                canvas.blit_faded(image, 3, y + 2, [4096; 3], 91);
                canvas.pixels
            };
            assert_eq!(draw(&cached), draw(&raw), "origin {y}, hidden {hidden}");
        }
    }

    cached.pixels.fill(0);
    cached.pixels[3] = 1;
    cached.index_coverage();
    assert_eq!(cached.empty_rows, (0, 25));
}

#[test]
fn indexed_transparency_preserves_empty_rows_single_pixels_and_clipped_edges() {
    let mut image = Image::new(7, 4, vec![]);
    for (i, alpha) in [(7, 255), (10, 128), (13, 1), (19, 255), (21, 33), (26, 128)] {
        image.pixels[i * 4..i * 4 + 4].copy_from_slice(&[160, 100, 77, alpha]);
    }
    let mut indexed = image.clone();
    indexed.index_coverage();
    assert_eq!(&*indexed.coverage, &[(0, 0), (0, 7), (5, 6), (0, 6)]);
    for x in [-5, -1, 0, 1277] {
        for y in [-2, 0, 958] {
            let mut a = Canvas::new();
            let mut b = Canvas::new();
            a.blit_gain(&image, x, y, [3700, 4100, 2000]);
            b.blit_gain(&indexed, x, y, [3700, 4100, 2000]);
            assert!(a.pixels == b.pixels);
        }
    }
}

#[test]
fn new_canvas_is_fixed_size() {
    let c = Canvas::new();
    assert_eq!(c.w, 1280);
    assert_eq!(c.h, 960);
    assert_eq!(c.pixels.len(), 1280 * 960 * 4);
}

#[test]
fn clear_fills_every_pixel() {
    let mut c = Canvas::new();
    c.clear([1, 2, 3, 255]);
    assert_eq!(px(&c, 0, 0), [1, 2, 3, 255]);
    assert_eq!(px(&c, 1279, 959), [1, 2, 3, 255]);
    assert_eq!(px(&c, 640, 480), [1, 2, 3, 255]);
}

#[test]
fn rect_clips_all_four_edges() {
    let mut c = Canvas::new();
    c.clear([0, 0, 0, 255]);
    c.rect(-4, -3, 10, 8, [9, 8, 7, 255]);
    assert_eq!(px(&c, 0, 0), [9, 8, 7, 255]);
    assert_eq!(px(&c, 5, 4), [9, 8, 7, 255]);
    assert_eq!(px(&c, 6, 0), [0, 0, 0, 255]);
    assert_eq!(px(&c, 0, 5), [0, 0, 0, 255]);

    c.rect(1275, 955, 20, 20, [4, 5, 6, 255]);
    assert_eq!(px(&c, 1279, 959), [4, 5, 6, 255]);
    assert_eq!(px(&c, 1274, 959), [0, 0, 0, 255]);
}

#[test]
fn glow_scales_the_canvas_and_clips_at_its_edges() {
    let mut c = Canvas::new();
    c.clear([40, 100, 200, 255]);
    let mask = Image::new(
        3,
        1,
        vec![255, 255, 255, 0, 255, 255, 255, 51, 255, 255, 255, 255],
    );
    c.blit_glow(&mask, 4, 0);
    assert_eq!(px(&c, 4, 0), [40, 100, 200, 255]);
    assert_eq!(px(&c, 5, 0), [48, 120, 240, 255]);
    assert_eq!(px(&c, 6, 0), [80, 200, 255, 255]);
    c.blit_glow(&mask, -2, 1);
    assert_eq!(
        (px(&c, 0, 1), px(&c, 1, 1)),
        ([80, 200, 255, 255], [40, 100, 200, 255])
    );
    c.blit_glow(&mask, 1278, 959);
    assert_eq!(px(&c, 1279, 959), [48, 120, 240, 255]);
    c.blit_glow(&mask, 1280, 0);
}

#[test]
fn outline_is_hollow_one_pixel() {
    let mut c = Canvas::new();
    c.clear([0, 0, 0, 0]);
    c.outline(10, 10, 5, 4, [255, 0, 0, 255]);
    assert_eq!(px(&c, 10, 10), [255, 0, 0, 255]);
    assert_eq!(px(&c, 14, 13), [255, 0, 0, 255]);
    assert_eq!(px(&c, 11, 11), [0, 0, 0, 0]);
    assert_eq!(px(&c, 12, 12), [0, 0, 0, 0]);
}

#[test]
fn blit_skips_transparent_and_fast_copies_opaque_rows() {
    let mut c = Canvas::new();
    c.clear([7, 7, 7, 255]);

    let mut pixels = Vec::new();
    // row 0: fully opaque red
    for _ in 0..3 {
        pixels.extend_from_slice(&[255, 0, 0, 255]);
    }
    // row 1: mixed — transparent center
    pixels.extend_from_slice(&[0, 255, 0, 255]);
    pixels.extend_from_slice(&[0, 0, 0, 0]);
    pixels.extend_from_slice(&[0, 0, 255, 255]);

    let img = Image::new(3, 2, pixels);
    c.blit(&img, 2, 2);
    assert_eq!(px(&c, 2, 2), [255, 0, 0, 255]);
    assert_eq!(px(&c, 4, 2), [255, 0, 0, 255]);
    assert_eq!(px(&c, 2, 3), [0, 255, 0, 255]);
    assert_eq!(px(&c, 3, 3), [7, 7, 7, 255]);
    assert_eq!(px(&c, 4, 3), [0, 0, 255, 255]);
}

#[test]
fn mirage_opacity_preserves_body_lighting_and_cached_pixels() {
    let mut c = Canvas::new();
    for img in [
        Image::new(1, 1, vec![200, 40, 80, 255]),
        Image::new(1, 1, vec![200, 40, 80, 255]).with_normals(vec![0]),
    ] {
        c.clear([0, 0, 0, 255]);
        c.blit_faded(&img, 0, 0, [2048, 4096, 4096], 128);
        assert_eq!(px(&c, 0, 0), [50, 20, 40, 255]);
        assert_eq!(img.pixels, [200, 40, 80, 255]);
    }
}

#[test]
fn blit_flash_lights_body_skips_shadow_and_restores_via_zero() {
    let mut c = Canvas::new();
    c.clear([10, 10, 10, 255]);
    // 2×2: opaque body, transparent, semi body, ground shadow.
    let img = Image::new(
        2,
        2,
        vec![
            100, 50, 0, 255, // body
            0, 0, 0, 0, // transparent
            80, 40, 20, 128, // semi
            0, 0, 0, SHADOW_A, // shadow
        ],
    );
    c.blit_flash(&img, 1, 1, 128);
    // 100 + 100*128/256 = 150
    assert_eq!(px(&c, 1, 1), [150, 75, 0, 255]);
    assert_eq!(px(&c, 2, 1), [10, 10, 10, 255], "transparent keeps dst");
    // lit semi then blend-over opaque dst
    let lit_r = lighten_channel(80, 128);
    let lit_g = lighten_channel(40, 128);
    let lit_b = lighten_channel(20, 128);
    let mut expect = [10, 10, 10, 255];
    blend_over(&mut expect, &[lit_r, lit_g, lit_b, 128]);
    assert_eq!(px(&c, 1, 2), expect);
    // Shadow unchanged RGB/A path (blended as original black).
    let mut shadow_dst = [10, 10, 10, 255];
    blend_over(&mut shadow_dst, &[0, 0, 0, SHADOW_A]);
    assert_eq!(px(&c, 2, 2), shadow_dst);

    // flash_q8=0 restores ordinary blit colors (no lighten).
    let mut plain = Canvas::new();
    plain.clear([10, 10, 10, 255]);
    plain.blit(&img, 1, 1);
    let mut zero = Canvas::new();
    zero.clear([10, 10, 10, 255]);
    zero.blit_flash(&img, 1, 1, 0);
    assert_eq!(zero.pixels, plain.pixels);
}

#[test]
fn blit_flash_clips_edges_like_blit() {
    let mut c = Canvas::new();
    c.clear([0, 0, 0, 255]);
    let img = Image::new(4, 4, [40, 40, 40, 255].repeat(16));
    c.blit_flash(&img, -2, -1, 128);
    // 40 + 40*128/256 = 60
    assert_eq!(px(&c, 0, 0), [60, 60, 60, 255]);
    assert_eq!(px(&c, 1, 2), [60, 60, 60, 255]);
    assert_eq!(px(&c, 2, 0), [0, 0, 0, 255]);
}

#[test]
fn blit_clips_when_partially_offscreen() {
    let mut c = Canvas::new();
    c.clear([0, 0, 0, 255]);
    let img = Image::new(4, 4, [11, 22, 33, 255].repeat(16));
    c.blit(&img, -2, -1);
    assert_eq!(px(&c, 0, 0), [11, 22, 33, 255]);
    assert_eq!(px(&c, 1, 2), [11, 22, 33, 255]);
    assert_eq!(px(&c, 2, 0), [0, 0, 0, 255]);
}

#[test]
fn rect_blends_semitransparent_over_opaque_destination() {
    let mut c = Canvas::new();
    c.clear([100, 50, 0, 255]);
    c.rect(3, 4, 2, 1, [0, 0, 200, 128]);
    // opaque-dst path: (s*sa + d*inv) / 255, alpha stays 255
    assert_eq!(px(&c, 3, 4), [49, 24, 100, 255]);
    assert_eq!(px(&c, 4, 4), [49, 24, 100, 255]);
    assert_eq!(px(&c, 5, 4), [100, 50, 0, 255]);
    assert_eq!(px(&c, 3, 5), [100, 50, 0, 255]);
}

#[test]
fn transparent_source_keeps_destination_color_and_alpha() {
    let mut c = Canvas::new();
    c.clear([9, 8, 7, 200]);
    c.rect(1, 1, 3, 2, [255, 0, 0, 0]);
    assert_eq!(px(&c, 1, 1), [9, 8, 7, 200]);

    let img = Image::new(1, 1, vec![1, 2, 3, 0]);
    c.blit(&img, 10, 10);
    assert_eq!(px(&c, 10, 10), [9, 8, 7, 200]);

    c.outline(20, 20, 1, 1, [4, 5, 6, 0]);
    assert_eq!(px(&c, 20, 20), [9, 8, 7, 200]);
}

#[test]
fn transparent_destination_keeps_source_alpha() {
    // Menus clear to transparent; first draw must retain source α.
    let mut c = Canvas::new();
    c.clear([0, 0, 0, 0]);
    c.rect(0, 0, 1, 1, [40, 50, 60, 128]);
    assert_eq!(px(&c, 0, 0), [40, 50, 60, 128]);

    let img = Image::new(1, 1, vec![10, 20, 30, 64]);
    c.blit(&img, 2, 2);
    assert_eq!(px(&c, 2, 2), [10, 20, 30, 64]);
}

#[test]
fn blend_over_two_semitransparent_pixels() {
    let mut c = Canvas::new();
    c.clear([0, 0, 0, 0]);
    c.rect(0, 0, 1, 1, [255, 0, 0, 128]);
    c.rect(0, 0, 1, 1, [0, 0, 255, 128]);
    // denom = 128*255 + 128*127 = 48896
    // a = round(48896/255) = 192
    // r = round((255*128*127)/48896) = 85
    // b = round((255*128*255)/48896) = 170
    assert_eq!(px(&c, 0, 0), [85, 0, 170, 192]);
}

#[test]
fn clear_still_assigns_without_blending() {
    let mut c = Canvas::new();
    c.rect(0, 0, 2, 2, [255, 0, 0, 128]);
    c.clear([0, 0, 0, 0]);
    assert_eq!(px(&c, 0, 0), [0, 0, 0, 0]);
    assert_eq!(px(&c, 1, 1), [0, 0, 0, 0]);
}

#[test]
fn rect_clip_still_applies_with_blended_fill() {
    let mut c = Canvas::new();
    c.clear([1, 1, 1, 255]);
    c.rect(-2, -2, 4, 4, [0, 0, 255, 128]);
    assert_eq!(px(&c, 0, 0), [0, 0, 128, 255]);
    assert_eq!(px(&c, 1, 1), [0, 0, 128, 255]);
    assert_eq!(px(&c, 2, 0), [1, 1, 1, 255]);
    assert_eq!(px(&c, 0, 2), [1, 1, 1, 255]);
}

#[test]
fn text_maps_lowercase_and_respects_size_height() {
    let mut c = Canvas::new();
    c.clear([0, 0, 0, 0]);
    c.text("a", 0, 0, 7, [255, 255, 255, 255]);

    let mut upper = Canvas::new();
    upper.clear([0, 0, 0, 0]);
    upper.text("A", 0, 0, 7, [255, 255, 255, 255]);
    assert_eq!(c.pixels, upper.pixels);

    let mut tall = Canvas::new();
    tall.clear([0, 0, 0, 0]);
    tall.text("A", 0, 0, 14, [255, 255, 255, 255]);
    let mut any = false;
    for y in 0..14 {
        for x in 0..10 {
            if px(&tall, x, y)[3] != 0 {
                any = true;
            }
        }
    }
    assert!(any);
    // Glyph target height is `size`; row 14 must stay empty at origin.
    for x in 0..10 {
        assert_eq!(px(&tall, x, 14)[3], 0);
    }
}

#[test]
fn text_digits_and_punctuation_draw() {
    let mut c = Canvas::new();
    c.clear([0, 0, 0, 0]);
    c.text("9:!", 1, 1, 7, [1, 2, 3, 255]);
    let mut lit = 0usize;
    for y in 1..8 {
        for x in 1..20 {
            if px(&c, x, y) == [1, 2, 3, 255] {
                lit += 1;
            }
        }
    }
    assert!(lit > 10);
}

#[test]
fn image_new_resizes_pixel_buffer() {
    let img = Image::new(2, 2, vec![1, 2, 3, 4]);
    assert_eq!(img.pixels.len(), 16);
    assert_eq!(&img.pixels[..4], &[1, 2, 3, 4]);
}

#[test]
fn non_positive_rect_is_noop() {
    let mut c = Canvas::new();
    c.clear([5, 5, 5, 255]);
    c.rect(10, 10, 0, 4, [9, 9, 9, 255]);
    c.rect(10, 10, 4, -1, [9, 9, 9, 255]);
    c.outline(10, 10, 0, 4, [9, 9, 9, 255]);
    assert_eq!(px(&c, 10, 10), [5, 5, 5, 255]);
}
