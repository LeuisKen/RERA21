//! Bridge art is indexed at every section, including gaps in the map pack.
//! Damage and repairs only switch cached frames.

use super::*;
use crate::canvas::as_pixels;
use std::borrow::Cow;

#[derive(Clone, Copy)]
pub(super) struct Frame {
    pub body: usize,
    pub shadow: usize,
    pub shadow_start: usize,
}

#[derive(Default)]
pub(super) struct Sheets {
    frames: HashMap<(u16, u8), Frame>,
    banks: HashMap<(i32, i32), BankMask>,
    /// World Y at the top of the initial playable viewport.
    pub(super) depth_origin: i32,
}

/// A raised bank or its cliff face can sit between a shadow cast on the
/// valley floor and the viewer. Keep the clip in sheet coordinates so camera
/// movement and switching the section's damage frame cost no terrain queries.
pub(super) struct BankMask {
    bits: Vec<u64>,
}

impl BankMask {
    fn build(land: &Terrain, x: i32, y: i32, id: i32, shadow: &Image) -> Option<Self> {
        let z = land.z_at(x, y);
        let rise = i32::from(land.max_z().saturating_sub(z));
        if rise == 0 {
            return None;
        }
        let (w, h) = (shadow.w as i32, shadow.h as i32);
        let (ox, oy) = (w / 2, h / 2 - origin_y(id));
        let mut bits = Vec::new();
        // Invert the screen bounds in half-cell units, including the top
        // of the tallest bank whose projection can reach this sheet.
        let across = (w / 2 + 30) / 30;
        let back = -(oy + 15) / 15;
        let front = (h - oy + 15) / 15 + rise;
        for sum in back..=front {
            for diff in -across..=across {
                if (sum + diff) % 2 != 0 {
                    continue;
                }
                let tx = x + (sum + diff) / 2;
                let ty = y + (sum - diff) / 2;
                let lift = i32::from(land.z_at(tx, ty).saturating_sub(z));
                if lift == 0 {
                    continue;
                }
                let cx = ox + diff * 30;
                let bottom = oy + sum * 15 - 1;
                let top = bottom - lift * 15;
                // The 60x30 diamond has row widths 4,8,..,60,56,..,4,0.
                for row in (top - 14).max(0)..=(bottom + 14).min(h - 1) {
                    let half = 30 - 2 * (row - row.clamp(top, bottom)).abs();
                    for col in (cx - half).max(0)..(cx + half).min(w) {
                        let offset = row as usize * shadow.w + col as usize;
                        if bits.is_empty() {
                            bits.resize((shadow.w * shadow.h).div_ceil(64), 0);
                        }
                        bits[offset / 64] |= 1u64 << (offset % 64);
                    }
                }
            }
        }
        if bits.is_empty() {
            None
        } else {
            Some(Self { bits })
        }
    }

    pub(super) fn blocks(&self, offset: usize) -> bool {
        self.bits
            .get(offset / 64)
            .is_some_and(|bits| bits & (1u64 << (offset % 64)) != 0)
    }
}

fn body_frame(id: u16, data: u8, x: i32, y: i32) -> u8 {
    if is_low_bridge(i32::from(id)) {
        // One sheet per section type. Data marks the lane, not the pose.
        return 1;
    }
    match data {
        // Intact spans alternate four textures. Keep the phase tied to the
        // map, independent of camera movement and visibility of adjacent tiles.
        0 | 9 => data + (-i64::from(x) - i64::from(y)).rem_euclid(4) as u8,
        other => other,
    }
}

impl Sheets {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn load(
        lib: &Library,
        land: &Terrain,
        gaps: &[rera21_assets::map::Overlay],
        names: &HashMap<i32, String>,
        rules: &Ini,
        art_ini: &Ini,
        theater: &TheaterSpec,
        palettes: &mut HashMap<String, Palette>,
        shp_cache: &mut HashMap<String, Vec<u8>>,
        frame_index: &mut HashMap<String, usize>,
        frames: &mut Vec<Image>,
    ) -> Self {
        let mut sheets = Self::default();
        let mut warmed = HashSet::new();
        // A repair can introduce the map's first section of this material
        // and orientation. Warm the same set of anchors used for shadows.
        let sections = land.map.overlays.iter().chain(gaps);
        for overlay in sections.clone() {
            let id = i32::from(overlay.id);
            let group = if is_high_bridge(id) {
                (id, id)
            } else if in_range(id, BRIDGE_LOW_WOOD) {
                BRIDGE_LOW_WOOD
            } else if in_range(id, BRIDGE_LOW_CONCRETE) {
                BRIDGE_LOW_CONCRETE
            } else {
                continue;
            };
            if !warmed.insert(group) {
                continue;
            }
            let Some(pal) = cached_palette(lib, theater.iso, palettes) else {
                continue;
            };
            for id in group.0..=group.1 {
                let Some(name) = names.get(&id) else {
                    continue;
                };
                let fields = section_map(rules, name);
                let art = resolve_object_art(art_ini, name, Kind::Overlay, &fields);
                let Some(shp) = resolve_shp(lib, &art, theater) else {
                    continue;
                };
                let low = is_low_bridge(id);
                // A high sheet has two sets of nine poses, then the masks.
                let poses = if low {
                    1..=1
                } else if is_x_bridge(id) {
                    0..=8
                } else {
                    9..=17
                };
                for pose in poses {
                    let (body, shadow, shadow_start) = warm_item(
                        lib,
                        &shp,
                        usize::from(pose),
                        if low { 0 } else { -1 },
                        art.has_shadow,
                        theater.iso,
                        pal,
                        shp_cache,
                        frame_index,
                        frames,
                    );
                    if body != usize::MAX {
                        sheets.frames.insert(
                            (id as u16, pose),
                            Frame {
                                body,
                                shadow,
                                shadow_start,
                            },
                        );
                    }
                }
            }
        }
        for overlay in sections {
            let id = i32::from(overlay.id);
            if !is_high_bridge(id) {
                continue;
            }
            let (x, y) = (overlay.rx, overlay.ry);
            let Some(shadow) = sheets
                .lookup(x, y, overlay.id.into(), overlay.data, true)
                .and_then(|frame| frames.get(frame.shadow))
            else {
                continue;
            };
            if let Some(mask) = BankMask::build(land, x, y, id, shadow) {
                sheets.banks.insert((x, y), mask);
            }
        }
        sheets
    }

    pub(super) fn bank(&self, x: i32, y: i32) -> Option<&BankMask> {
        self.banks.get(&(x, y))
    }

    pub(super) fn lookup(&self, x: i32, y: i32, id: u16, data: u8, alive: bool) -> Option<Frame> {
        if !alive || !should_draw_bridge_piece(i32::from(id), data.into()) {
            return None;
        }
        self.frames.get(&(id, body_frame(id, data, x, y))).copied()
    }
}

/// The deck rise is already in the high sheet. Its shared origin for body
/// and mask differs by one half-tile between the two orientations.
pub(super) fn origin_y(id: i32) -> i32 {
    if !is_high_bridge(id) {
        0
    } else if is_x_bridge(id) {
        -16
    } else {
        -31
    }
}

struct Deck<'a> {
    body: &'a Image,
    clipped: Option<Box<Image>>,
    x: i32,
    y: i32,
    depth: i32,
    lift: i32,
    gain: [u32; 3],
}

/// A vertical composite advances one depth unit per three rows down the
/// image. Flat surfaces approach by one per row. Keep quantisation anchored
/// in world space so panning cannot move the intersection across the body.
struct ModelDepth {
    bottom: i32,
    upright: crate::canvas::depth::Upright,
    upper: Option<i32>,
}

impl ModelDepth {
    fn new(bottom: i32, lift: i32, scroll_y: i32) -> Self {
        Self {
            bottom,
            upright: crate::canvas::depth::Upright::new(bottom, lift, scroll_y),
            upper: None,
        }
    }

    fn in_front(&self, row: i32, deck_lift: i32) -> bool {
        // The tall part of a large vessel is parallel to the deck. Only
        // the last sixteen rows use the upright hull gradient.
        if row < self.bottom - 16
            && let Some(lift) = self.upper
        {
            return -row - lift - 1 - 5 < -row - deck_lift - 2;
        }
        self.upright.at(row) < -row - deck_lift - 2
    }
}

#[derive(Default)]
pub(crate) struct Decks<'a> {
    pending: Vec<Deck<'a>>,
    next: usize,
    pub(super) origin: i32,
    pub(super) left: i32,
    pub(crate) scroll_y: i32,
    pub(crate) scenery: crate::canvas::depth::Walls,
}

impl<'a> Decks<'a> {
    pub(super) fn push(
        &mut self,
        body: &'a Image,
        x: i32,
        y: i32,
        ground_y: i32,
        level: u8,
        gain: [u32; 3],
    ) {
        self.pending.push(Deck {
            body,
            clipped: None,
            x,
            y,
            lift: i32::from(level) * 15,
            // The cross-section extends one lane towards the viewer.
            depth: ground_y + 15,
            gain,
        });
    }

    pub(super) fn sort(&mut self) {
        self.pending.sort_by_key(|deck| deck.depth);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.next == self.pending.len()
    }

    pub(crate) fn has_spans(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(crate) fn ground_cell(&self, (x, y): (i32, i32), lift: i32) -> Option<(i32, i32)> {
        if self.pending.is_empty() {
            return None;
        }
        let dx = x + self.left;
        let dy = 2 * (y + self.origin + lift);
        Some(((dy + dx + 30).div_euclid(60), (dy - dx + 30).div_euclid(60)))
    }

    /// Resolve only intersections with high bridge art. Keep the original
    /// sheets for comparisons with other models. Holes in the current draw
    /// affect both painting and pointer hits, never the shared art cache.
    pub(crate) fn vehicle<'i>(
        &mut self,
        img: &'i Image,
        (x, y): (i32, i32),
        pivot: i32,
        lift: i32,
        split: impl FnOnce() -> bool,
    ) -> Cow<'i, Image> {
        let mut result = Cow::Borrowed(img);
        let Some(bottom) = img.model_bottom else {
            return result;
        };
        let depth = std::cell::LazyCell::new(|| {
            let mut model = ModelDepth::new(pivot + bottom, lift, self.scroll_y);
            if bottom - img.model_top > 16 && split() {
                model.upper = Some(lift);
            }
            model
        });
        for (i, deck) in self.pending.iter_mut().enumerate() {
            let body = deck.body;
            let x0 = x.max(deck.x);
            let x1 = (x + img.w as i32).min(deck.x + body.w as i32);
            let y0 = y.max(deck.y);
            let y1 = (y + img.h as i32).min(deck.y + body.h as i32);
            if x0 >= x1 || y0 >= y1 {
                continue;
            }
            for row in y0..y1 {
                let front = depth.in_front(row, deck.lift);
                let pending = i >= self.next;
                if pending && !front && deck.clipped.is_none() {
                    continue;
                }
                for col in x0..x1 {
                    let a = ((row - y) as usize * img.w + (col - x) as usize) * 4 + 3;
                    let b = ((row - deck.y) as usize * body.w + (col - deck.x) as usize) * 4 + 3;
                    if img.pixels[a] == 0 || body.pixels[b] == 0 {
                        continue;
                    }
                    if front && img.pixels[a] > crate::canvas::SHADOW_A {
                        if pending {
                            let sheet = deck.clipped.get_or_insert_with(|| Box::new(body.clone()));
                            sheet.pixels[b] = 0;
                        }
                    } else if !pending || deck.clipped.as_ref().is_some_and(|s| s.pixels[b] == 0) {
                        result.to_mut().pixels[a] = 0;
                    }
                }
            }
        }
        result
    }

    /// Mark the columns of one row where a deck is level with the plane at
    /// height `lift` or above it. A vehicle in front of the deck leaves no
    /// hole in it.
    pub(crate) fn cover_plane(&self, row: i32, first: i32, lift: i32, hidden: &mut [bool]) {
        let end = first + hidden.len() as i32;
        for deck in self.pending.iter().filter(|deck| deck.lift >= lift) {
            let body = deck.body;
            let rows = deck.y..deck.y + body.h as i32;
            let (left, right) = (first.max(deck.x), end.min(deck.x + body.w as i32));
            if !rows.contains(&row) || left >= right {
                continue;
            }
            let start = (row - deck.y) as usize * body.w + (left - deck.x) as usize;
            let pixels = &body.pixels[start * 4..(start + (right - left) as usize) * 4];
            let hidden = hidden[(left - first) as usize..].iter_mut();
            for (hide, pixel) in hidden.zip(as_pixels(pixels)) {
                *hide |= pixel[3] != 0;
            }
        }
    }

    /// Interleave deck pixels with the ground pass. True means an opaque
    /// section obscured the previous candidate under the pointer.
    pub(crate) fn paint_before(
        &mut self,
        c: &mut Canvas,
        foot_y: i32,
        pointer: Option<(i32, i32)>,
    ) -> bool {
        let mut covered = false;
        while let Some(deck) = self.pending.get(self.next) {
            if deck.depth >= foot_y {
                break;
            }
            self.next += 1;
            let img = deck.clipped.as_deref().unwrap_or(deck.body);
            if let Some((x, y)) = pointer {
                let (x, y) = ((x - deck.x) as usize, (y - deck.y) as usize);
                covered |= x < img.w && y < img.h && img.pixels[(y * img.w + x) * 4 + 3] != 0;
            }
            c.blit_gain(img, deck.x, deck.y, deck.gain);
        }
        covered
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_anchor_and_pavement_phase_are_stable_in_both_directions() {
        assert_eq!(origin_y(74), 0);
        assert_eq!(origin_y(214), 0);
        assert_eq!(origin_y(24), -16);
        assert_eq!(origin_y(25), -31);
        assert_eq!(origin_y(237), origin_y(24));
        assert_eq!(origin_y(238), origin_y(25));
        assert_eq!(
            [87, 88, 89, 90, 91].map(|x| body_frame(24, 0, x, 69)),
            [0, 3, 2, 1, 0]
        );
        assert_eq!(
            [67, 68, 69, 70, 71].map(|y| body_frame(25, 9, 80, y)),
            [10, 9, 12, 11, 10]
        );
        assert_eq!(body_frame(24, 6, 90, 69), 6);
        assert_eq!(body_frame(25, 15, 80, 69), 15);
    }

    #[test]
    fn bridge_damage_selects_mask_and_body_together_and_destruction_clears_both() {
        let mut sheets = Sheets::default();
        for (i, key) in [(24, 0), (24, 6), (74, 1), (80, 1)].into_iter().enumerate() {
            sheets.frames.insert(
                key,
                Frame {
                    body: i,
                    shadow: i + 18,
                    shadow_start: 18,
                },
            );
        }
        let high = |pose, alive| {
            sheets
                .lookup(91, 69, 24, pose, alive)
                .map(|f| (f.body, f.shadow))
        };
        assert_eq!(high(0, true), Some((0, 18)));
        assert_eq!(high(6, true), Some((1, 19)));
        assert_eq!(high(6, false), None);
        assert_eq!(high(0, true), Some((0, 18)));
        let low = |id, lane, alive| sheets.lookup(69, 86, id, lane, alive).map(|f| f.body);
        assert_eq!(low(74, 1, true), Some(2));
        assert_eq!(low(80, 1, true), Some(3));
        assert_eq!(low(80, 1, false), None);
        assert_eq!(low(80, 0, true), None);
        assert_eq!(low(80, 2, true), None);
    }

    #[test]
    fn raised_bank_and_cliff_occlude_a_bridge_shadow_but_flat_ground_does_not() {
        let terrain = |bank| {
            crate::terrain::test_terrain_with_map(
                10,
                10,
                [0, 0, 10, 10],
                vec![(5, 5, 2, 0), (7, 7, bank, 0)],
            )
        };
        let shadow = Image::new(80, 128, vec![255; 80 * 128 * 4]);
        assert!(BankMask::build(&terrain(2), 5, 5, 24, &shadow).is_none());
        let clip = BankMask::build(&terrain(6), 5, 5, 24, &shadow).unwrap();
        assert!(clip.blocks(80 * 80 + 40));
        assert!(clip.blocks(108 * 80 + 40));
        assert!(!clip.blocks(80 * 80 + 2));
        let mut canvas = Canvas::new();
        canvas.clear([100, 100, 100, 255]);
        blit_shadow(&mut canvas, &shadow, 0, 0, Some(&clip), None);
        assert_eq!(canvas.pixels[(80 * canvas.w + 40) * 4], 100);
        assert_eq!(canvas.pixels[(80 * canvas.w + 2) * 4], 0);
    }

    #[test]
    fn depth_quantization_moves_with_viewport_scroll_and_survives_backtracking() {
        let visible_end = |bottom, scroll| {
            let model = ModelDepth::new(bottom, 30, scroll);
            (bottom - 96..=bottom)
                .rev()
                .find(|&y| model.in_front(y, 90))
                .unwrap()
        };
        for (bottom, end) in [(437, 389), (438, 392), (440, 392)] {
            for delta in [0, -51, 1, 8, 100, 0] {
                assert_eq!(visible_end(bottom - delta, delta), end - delta);
            }
        }
    }

    #[test]
    fn tall_models_split_only_above_the_last_sixteen_body_rows() {
        let mut model = ModelDepth::new(100, 30, 0);
        assert!(model.in_front(40, 90));
        let lower = model.in_front(84, 90);
        model.upper = Some(30);
        assert!(!model.in_front(40, 90));
        assert_eq!(model.in_front(84, 90), lower);
        assert!(model.in_front(40, 30));
    }

    #[test]
    fn vertical_model_and_flat_deck_share_the_same_hover_cut_in_either_paint_order() {
        let bridge = Image::new(1, 6, [8, 20, 40, 255].repeat(6));
        let mut vehicle = Image::new(1, 6, [180, 30, 10, 255].repeat(6));
        vehicle.model_bottom = Some(12);
        let mut canvas = Canvas::new();
        for paint_first in [false, true] {
            let mut decks = Decks::default();
            decks.push(&bridge, 0, 68, 128, 4, [4096; 3]);
            if paint_first {
                decks.paint_before(&mut canvas, i32::MAX, None);
            }
            let visible = decks.vehicle(&vehicle, (0, 68), 88, 24, || false);
            canvas.blit(&visible, 0, 68);
            if paint_first {
                assert_eq!(visible.pixels[3 * 4 + 3], 255);
                assert_eq!(visible.pixels[4 * 4 + 3], 0);
            } else {
                assert!(!decks.paint_before(&mut canvas, i32::MAX, Some((0, 71))));
            }
            assert_eq!(canvas.pixels[71 * canvas.w * 4], 180);
            assert_eq!(canvas.pixels[72 * canvas.w * 4], 8);
        }
        assert!(as_pixels(&bridge.pixels).iter().all(|p| p[3] == 255));
        assert!(as_pixels(&vehicle.pixels).iter().all(|p| p[3] == 255));
    }

    #[test]
    fn bridge_gaps_leave_ground_pixels_and_hover_visible() {
        let body = Image::new(2, 1, vec![40, 90, 140, 255, 0, 0, 0, 0]);
        let mut c = Canvas::new();
        let mut decks = Decks::default();
        decks.push(&body, 4, 0, 90, 4, [4096; 3]);
        decks.push(&body, 0, 0, 40, 4, [4096; 3]);
        decks.sort();
        c.clear([10, 20, 30, 255]);
        assert!(!decks.paint_before(&mut c, 80, Some((1, 0))));
        assert_eq!(&c.pixels[0..8], &[40, 90, 140, 255, 10, 20, 30, 255]);
        assert!(!decks.is_empty());
        assert!(decks.paint_before(&mut c, 110, Some((4, 0))));
        assert!(decks.is_empty());
    }

    #[test]
    fn a_deck_covers_its_own_level_and_everything_below_it() {
        let mut body = Image::new(4, 3, [9, 9, 9, 255].repeat(12));
        body.pixels[4 * 4 + 3] = 0;
        let mut decks = Decks::default();
        // Four levels up, that is 60 pixels.
        decks.push(&body, 10, 20, 90, 4, [4096; 3]);
        let covered = |decks: &Decks<'_>, row, first, lift| {
            let mut hidden = [false; 6];
            decks.cover_plane(row, first, lift, &mut hidden);
            hidden
        };
        for painted in [false, true] {
            if painted {
                decks.paint_before(&mut Canvas::new(), i32::MAX, None);
            }
            let whole = [false, true, true, true, true, false];
            assert_eq!(covered(&decks, 20, 9, 60), whole);
            assert_eq!(covered(&decks, 20, 9, 0), whole);
            assert_eq!(covered(&decks, 20, 9, 61), [false; 6]);
            // The second row starts with a hole.
            assert_eq!(
                covered(&decks, 21, 9, 60),
                [false, false, true, true, true, false]
            );
            assert_eq!(
                covered(&decks, 22, 12, 60),
                [true, true, false, false, false, false]
            );
            for row in [19, 23] {
                assert_eq!(covered(&decks, row, 9, 60), [false; 6]);
            }
        }
    }
}
