use super::*;
use crate::canvas::as_pixels_mut;

fn pixel(c: &Canvas, x: usize, y: usize) -> [u8; 4] {
    let i = 4 * (y * c.w + x);
    c.pixels[i..i + 4].try_into().unwrap()
}

const WALL: [u8; 4] = [60, 100, 30, 255];
const BODY: [u8; 4] = [180, 10, 200, 255];

#[test]
fn relief_clips_behind_the_pillar_but_not_in_front_or_through_a_hole() {
    let mut c = Canvas::new();
    let mut scenery = Image::new(5, 1, WALL.repeat(5));
    scenery.pixels[11] = 0;
    scenery.cache_relief(0, None, |_, _| -10);
    let mut building = Image::new(5, 1, BODY.repeat(5));
    building.pixels[16..20].copy_from_slice(&[0, 0, 0, SHADOW_A]);
    building.mark_emissive(3);
    building.cache_relief(0, None, |x, _| [-8, -10, -8, -12, 0][x as usize]);
    let cached = building.clone();
    let mut walls = Walls::default();
    walls.register_scenery(&scenery, (126, 10), 0);
    c.blit(&scenery, 126, 10);
    walls.blit_structure(&mut c, &building, (126, 10), 0, [4096; 3], 255);
    // Front, tie, transparent gap, protruding roof and cast shadow.
    assert_eq!(
        (126..131).map(|x| pixel(&c, x, 10)).collect::<Vec<_>>(),
        [WALL, WALL, BODY, BODY, WALL]
    );
    walls.blit_structure(&mut c, &building, (126, 10), 15, [4096; 3], 255);
    assert_eq!(pixel(&c, 126, 10), BODY);
    assert_eq!(pixel(&c, 130, 10), WALL);
    assert_eq!(building, cached);
}

#[test]
fn a_structure_shadow_darkens_the_ground_but_no_earlier_structure() {
    const GROUND: [u8; 4] = [200, 100, 50, 255];
    let shaded = |c: &Canvas, x| pixel(c, x, 10);
    let half = [99, 49, 24, 255];
    let mut hangar = Image::new(3, 1, WALL.repeat(3));
    hangar.pixels[7] = 0;
    hangar.cache_relief(0, None, |_, _| -10);
    // One body pixel casts a shadow over four columns.
    let mut pole = Image::new(5, 1, BODY.to_vec());
    for pixel in as_pixels_mut(&mut pole.pixels).iter_mut().skip(1) {
        pixel.copy_from_slice(&[0, 0, 0, SHADOW_A]);
    }
    pole.cache_relief(0, None, |_, _| -20);
    let draw = |own_layer: bool| {
        let mut c = Canvas::new();
        c.clear(GROUND);
        let mut walls = Walls::default();
        walls.begin_structure();
        walls.blit_structure(&mut c, &hangar, (127, 10), 0, [4096; 3], 255);
        walls.register(&hangar, (127, 10), 0);
        if !own_layer {
            walls.begin_structure();
        }
        walls.blit_structure(&mut c, &pole, (126, 10), 0, [4096; 3], 255);
        c
    };
    let c = draw(false);
    assert_eq!(
        [126, 127, 128, 129, 130].map(|x| shaded(&c, x)),
        [BODY, WALL, half, WALL, half]
    );
    // Layers of one structure are composed without this test.
    let c = draw(true);
    assert_ne!(shaded(&c, 127), WALL);
    assert_eq!(shaded(&c, 130), half);
}

#[test]
fn an_attachment_shows_only_in_front_of_its_own_body() {
    // The third column of the body is a hole.
    let mut body = Image::new(4, 1, BODY.repeat(4));
    body.pixels[11] = 0;
    body.cache_relief(0, None, |x, _| [-4, -9, 0, -20][x as usize]);
    let visible = |adjust| {
        let mut glow = Image::new(5, 1, WALL.repeat(5));
        glow.pixels[4..8].copy_from_slice(&[0, 0, 0, SHADOW_A]);
        glow.shp_bottom = Some(1);
        glow.hide_behind(&body, (0, 0), adjust);
        [0, 1, 2, 3, 4].map(|x| glow.pixels[4 * x + 3])
    };
    // Its shadow stays, and nothing hides it over the hole or beside the body.
    assert_eq!(visible(0), [255, SHADOW_A, 255, 0, 255]);
    assert_eq!(visible(3), [0, SHADOW_A, 255, 0, 255]);
    assert_eq!(visible(-24), [255, SHADOW_A, 255, 255, 255]);

    // A taller sheet reaches above the body by its first row.
    let mut tall = Image::new(1, 2, WALL.repeat(2));
    tall.shp_bottom = Some(2);
    tall.hide_behind(&body, (3, -1), 0);
    assert_eq!([tall.pixels[3], tall.pixels[7]], [255, 0]);
}

#[test]
fn animated_layers_test_their_own_depth_but_only_the_body_blocks_units() {
    let mut obstacle = Image::new(5, 1, WALL.repeat(5));
    obstacle.cache_relief(0, None, |_, _| -15);
    let mut composite = Image::new(5, 1, BODY.repeat(5));
    composite.cache_relief(0, None, |_, _| -8);

    let mut near = Image::new(4, 1, BODY.repeat(4));
    near.shp_bottom = Some(1);
    near.pixels[7] = 0;
    composite.cache_layer_depth(&near, (1, 0), Some(-24), true);
    let mut far = Image::new(1, 1, BODY.to_vec());
    far.shp_bottom = Some(1);
    composite.cache_layer_depth(&far, (3, 0), Some(6), true);
    let body = Image::new(4, 1, BODY.repeat(4));
    composite.restrict_wall(&body, (0, 0));

    for scroll in [0, 1, 19] {
        let mut c = Canvas::new();
        let mut walls = Walls::default();
        walls.begin_scene(scroll);
        let at = (126, 30 - scroll);
        c.blit(&obstacle, at.0, at.1);
        walls.register_scenery(&obstacle, at, 0);
        walls.blit_structure(&mut c, &composite, at, 0, [4096; 3], 255);
        assert_eq!(
            [126, 127, 128, 129, 130].map(|x| pixel(&c, x, at.1 as usize)),
            [WALL, BODY, WALL, WALL, BODY]
        );

        let mut walls = Walls::default();
        walls.begin_scene(scroll);
        walls.register(&composite, at, 0);
        let mut moving = Image::new(5, 1, BODY.repeat(5));
        moving.shp_bottom = Some(1);
        let mut visible = Cow::Borrowed(&moving);
        walls.clip(&mut visible, at, at.1, || 0);
        assert_eq!(
            [0, 1, 2, 3, 4].map(|i| visible.pixels[i * 4 + 3]),
            [0, 0, 0, 0, 255]
        );
    }
}

#[test]
fn apron_and_factory_layers_keep_the_same_upright_occluder_while_scrolling() {
    let mut c = Canvas::new();
    let mut post = Image::new(1, 2, WALL.repeat(2));
    post.shp_bottom = Some(26);
    post.cache_upright();
    let apron = Image::new(4, 2, BODY.repeat(8));
    let mut under = apron.clone();
    under.cache_relief(0, None, |_, _| -10);
    let mut front = Image::new(4, 2, [230, 30, 70, 255].repeat(8));
    front.cache_relief(0, None, |_, _| -10);
    for (x, y, scroll) in [(-1, -1, 11), (126, 10, 0), (127, 11, -1)] {
        let mut walls = Walls::default();
        walls.begin_scene(scroll);
        // Register right to left. One row spans a band boundary.
        for wx in [x + 3, x + 1] {
            c.blit(&post, wx, y);
            walls.register_scenery(&post, (wx, y), 0);
        }
        let at = (x, y);
        let read = |c: &Canvas, dx: i32| pixel(c, (x + dx) as usize, (y + 1) as usize);
        walls.blit_structure(&mut c, &apron, at, 0, [4096; 3], 255);
        assert_eq!([read(&c, 1), read(&c, 2), read(&c, 3)], [WALL, BODY, WALL]);
        walls.blit_structure(&mut c, &under, at, 0, [4096; 3], 255);
        walls.register(&under, at, 0);
        walls.blit_structure(&mut c, &front, at, 0, [4096; 3], 255);
        assert_eq!(
            [read(&c, 1), read(&c, 2), read(&c, 3)],
            [WALL, [230, 30, 70, 255], WALL]
        );
    }
}

#[test]
fn overlapping_shadows_of_two_structures_darken_the_ground_once() {
    // A body pixel, two shadow pixels of the body and one of an attachment.
    let mut body = Image::new(4, 1, BODY.to_vec());
    body.pixels.resize(16, 0);
    let mut house = body.clone();
    for (col, own) in [(1, true), (2, true), (3, false)] {
        house.pixels[4 * col + 3] = SHADOW_A;
        body.pixels[4 * col + 3] = if own { SHADOW_A } else { 0 };
    }
    house.cache_relief(0, None, |_, _| -10);
    house.cache_casts(Some((&body, (0, 0))));
    let mut c = Canvas::new();
    for _ in 0..2 {
        c.clear([200, 200, 200, 255]);
        let mut walls = Walls::default();
        walls.shade.begin(c.w * c.h);
        for x in [20, 19, 21] {
            walls.begin_structure();
            walls.blit_structure(&mut c, &house, (x, 5), 0, [4096; 3], 255);
            walls.register(&house, (x, 5), 0);
        }
        let row = [19, 20, 21, 22, 23, 24].map(|x| pixel(&c, x, 5)[0]);
        // Bodies and attachments share these columns in different orders.
        assert_eq!(row, [BODY[0], BODY[0], BODY[0], 99, 99, 99]);
    }
}

#[test]
fn canopy_cuts_the_rear_sprite_across_bands_but_preserves_front_and_holes() {
    let mut tree = Image::new(5, 1, vec![255; 20]);
    tree.shp_bottom = Some(36);
    tree.pixels[7] = 0;
    tree.pixels[15] = SHADOW_A;
    tree.cache_upright();
    let mut unit = Image::new(5, 1, vec![255; 20]);
    unit.shp_bottom = Some(1);
    for x in [-2, 126, 1023, 1300] {
        let mut walls = Walls::default();
        walls.register(&tree, (x, 40), 0);
        let mut rear = Cow::Borrowed(&unit);
        walls.clip(&mut rear, (x, 40), 40, || 0);
        assert_eq!(
            as_pixels(&rear.pixels)
                .iter()
                .map(|p| p[3])
                .collect::<Vec<_>>(),
            [0, 255, 0, 255, 0]
        );
        let mut front = Cow::Borrowed(&unit);
        walls.clip(&mut front, (x, 40), 40, || 60);
        assert!(matches!(front, Cow::Borrowed(_)));
    }
}

#[test]
fn roof_covers_only_the_overlapping_body_and_cast_shadow_hides_nothing() {
    let mut house = Image::new(4, 1, vec![255; 16]);
    house.pixels[7] = SHADOW_A;
    house.pixels[11] = 0;
    house.cache_relief(0, None, |col, _| if col == 0 { -12 } else { 6 });
    let mut walls = Walls::default();
    walls.register(&house, (50, 40), 0);
    let mut body = Image::new(6, 1, vec![255; 24]);
    body.model_bottom = Some(4);
    let mut visible = Cow::Borrowed(&body);
    walls.clip(&mut visible, (49, 40), 40, || 0);
    assert_eq!(
        as_pixels(&visible.pixels)
            .iter()
            .map(|c| c[3])
            .collect::<Vec<_>>(),
        [255, 0, 255, 255, 255, 255]
    );
    assert_eq!(body.pixels[7], 255);
    let mut front = Cow::Borrowed(&body);
    walls.clip(&mut front, (49, 40), 56, || 0);
    assert!(matches!(front, Cow::Borrowed(_)));
}

#[test]
fn cropped_wall_rows_preserve_padding_holes_and_prior_deck_clipping() {
    let mut wall = Image::new(128, 8, vec![]);
    for col in [58, 59, 61] {
        wall.pixels[(4 * 128 + col) * 4 + 3] = 255;
    }
    wall.cache_relief(0, Some(8), |_, y| (y - 8).div_euclid(3));
    assert_eq!(wall.relief.as_ref().unwrap().samples.len(), 4);
    let mut walls = Walls::default();
    walls.register(&wall, (0, 20), 0);
    let mut sprite = Image::new(6, 1, vec![255; 24]);
    sprite.pixels[3] = 0;
    sprite.shp_bottom = Some(1);
    let mut shown = Cow::Borrowed(&sprite);
    walls.clip(&mut shown, (57, 24), 24, || 0);
    assert_eq!(
        as_pixels(&shown.pixels)
            .iter()
            .map(|c| c[3])
            .collect::<Vec<_>>(),
        [0, 0, 0, 255, 0, 255]
    );
    walls.clip(&mut shown, (70, 24), 24, || panic!("empty margin"));
}

#[test]
fn body_in_the_air_is_hidden_by_its_place_on_the_ground() {
    let mut wall = Image::new(1, 1, vec![255; 4]);
    wall.cache_relief(0, None, |_, _| 0);
    let mut walls = Walls::default();
    walls.register(&wall, (10, 60), 0);
    let body = Image::new(1, 1, vec![200; 4]);
    // The same screen pixel shows a body behind the wall, or one that
    // stands in front of it and is higher up.
    for (lift, visible) in [(0, false), (30, true), (150, true)] {
        let mut shown = Cow::Borrowed(&body);
        walls.clip_from(&mut shown, (10, 60), 50, || lift);
        assert_eq!(shown.pixels[3] != 0, visible, "lift {lift}");
    }
}

#[test]
fn a_cast_shadow_reaches_a_structure_only_from_a_body_high_enough() {
    // The front of the structure is 30 rows nearer than the shaded spot.
    let mut deck = Image::new(1, 1, vec![255; 4]);
    deck.cache_relief(0, None, |_, _| -30);
    let mut shadow = Image::new(1, 1, vec![0, 0, 0, SHADOW_A]);
    shadow.model_bottom = Some(0);
    for scroll in [0, 17] {
        let row = 60 - scroll;
        let mut walls = Walls::default();
        walls.begin_scene(scroll);
        walls.register(&deck, (10, row), 0);
        for (lift, visible) in [(13, false), (27, false), (36, true), (150, true)] {
            let mut shown = Cow::Borrowed(&shadow);
            walls.clip_cast(&mut shown, (10, row), row, lift);
            assert_eq!(shown.pixels[3] != 0, visible, "lift {lift}");
        }
        // The shadow a body carries itself never climbs a structure.
        let mut shown = Cow::Borrowed(&shadow);
        walls.clip(&mut shown, (10, row), row, || 150);
        assert_eq!(shown.pixels[3], 0);
    }
}

#[test]
fn a_wake_passes_behind_the_structure_and_in_front_of_its_far_side() {
    let mut bridge = Image::new(2, 1, vec![255; 8]);
    bridge.cache_relief(0, None, |x, _| if x == 0 { -20 } else { 20 });
    let mut walls = Walls::default();
    walls.register(&bridge, (10, 80), 0);
    let wake = Image::new(3, 1, vec![160; 12]);
    let mut shown = Cow::Borrowed(&wake);
    walls.clip_flat(&mut shown, (10, 80), 0);
    assert_eq!([3, 7, 11].map(|i| shown.pixels[i]), [0, 160, 160]);
}

#[test]
fn infantry_occlusion_is_stable_across_elevation_and_camera_offsets() {
    let mut wall = Image::new(2, 1, vec![255; 8]);
    wall.cache_relief(0, None, |x, _| if x == 0 { -9 } else { 6 });
    let mut person = Image::new(2, 1, vec![255; 8]);
    person.shp_bottom = Some(4);
    for (lift, scroll) in [(0, 0), (15, 7), (45, -13)] {
        let top = 90 - lift - scroll;
        let mut walls = Walls::default();
        walls.begin_scene(scroll);
        walls.register(&wall, (-1, top), lift);
        let mut shown = Cow::Borrowed(&person);
        walls.clip(&mut shown, (-1, top), top, || lift);
        assert_eq!((shown.pixels[3], shown.pixels[7]), (0, 255));
        walls.clip(&mut shown, (1, top), top, || panic!("disjoint"));
    }
}

#[test]
fn adjacent_buildings_compare_relief_per_pixel_in_both_paint_orders() {
    let mut wide = Image::new(4, 1, WALL.repeat(4));
    wide.pixels[11] = 0;
    wide.cache_relief(0, None, |x, _| [-15, -5, -15, -15][x as usize]);
    let mut small = Image::new(4, 1, BODY.repeat(4));
    small.cache_relief(0, None, |_, _| -10);
    for pair in [[&wide, &small], [&small, &wide]] {
        let mut c = Canvas::new();
        let mut walls = Walls::default();
        for img in pair {
            walls.begin_structure();
            walls.blit_structure(&mut c, img, (126, 10), 0, [4096; 3], 255);
            walls.register(img, (126, 10), 0);
        }
        assert_eq!(
            [126, 127, 128, 129].map(|x| pixel(&c, x, 10)),
            [WALL, BODY, BODY, WALL]
        );
    }
}
