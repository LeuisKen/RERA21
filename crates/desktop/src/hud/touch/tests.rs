use super::super::cameo::clamp_cameo_page_offset;
use super::super::{CAMEO_COLUMNS, CAMEO_FALLBACK_H, CANVAS_H};
use super::{Geometry, Panel, Rect, double};
use crate::canvas::{Canvas, as_pixels, as_pixels_mut};
use crate::terrain::radar::WINDOW;

const WIDTH: i32 = 1280;
const CH: i32 = CAMEO_FALLBACK_H;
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
        assert_eq!(folded.pages[0].y, CANVAS_H - safe[3] - 64);
        assert!(folded.grid.y < open.grid.y);
        assert!(folded.grid.h > open.grid.h);
        assert!(rows(folded.slots(CH)) > rows(open.slots(CH)));

        // Fold only grows the window; a still-reachable column offset stays put.
        let total = open.slots(CH) + folded.slots(CH) + CAMEO_COLUMNS;
        let page = CAMEO_COLUMNS;
        assert_eq!(
            clamp_cameo_page_offset(page, total, open.slots(CH), CAMEO_COLUMNS),
            page
        );
        assert_eq!(
            clamp_cameo_page_offset(page, total, folded.slots(CH), CAMEO_COLUMNS),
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
    let bottom = CANVAS_H - SAFE[3];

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
        let card = (g.grid.x + 36, g.grid.y + 6);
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
            let g = geom(folded, safe);
            assert!(g.slots(CH) >= 2);
            for button in g.nav {
                assert!(button.y >= g.grid.y && button.y + button.h <= g.pages[0].y);
                assert!(!overlaps(button, g.pages[1]));
            }
        }
    }
}
