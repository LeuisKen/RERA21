//! The small map: which part of the ground it shows, at what scale, and the
//! ground picture under the units.
//!
//! The open area is rasterized with two samples per cell column and one per
//! cell row, then averaged down (or up) to fit the window in the sidebar art.
//! Clicks, units, alerts and the camera frame all use [`Radar::point`] and
//! [`Radar::cell_at`], so they move together when a mission opens another area.

use crate::canvas::Image;
use rera21_match::battle::MapView;

/// Window of the small map inside the sidebar art, in canvas pixels.
pub(crate) const WINDOW: (i32, i32) = (140, 108);
/// Leptons along one cell side.
const CELL: f64 = 256.0;
/// Cells listed by the map whose tile art has no picture.
const BARE: [u8; 3] = [60; 3];

/// One cell of the map file.
#[derive(Clone, Copy, Default)]
struct Ground {
    present: bool,
    level: u8,
    ramp: u8,
    ink: [u8; 3],
    /// Overlay, tree or bridge deck drawn instead of the ground.
    cover: Option<[u8; 3]>,
}

/// Source samples behind one row or column of the plate, with their shares.
struct Span {
    first: usize,
    weights: Vec<f64>,
}

pub(crate) struct Radar {
    view: MapView,
    /// Dense by staggered row, then column.
    ground: Vec<Ground>,
    /// First staggered row with an open cell.
    top: i32,
    /// Raster of the open area before scaling.
    samples: Vec<[u8; 3]>,
    size: (usize, usize),
    scale: f64,
    across: Vec<Span>,
    down: Vec<Span>,
    /// Top left of the plate inside [`WINDOW`].
    origin: (i32, i32),
    plate: Image,
    revision: u32,
    area: u32,
}

impl Radar {
    /// `cells` are `(x, y, level, ramp, ink)`; `ink` is `None` without tile art.
    pub(super) fn new(
        view: MapView,
        cells: impl IntoIterator<Item = (i32, i32, u8, u8, Option<[u8; 3]>)>,
    ) -> Self {
        let len = (2 * view.map.0.max(0)) as usize * (2 * view.map.1.max(0)) as usize;
        let mut radar = Self {
            view,
            ground: vec![Ground::default(); len],
            top: 0,
            samples: Vec::new(),
            size: (0, 0),
            scale: 1.0,
            across: Vec::new(),
            down: Vec::new(),
            origin: (0, 0),
            plate: Image::new(0, 0, Vec::new()),
            revision: 0,
            area: 0,
        };
        for (x, y, level, ramp, ink) in cells {
            if let Some(i) = radar.index(x, y) {
                let ink = ink.unwrap_or(BARE);
                radar.ground[i] = Ground {
                    present: true,
                    level,
                    ramp,
                    ink,
                    cover: None,
                };
            }
        }
        radar.open(view);
        radar
    }

    fn index(&self, x: i32, y: i32) -> Option<usize> {
        let (col, row) = self.view.stagger(x, y);
        let (w, h) = (2 * self.view.map.0, 2 * self.view.map.1);
        ((0..w).contains(&col) && (0..h).contains(&row)).then(|| (row * w + col) as usize)
    }

    /// Show another part of the map.
    pub(super) fn open(&mut self, view: MapView) {
        self.view = view;
        let (w, h) = (2 * view.map.0, 2 * view.map.1);
        let mut rows = None;
        for row in 0..h {
            // Cells of one row lie on every other column.
            let open = (row % 2..w).step_by(2).any(|col| {
                let (sum, diff) = (row + view.map.0 + 1, col + 1 - view.map.0);
                let cell = self.ground[(row * w + col) as usize];
                cell.present
                    && view.contains((sum + diff) / 2, (sum - diff) / 2, cell.level, cell.ramp)
            });
            if open {
                rows = Some((rows.map_or(row, |(first, _)| first), row));
            }
        }
        let (top, last) = rows.unwrap_or((0, -1));
        self.top = top;
        self.size = ((2 * view.w).max(0) as usize, (last - top + 1) as usize);
        self.fit();
        self.samples = vec![[0; 3]; self.size.0 * self.size.1];
        for row in top..=last {
            for col in (row % 2..w).step_by(2) {
                let cell = self.ground[(row * w + col) as usize];
                if cell.present {
                    self.sample(col - 2 * view.x, row - top, cell.cover.unwrap_or(cell.ink));
                }
            }
        }
        self.average(0..self.across.len(), 0..self.down.len());
        self.revision = self.revision.wrapping_add(1);
        self.area = self.area.wrapping_add(1);
    }

    /// Fill the window along the axis that reaches its border first.
    fn fit(&mut self) {
        let (w, h) = self.size;
        let mut plate = (0, 0);
        if w > 0 && h > 0 {
            let mut scale = WINDOW.0 as f32 / w as f32;
            plate = (WINDOW.0, (h as f64 * f64::from(scale)) as i32);
            if h as f64 * f64::from(scale) >= f64::from(WINDOW.1) {
                scale = WINDOW.1 as f32 / h as f32;
                plate = ((w as f64 * f64::from(scale)) as i32, WINDOW.1);
            }
            self.scale = f64::from(scale);
        }
        self.origin = ((WINDOW.0 - plate.0) / 2, (WINDOW.1 - plate.1) / 2);
        self.across = spans(w, plate.0.max(0) as usize);
        self.down = spans(h, plate.1.max(0) as usize);
        let (pw, ph) = (self.across.len(), self.down.len());
        let pixels = [0, 0, 0, 255].repeat(pw * ph);
        self.plate = Image::new(pw, ph, pixels);
    }

    /// A cell covers two samples of its row. The border cuts one off.
    fn sample(&mut self, col: i32, row: i32, ink: [u8; 3]) {
        let (w, h) = self.size;
        if !(0..h as i32).contains(&row) {
            return;
        }
        for col in [col, col + 1] {
            if (0..w as i32).contains(&col) {
                self.samples[row as usize * w + col as usize] = ink;
            }
        }
    }

    fn average(&mut self, across: std::ops::Range<usize>, down: std::ops::Range<usize>) {
        let (w, stride) = (self.size.0, self.across.len());
        for py in down {
            for px in across.clone() {
                let (column, row) = (&self.across[px], &self.down[py]);
                let mut sum = [0.5; 3];
                for (r, wy) in row.weights.iter().enumerate() {
                    let start = (row.first + r) * w + column.first;
                    let line = &self.samples[start..start + column.weights.len()];
                    for (ink, wx) in line.iter().zip(&column.weights) {
                        for (sum, &part) in sum.iter_mut().zip(ink) {
                            *sum += f64::from(part) * wx * wy;
                        }
                    }
                }
                let at = 4 * (py * stride + px);
                self.plate.pixels[at..at + 3].copy_from_slice(&sum.map(|v| v as u8));
            }
        }
    }

    /// Replace what covers one cell. Only the plate pixels it reaches change.
    pub(crate) fn cover(&mut self, x: i32, y: i32, ink: Option<[u8; 3]>) {
        let Some(i) = self.index(x, y) else { return };
        let cell = &mut self.ground[i];
        if !cell.present || cell.cover == ink {
            return;
        }
        cell.cover = ink;
        let ink = ink.unwrap_or(cell.ink);
        let (col, row) = self.view.stagger(x, y);
        let (col, row) = (col - 2 * self.view.x, row - self.top);
        self.sample(col, row, ink);
        // The plate is cut to whole pixels, so a pixel can cover a little more
        // than the scale says.
        let reach = |from: i32, len: i32, spans: &[Span]| {
            let first =
                spans.partition_point(|s| s.first + s.weights.len() <= from.max(0) as usize);
            let end = spans.partition_point(|s| s.first < (from + len).max(0) as usize);
            first.min(end)..end
        };
        let (w, h) = (self.size.0 as i32, self.size.1 as i32);
        if col > -2 && col < w && row >= 0 && row < h {
            let (across, down) = (reach(col, 2, &self.across), reach(row, 1, &self.down));
            self.average(across, down);
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Ground colours without shroud, exactly as large as the open area is drawn.
    pub(crate) fn plate(&self) -> &Image {
        &self.plate
    }

    /// Changes with every new plate content.
    pub(crate) fn revision(&self) -> u32 {
        self.revision
    }

    /// Changes only when another part of the map opens.
    pub(crate) fn area(&self) -> u32 {
        self.area
    }

    /// Top left of the plate inside the window.
    pub(crate) fn origin(&self) -> (i32, i32) {
        self.origin
    }

    pub(crate) fn contains(&self, x: i32, y: i32) -> bool {
        self.index(x, y).is_some_and(|i| {
            let cell = self.ground[i];
            cell.present && self.view.contains(x, y, cell.level, cell.ramp)
        })
    }

    /// Ground level of a cell of the map file.
    pub(crate) fn level(&self, x: i32, y: i32) -> u8 {
        self.index(x, y).map_or(0, |i| self.ground[i].level)
    }

    /// Plate pixel of a map position in leptons. It may lie outside the plate.
    pub(crate) fn point(&self, x: i32, y: i32) -> (i32, i32) {
        let (x, y) = (f64::from(x), f64::from(y));
        (
            ((x - y + CELL * self.lead()) * self.scale / CELL) as i32,
            ((x + y - CELL * self.base()) * self.scale / CELL) as i32,
        )
    }

    /// Nearest pixel on the border for a position outside the plate.
    pub(crate) fn clamp(&self, (x, y): (i32, i32)) -> (i32, i32) {
        let edge = |v: i32, size: usize| v.clamp(0, (size as i32 - 1).max(0));
        (edge(x, self.across.len()), edge(y, self.down.len()))
    }

    /// Map cell under a plate pixel.
    pub(crate) fn cell_at(&self, x: i32, y: i32) -> (i32, i32) {
        let diff = f64::from(x) / self.scale - self.lead();
        let sum = f64::from(y) / self.scale + self.base();
        (
            ((sum + diff) * 0.5 + 0.5) as i32,
            ((sum - diff) * 0.5 + 0.5) as i32,
        )
    }

    /// First column of the plate as `y - x` of a cell.
    fn lead(&self) -> f64 {
        f64::from(self.view.map.0 - 2 * self.view.x - 1)
    }

    /// First row of the plate as `x + y` of a cell.
    fn base(&self) -> f64 {
        f64::from(self.top + self.view.map.0 + 1)
    }

    /// Camera frame inside the window: `x, y, width, height` for a battlefield
    /// of `field` screen pixels centred on `cell`.
    pub(crate) fn camera_frame(&self, cell: (i32, i32), field: (i32, i32)) -> [i32; 4] {
        // A cell is drawn 60 pixels wide and 30 high.
        let tile = (60.0 / self.scale, 30.0 / self.scale);
        let (w, h) = (f64::from(2 * field.0), f64::from(2 * field.1));
        // A wide or zoomed-out camera can cover the entire map on either axis.
        let size = (
            ((w / tile.0 + 1.0) as i32).min(self.across.len() as i32),
            ((h / tile.1) as i32).min(self.down.len() as i32),
        );
        let half = ((w * 0.5 / tile.0) as i32, (h * 0.5 / tile.1) as i32);
        let (diff, sum) = (f64::from(cell.0 - cell.1), f64::from(cell.0 + cell.1));
        let centre = (
            ((diff + self.lead()) * self.scale + f64::from(self.origin.0)) as i32,
            ((sum - self.base()) * self.scale + f64::from(self.origin.1)) as i32,
        );
        // A frame that would leave the plate keeps one pixel clear of the far
        // border and none of the near one.
        let axis = |start: i32, len: i32, origin: i32, plate: usize| {
            let plate = plate as i32;
            if start < origin || len >= plate {
                origin
            } else if start + len >= origin + plate {
                origin + plate - len - 1
            } else {
                start
            }
        };
        [
            axis(centre.0 - half.0, size.0, self.origin.0, self.across.len()),
            axis(centre.1 - half.1, size.1, self.origin.1, self.down.len()),
            size.0,
            size.1,
        ]
    }

    /// Plate pixels of a building relative to its northern corner. Its ground
    /// plan stands on one corner, like the cells of the map.
    pub(crate) fn plan(&self, (w, h): (i32, i32), mut paint: impl FnMut(i32, i32)) {
        let side = |cells: i32| {
            let least = if cells == 1 { 1.0 } else { 2.0 };
            (f64::from(cells) * self.scale + 0.5).max(least) as i32
        };
        let (w, h) = (side(w), side(h));
        for row in 0..w + h - 1 {
            let left = if row < h { -row } else { row - 2 * h + 2 };
            let right = if row < w { row } else { 2 * w - row - 2 };
            for col in left..=right {
                paint(col, row);
            }
        }
    }
}

/// Cut `size` samples into `pixels` equal parts. The shares add up to one.
fn spans(size: usize, pixels: usize) -> Vec<Span> {
    let step = (size as f64 / pixels.max(1) as f64) as f32;
    let step = f64::from(step);
    let mut start = 0.0_f64;
    (0..pixels)
        .map(|_| {
            let end = start + step;
            let first = (start as usize).min(size);
            let last = (end as usize + 1).min(size);
            let weights = (first..last)
                .map(|i| {
                    let part = if last - first == 1 {
                        step
                    } else if i == first {
                        i as f64 + 1.0 - start
                    } else if i + 1 == last {
                        end - i as f64
                    } else {
                        1.0
                    };
                    part / step
                })
                .collect();
            start = f64::from(end as f32);
            Span { first, weights }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: [u8; 3] = [200, 0, 0];
    const BLUE: [u8; 3] = [0, 0, 200];

    /// Every cell of a flat map, coloured by its column and row.
    fn flat(map: (i32, i32), rect: [i32; 4], ink: impl Fn(i32, i32) -> [u8; 3]) -> Radar {
        let view = MapView::new(map, rect);
        let size = map.0 + map.1;
        let cells = (0..=size)
            .flat_map(|y| (0..=size).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let (col, row) = view.stagger(x, y);
                (0..2 * map.0 - 1).contains(&col) && (0..2 * map.1).contains(&row)
            })
            .map(|(x, y)| {
                let (col, row) = view.stagger(x, y);
                (x, y, 0, 0, Some(ink(col, row)))
            })
            .collect::<Vec<_>>();
        Radar::new(view, cells)
    }

    /// The first Soviet mission: its opening area, the past and the whole city.
    #[test]
    fn plate_follows_the_open_area_of_the_first_soviet_mission() {
        let mut radar = flat((58, 140), [4, 29, 52, 60], |_, _| RED);
        let shape = |r: &Radar| (r.origin, r.plate.w, r.plate.h);
        // 104 samples across and 122 rows down.
        assert_eq!(radar.size, (104, 122));
        assert_eq!(shape(&radar), ((24, 0), 92, 108));
        radar.open(MapView::new((58, 140), [4, 104, 54, 33]));
        assert_eq!(radar.size, (104, 62));
        assert_eq!(shape(&radar), ((0, 12), 140, 83));
        radar.open(MapView::new((58, 140), [4, 5, 52, 84]));
        assert_eq!(radar.size, (104, 170));
        assert_eq!(shape(&radar), ((37, 0), 66, 108));
        assert!(radar.plate.pixels.chunks(4).all(|p| p == [200, 0, 0, 255]));
    }

    #[test]
    fn cells_beyond_the_open_area_do_not_reach_the_plate() {
        let rect = [4, 10, 20, 20];
        let radar = flat((40, 60), rect, |col, row| {
            // The border passes through the middle of columns 7 and 47.
            let shown = (7..=47).contains(&col) && (20..=61).contains(&row);
            if shown { RED } else { BLUE }
        });
        assert!(radar.plate.pixels.chunks(4).all(|p| p == [200, 0, 0, 255]));
    }

    #[test]
    fn odd_and_even_map_widths_fill_the_plate() {
        for width in [40, 41] {
            let radar = flat((width, 60), [4, 10, 20, 20], |_, _| RED);
            assert_eq!(radar.size, (40, 42), "{width}");
            assert!(
                radar.plate.pixels.chunks(4).all(|p| p == [200, 0, 0, 255]),
                "{width}"
            );
        }
    }

    #[test]
    fn a_pixel_leads_back_to_the_cell_it_shows() {
        for rect in [[4, 29, 52, 60], [4, 104, 54, 33], [10, 40, 20, 8]] {
            let radar = flat((58, 140), rect, |_, _| RED);
            let (w, h) = (radar.plate.w as i32, radar.plate.h as i32);
            for (px, py) in (0..h).flat_map(|y| (0..w).map(move |x| (x, y))) {
                let (x, y) = radar.cell_at(px, py);
                let back = radar.point(x * 256 + 128, y * 256 + 128);
                // One cell is two samples wide and one high.
                let slack = (2.0 * radar.scale).ceil() as i32 + 1;
                assert!(
                    (back.0 - px).abs() <= slack && (back.1 - py).abs() <= slack,
                    "{rect:?} ({px},{py}) -> ({x},{y}) -> {back:?}"
                );
            }
        }
    }

    #[test]
    fn covering_a_cell_equals_a_fresh_plate() {
        // The last one ends in the middle of a pixel row.
        for rect in [[4, 29, 52, 60], [10, 40, 20, 8], [4, 60, 52, 23]] {
            let mut radar = flat((58, 140), rect, |col, _| [col as u8, 90, 0]);
            let line = |k: i32| (0..58).map(move |i| (40 + i + k, 90 - i / 2 + k));
            let cells: Vec<_> = line(0).chain(line(35)).collect();
            let revision = radar.revision();
            for &(x, y) in &cells {
                radar.cover(x, y, Some(BLUE));
            }
            assert_ne!(radar.revision(), revision);
            let live = radar.plate.pixels.clone();
            radar.open(radar.view);
            assert_eq!(live, radar.plate.pixels);
            for &(x, y) in &cells {
                radar.cover(x, y, None);
            }
            assert_eq!(
                radar.plate.pixels,
                flat((58, 140), rect, |col, _| [col as u8, 90, 0])
                    .plate
                    .pixels
            );
        }
    }

    #[test]
    fn camera_frame_stops_at_the_plate_border() {
        let radar = flat((58, 140), [4, 29, 52, 60], |_, _| RED);
        let field = (1112, 928);
        let [x, y, w, h] = radar.camera_frame((80, 80), field);
        assert_eq!((w, h), (33, 54));
        assert_eq!(radar.camera_frame((0, 0), field)[1], 0);
        assert_eq!(radar.camera_frame((200, 200), field)[1], 108 - h - 1);
        assert_eq!(radar.camera_frame((120, 0), field)[0], 24 + 92 - w - 1);
        assert_eq!(radar.camera_frame((0, 120), field)[0], 24);
        assert!(x > 24 && y > 0);
        for cell in [(0, 0), (80, 80), (200, 200)] {
            assert_eq!(radar.camera_frame(cell, (4200, 2200)), [24, 0, 92, 108]);
        }
        assert_eq!(
            radar.camera_frame((200, 200), (4200, 928)),
            [24, 108 - h - 1, 92, h]
        );
    }

    #[test]
    fn units_are_single_pixels_and_buildings_stand_on_a_corner() {
        let radar = flat((58, 140), [4, 29, 52, 60], |_, _| RED);
        assert!(radar.scale < 1.0);
        let plan = |size| {
            let mut rows = std::collections::BTreeMap::<i32, Vec<i32>>::new();
            radar.plan(size, |x, y| rows.entry(y).or_default().push(x));
            rows.into_values().collect::<Vec<_>>()
        };
        assert_eq!(plan((1, 1)), [vec![0]]);
        assert_eq!(plan((2, 2)), [vec![0], vec![-1, 0, 1], vec![0]]);
        assert_eq!(
            plan((4, 2)),
            [
                vec![0],
                vec![-1, 0, 1],
                vec![0, 1, 2],
                vec![1, 2, 3],
                vec![2]
            ]
            .map(|r| r)
            .to_vec()
        );
    }
}
