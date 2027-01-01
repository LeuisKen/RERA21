use super::super::cameo::clamp_cameo_page_offset;
use super::super::{CAMEO_COLUMNS, CAMEO_FALLBACK_H, CANVAS_H};
use super::{Geometry, Panel, Rect, double, expand_card};
use crate::canvas::{Canvas, as_pixels, as_pixels_mut};
use crate::terrain::radar::WINDOW;

const WIDTH: i32 = 1280;

/// Landscape insets: larger left/right, modest top/bottom.
const SAFE: [i32; 4] = [44, 20, 44, 30];

fn panel(folded: bool, safe: [i32; 4]) -> Panel {
    let mut p = Panel::new(WIDTH, false, folded);
    p.safe = safe;
    p
}

fn geom(folded: bool, safe: [i32; 4]) -> Geometry {
    Geometry::new(panel(folded, safe))
}

fn rows(slots: usize) -> usize {
    slots / CAMEO_COLUMNS
}

fn overlaps(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

#[test]
fn map_fold_adds_rows_and_keeps_paging_position() {
    for safe in [[0; 4], SAFE] {
        let open = geom(false, safe);
        let folded = geom(true, safe);
        assert!(open.radar.is_some());
        assert!(folded.radar.is_none());
        assert_eq!(folded.pages, open.pages);
        assert_eq!(folded.pages[0].y, CANVAS_H - 64);
        assert!(folded.grid.y < open.grid.y);
        assert!(folded.grid.h > open.grid.h);
        let (open_slots, _) = open.cards(open.power(8));
        let (folded_slots, _) = folded.cards(folded.power(8));
        assert!(rows(folded_slots) > rows(open_slots));

        // Fold only grows the window; a still-reachable column offset stays put.
        let total = open_slots + folded_slots + CAMEO_COLUMNS;
        let page = CAMEO_COLUMNS;
        assert_eq!(
            clamp_cameo_page_offset(page, total, open_slots, CAMEO_COLUMNS),
            page
        );
        assert_eq!(
            clamp_cameo_page_offset(page, total, folded_slots, CAMEO_COLUMNS),
            page
        );
    }
}

#[test]
fn radar_fold_handle_and_card_grid_respect_landscape_safe_areas() {
    let open = geom(false, SAFE);
    let folded = geom(true, SAFE);
    let right = WIDTH - SAFE[2];
    let top = SAFE[1];
    let bottom = CANVAS_H;

    for g in [open, folded] {
        assert_eq!(g.body.x + g.body.w, WIDTH);
        assert_eq!(g.header.y, top);
        assert_eq!(g.header.x + g.header.w, right);
        assert!(g.fold.x >= g.body.x);
        assert!(g.fold.y >= top);
        assert!(g.fold.x + g.fold.w <= right);
        assert_eq!(g.pages[0].y + g.pages[0].h, bottom);
        assert!(g.grid.x >= g.body.x);
        assert!(g.grid.x + g.grid.w <= right);
        assert!(g.grid.y >= top);
        assert!(g.grid.y + g.grid.h <= g.pages[0].y);
        assert!(g.pages.iter().all(|p| !overlaps(g.fold, *p)));
        assert!(!overlaps(g.fold, g.grid));

        // Fold handle hit: interior yes, just outside no.
        assert!(g.fold.contains((g.fold.x + 1, g.fold.y + 8)));
        assert!(!g.fold.contains((g.fold.x - 1, g.fold.y + 8)));
        assert!(!g.fold.contains((g.fold.x + g.fold.w, g.fold.y + 8)));

        // Card grid origin used by the catalog, plus a point past the grid.
        let (_, first) = g.cards(g.power(8));
        let card = (first.x, first.y);
        assert!(g.grid.contains(card));
        assert!(!g.fold.contains(card));
        assert!(!g.grid.contains((g.grid.x + 1, g.grid.y + g.grid.h)));
        assert!(g.pages.iter().all(|p| !p.contains(card)));
    }

    let radar = open.radar.expect("open map keeps radar");
    assert_eq!((radar.w, radar.h), (WINDOW.0 * 2, WINDOW.1 * 2));
    assert!(radar.contains((radar.x + 1, radar.y + 1)));
    assert!(radar.contains((radar.x + radar.w - 1, radar.y + radar.h - 1)));
    assert!(!radar.contains((radar.x - 1, radar.y)));
    assert!(!overlaps(open.fold, radar));
    assert!(folded.radar.is_none());

    // Collapsed reopen handle sits on the right safe edge with left slop.
    let mut hidden = Panel::new(WIDTH, true, false);
    hidden.safe = SAFE;
    let (hx, hy, hw, _) = hidden.handle();
    assert_eq!(hx + hw, right);
    assert_eq!(hy, SAFE[1] + 150);
    assert!(hidden.reopen((hx - 8, hy + 1)));
    assert!(hidden.reopen((hx + 1, hy + 1)));
    assert!(!hidden.reopen((hx - 17, hy + 1)));
    assert!(!panel(false, SAFE).reopen((hx + 1, hy + 1)));
}

#[test]
fn double_expands_dynamic_pixels_in_place() {
    let mut c = Canvas::new();
    c.resize(4, 4);
    let px = as_pixels_mut(&mut c.pixels);
    px[0] = [1, 0, 0, 255];
    px[1] = [2, 0, 0, 255];
    px[4] = [3, 0, 0, 255];
    px[5] = [4, 0, 0, 255];
    double(&mut c, 0, 0, 2, 2);
    let px = as_pixels(&c.pixels);
    assert_eq!(
        (0..4)
            .flat_map(|y| (0..4).map(move |x| px[y * 4 + x][0]))
            .collect::<Vec<_>>(),
        [1, 1, 2, 2, 1, 1, 2, 2, 3, 3, 4, 4, 3, 3, 4, 4]
    );

    // Out of bounds leaves the buffer alone.
    let before = c.pixels.clone();
    double(&mut c, 0, 0, 3, 3);
    double(&mut c, -1, 0, 1, 1);
    assert_eq!(c.pixels, before);
}

#[test]
fn navigation_always_leaves_room_for_pages_and_a_full_row() {
    for safe in [
        [149, 0, 149, 48],
        [60, 80, 60, 80],
        [100, 190, 100, 160],
        [0, 240, 0, 240],
    ] {
        for folded in [true, false] {
            for columns in 1..=3 {
                let g = Geometry::new(panel(folded, safe).with_columns(columns));
                let (slots, first) = g.cards(g.power(8));
                assert!(slots >= g.columns);
                assert!(first.h >= CAMEO_FALLBACK_H);
                assert!(first.y + first.h * (slots / g.columns) as i32 <= g.pages[0].y);
                for button in g.nav {
                    assert!(button.y >= g.grid.y && button.y + button.h <= g.pages[0].y);
                    assert!(!overlaps(button, g.pages[1]));
                }
            }
        }
    }
}

#[test]
fn production_zoom_scales_only_the_cards_and_fits_complete_rows() {
    for folded in [false, true] {
        let base = panel(folded, SAFE);
        let original = Geometry::new(base);
        assert_eq!(original, Geometry::new(base.with_columns(2)));
        for columns in 1..=3 {
            let g = Geometry::new(base.with_columns(columns));
            assert_eq!(g.columns, usize::from(columns));
            assert_eq!(g.body, original.body);
            assert_eq!(g.radar, original.radar);
            assert_eq!(g.grid, original.grid);
            assert_eq!(g.pages, original.pages);
            assert_eq!(g.nav, original.nav);
            for power_width in [6, 8, 12, 24] {
                let power = g.power(power_width);
                let (slots, first) = g.cards(power);
                let left = power.x + 2 * power.w;
                let count = i32::from(columns);
                assert!((left..left + count).contains(&first.x));
                assert_eq!(first.x + first.w * count, g.nav[0].x);
                assert_eq!(first.h, (first.w * 48 + 30) / 60);
                assert_eq!(slots, (g.grid.h / first.h) as usize * g.columns);
            }
        }
    }
}

#[test]
fn cards_span_the_meter_to_the_navigation_keys_with_no_gaps() {
    for safe in [[0; 4], SAFE, [0, 0, 152, 48]] {
        for folded in [false, true] {
            let g = geom(folded, safe);
            for power_width in [6, 8, 12, 24] {
                let power = g.power(power_width);
                let (n, first) = g.cards(power);
                assert_eq!(first.x, power.x + 2 * power.w);
                assert_eq!(first.x + first.w * CAMEO_COLUMNS as i32, g.nav[0].x);
                assert!(first.w > 120 && first.h > 96);
                assert_eq!(first.h, (first.w * 48 + 30) / 60);
                assert_eq!(rows(n) as i32, g.grid.h / first.h);
                assert!(first.y + first.h * rows(n) as i32 <= g.pages[0].y);
            }
        }
    }
}

#[test]
fn expanded_cards_cover_every_pixel_and_leave_adjacent_cells_intact() {
    let mut c = Canvas::new();
    let (w, h) = (147, 113);
    c.resize(w + 2, h + 2);
    let mut card = super::card_canvas();
    let px = as_pixels_mut(&mut card.pixels);
    for y in 0..48 {
        for x in 0..60 {
            px[y * card.w + x] = [x as u8, y as u8, 0, 255];
        }
    }
    for clip in [
        1..2,
        1..24,
        1..72,
        1..h + 1,
        h..h + 1,
        44..83,
        0..1,
        h + 1..h + 2,
    ] {
        c.clear([0; 4]);
        expand_card(
            &card,
            &mut c,
            Rect::new(1, 1, w as i32, h as i32),
            clip.start as i32..clip.end as i32,
        );
        let px = as_pixels(&c.pixels);
        for y in 0..h + 2 {
            for x in 0..w + 2 {
                let expected = if (1..=w).contains(&x) && (1..=h).contains(&y) && clip.contains(&y)
                {
                    [
                        (((2 * x - 1) * 60 - 1) / (2 * w)) as u8,
                        (((2 * y - 1) * 48 - 1) / (2 * h)) as u8,
                        0,
                        255,
                    ]
                } else {
                    [0; 4]
                };
                assert_eq!(px[y * c.w + x], expected, "at x={x} y={y}");
            }
        }
    }
}

#[test]
fn badges_move_with_the_scrolled_card_and_never_cover_tabs_or_page_buttons() {
    use super::{CameoSlot, HitKind, Hud};
    let mut hud = Hud::default();
    hud.set_touch_panel(Some(panel(false, [0; 4])));
    hud.touch.as_mut().unwrap().layout = Some(geom(false, [0; 4]));
    let kind = HitKind::Build {
        ready: true,
        paused: false,
        is_head: true,
        queued: true,
        quantity: 12,
        enabled: true,
    };
    let mut c = Canvas::new();
    c.resize(145, 116);
    let mut paint = |y, clip| {
        c.clear([0; 4]);
        let cell = CameoSlot {
            x: 0,
            y,
            w: 145,
            h: 116,
            side: 0,
        };
        hud.paint_card(&mut c, cell, clip, &kind, |_, card, _| card.clear([255; 4]));
        c.pixels.clone()
    };
    let full = paint(0, 0..116);
    assert!(full.iter().any(|&v| v != 255));
    let stride = 145 * 4;
    for shift in [-65, -13, 0, 17, 65] {
        let cropped = paint(shift, 8..104);
        for y in 0..116 {
            let source = y - shift;
            let line = &cropped[y as usize * stride..][..stride];
            if (8..104).contains(&y) && (0..116).contains(&source) {
                assert_eq!(line, &full[source as usize * stride..][..stride]);
            } else {
                assert!(line.iter().all(|&v| v == 0));
            }
        }
    }
}

#[test]
fn inactive_ready_tab_lights_its_face_and_clears_without_an_artwork_frame() {
    use super::{Hud, SidebarReadout};
    let mut hud = Hud::default();
    let mut c = Canvas::new();
    hud.set_touch_panel(Some(panel(false, [0; 4])));
    hud.tabs.refresh([true, true, false, false], 1, || Some(1));
    hud.active_tab = 1;
    let mut paint = |hud: &mut Hud, tick| {
        let g = hud
            .draw_touch_base(
                &mut c,
                &Default::default(),
                500,
                SidebarReadout::Funds,
                tick,
            )
            .unwrap();
        g.tabs.map(|r| {
            let (x, y) = (r.x + r.w / 5, r.y + r.h / 2);
            as_pixels(&c.pixels)[y as usize * c.w + x as usize]
        })
    };
    let idle = paint(&mut hud, 90);
    hud.tabs.set_ready([true, true, false, false], 91);
    let lit = paint(&mut hud, 91);
    assert_eq!(&idle[1..], &lit[1..]);
    assert!((0..3).all(|i| i32::from(lit[0][i]) > i32::from(idle[0][i]) + 80));
    assert_eq!(paint(&mut hud, 109), idle);
    assert_eq!(paint(&mut hud, 119), lit);
    hud.tabs.set_ready([false; 4], 120);
    assert_eq!(paint(&mut hud, 120), idle);
}
