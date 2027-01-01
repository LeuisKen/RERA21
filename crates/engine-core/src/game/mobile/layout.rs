//! Hit targets and control geometry share one layout in logical canvas coordinates.
use super::{
    CANCEL, CLOSE, COMBAT, CYCLE, DOCK, EDIT, EDIT_OFFSET, EVENT, FLOAT, FORCE, HOME,
    LESS_TRANSPARENT, MENU, MORE_TRANSPARENT, MOVE_ATTACK, Prefs, RESET, SETTINGS, STICK,
    TEAM_FIRST,
};
use crate::canvas::Canvas;
use rera21_client::touch::Zone;

pub(super) const HEIGHT: i32 = 960;
pub(super) const MAX_SHORTCUTS: usize = 16;

#[derive(Default, Clone, Copy, Debug)]
pub(super) struct Rect {
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) w: i32,
    pub(super) h: i32,
}

impl Rect {
    pub(super) fn centered((x, y): (i32, i32), w: i32, h: i32) -> Self {
        Self {
            x: x - w / 2,
            y: y - h / 2,
            w,
            h,
        }
    }

    pub(super) fn center(self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }

    pub(super) fn contains(self, x: i32, y: i32) -> bool {
        (self.x..self.x + self.w).contains(&x) && (self.y..self.y + self.h).contains(&y)
    }

    pub(super) fn cover(self, c: &mut Canvas) {
        c.labels.cover(self.x, self.y, self.w, self.h, c.w as i32);
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Key {
    pub(super) id: u8,
    pub(super) rect: Rect,
}

#[derive(Clone, Copy)]
struct FloatingBar {
    right: i32,
    columns: i32,
    step: i32,
}

impl FloatingBar {
    // Keep the toggle exactly under the stick. As the group nears the
    // fixed controls, wrap columns to its left in the user's shortcut order.
    fn place(self, keys: &mut [Key], x: i32, top: i32) {
        let step = self.step;
        let room = (self.right - x - (step + 1) / 2) / step;
        let toggle = (self.columns - 1 - room).max(0);
        let mut shortcut = 0;
        for key in keys {
            let index = if key.id == FLOAT {
                toggle
            } else if (TEAM_FIRST..=COMBAT).contains(&key.id) {
                let index = shortcut + i32::from(shortcut >= toggle);
                shortcut += 1;
                index
            } else {
                continue;
            };
            key.rect = Rect {
                x: x - step / 2 + (index % self.columns - toggle) * step,
                y: top + index / self.columns * step,
                w: step,
                h: step,
            };
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub(super) bottom: Rect,
    pub(super) dock: Rect,
    pub(super) key_size: i32,
    pub(super) stick: Option<((i32, i32), i32)>,
    // Bounds of the stick center after reserving the whole movable group.
    travel: Rect,
    handle_dx: i32,
    floating: Option<FloatingBar>,
    pub(super) keys: [Key; MAX_SHORTCUTS + 8],
    pub(super) count: usize,
    pub(super) panel: Option<Rect>,
    pub(super) editing: bool,
    pub(super) expanded: bool,
}

pub(super) const STICK_RADIUS: i32 = 104;
const HANDLE_RADIUS: i32 = 40;
// Leave clearance below both the wheel and the lower-right Cancel target.
const FLOAT_OFFSET: i32 = 156;

impl Layout {
    pub(super) fn follows_stick(&self, id: u8) -> bool {
        self.stick.is_some()
            && (id <= CANCEL
                || self.floating.is_some() && (id == FLOAT || (TEAM_FIRST..=COMBAT).contains(&id)))
    }

    pub(super) fn handle(&self) -> Option<(i32, i32)> {
        let ((x, y), r) = self.stick?;
        Some((x - self.handle_dx, y - (r - 8)))
    }

    pub(super) fn move_stick(&mut self, (x, y): (i32, i32)) {
        let Some((center, _)) = &mut self.stick else {
            return;
        };
        let t = self.travel;
        let next = (x.clamp(t.x, t.x + t.w), y.clamp(t.y, t.y + t.h));
        // The three quick orders belong to the same movable control.
        for key in &mut self.keys[..self.count] {
            if key.id <= CANCEL {
                key.rect.x += next.0 - center.0;
                key.rect.y += next.1 - center.1;
            }
        }
        *center = next;
        if let Some(bar) = self.floating {
            bar.place(&mut self.keys[..self.count], next.0, next.1 + FLOAT_OFFSET);
        }
    }

    pub(super) fn stick_position(&self) -> Option<[u16; 2]> {
        let ((x, y), _) = self.stick?;
        let t = self.travel;
        let fraction =
            |value: i32, extent: i32| ((value * 65535 + extent / 2) / extent.max(1)) as u16;
        Some([fraction(x - t.x, t.w), fraction(y - t.y, t.h)])
    }

    pub(super) fn new(
        width: i32,
        sidebar: i32,
        safe: [i32; 4],
        prefs: &Prefs,
        settings: bool,
        editing: bool,
        expanded: bool,
    ) -> Self {
        let [left, top, right, bottom] = safe;
        let end = width - sidebar.max(right);
        let span = end;
        let count = prefs.count.min(MAX_SHORTCUTS);
        let floor = HEIGHT;
        let mut layout = Self {
            bottom: Rect {
                x: 0,
                y: floor - 108,
                w: width - sidebar,
                h: 108,
            },
            dock: Rect::default(),
            key_size: 96,
            stick: None,
            travel: Rect::default(),
            handle_dx: 0,
            floating: None,
            keys: [Key::default(); MAX_SHORTCUTS + 8],
            count: 0,
            panel: None,
            editing,
            expanded,
        };
        if settings || editing {
            return layout.with_overlay(width, left, top, right, HEIGHT - bottom, editing);
        }

        // Only an opaque dock reserves space. The settings overlay uses the
        // system insets separately from the edge-to-edge battlefield.
        let side = prefs.dock == 1;
        let floating = prefs.dock == 2;
        let n = count as i32;
        if side || floating {
            layout.bottom.y = HEIGHT;
            layout.bottom.h = 0;
        }
        // Keep the upper thumb controls inside the unobstructed edge. The
        // bottom row can use the full span below the cutout.
        let mut stick_left = if prefs.stick || floating { left } else { 0 };
        let mut stick_base = layout.bottom.y;
        let mut row_pitch = 104;
        let nav_width = if sidebar == 0 { 102 } else { 0 };
        let float_floor = HEIGHT - bottom - 2;
        let (step, columns, sx, sy) = if side {
            // Mode and setup travel with the shortcuts, including an empty list.
            let total = n + 2;
            let columns = (total + 9) / 10;
            let rows = (total + columns - 1) / columns;
            let corner = if right > 0 && left == 0 { 54 } else { 8 };
            let pitch = ((floor - top - 2 * corner) / rows)
                .min(100)
                .min(((span - left - 16 - 356 - nav_width) / columns).max(72));
            layout.key_size = pitch - 4;
            layout.dock = Rect {
                x: 0,
                y: 0,
                w: left + columns * pitch + 16,
                h: HEIGHT,
            };
            stick_left = layout.dock.w;
            for (i, id) in [SETTINGS, CYCLE].into_iter().enumerate() {
                let slot = rows * columns - 1 - i as i32;
                let x = left + 8 + pitch / 2 + (slot % columns) * pitch;
                let y = floor - corner - pitch / 2 - (i as i32 / columns) * pitch;
                layout.add(id, Rect::centered((x, y), pitch, pitch));
            }
            (
                pitch,
                columns,
                left + 8 + pitch / 2,
                top + corner + pitch / 2,
            )
        } else if floating {
            // Size for the open bar even while closed, so toggling it never
            // changes the saved stick coordinates or the toggle hit target.
            // Two columns hold setup and mode. One extra pitch lets the
            // toggle slide continuously between grid positions.
            let width = end - left - 8;
            let total = n + 1;
            let capacity = (width / 88 - 3).max(3);
            let rows = (total + capacity - 1) / capacity;
            let columns = (total + rows - 1) / rows;
            let height = float_floor - top - if prefs.stick { 480 } else { 280 };
            let step = (width / (columns + 3)).min(height / rows).clamp(1, 104);
            let bar = FloatingBar {
                right: end - 8 - 2 * step,
                columns,
                step,
            };
            layout.floating = Some(bar);
            layout.key_size = (step - 8).max(1);
            stick_base = float_floor - rows * step;
            layout.add(FLOAT, Rect::default());
            if expanded {
                for &id in &prefs.shortcuts[..count] {
                    layout.add(id, Rect::default());
                }
            }
            if !prefs.stick {
                bar.place(
                    &mut layout.keys[..layout.count],
                    left + step / 2,
                    stick_base,
                );
            }
            (step, columns, 0, 0)
        } else {
            let corner = if left > 0 || right > 0 { 30 } else { 0 };
            let gap = corner + 36;
            // Do not reserve two phantom columns up front: SETTINGS/CYCLE are
            // already paid for by `(columns + 2)` in the step formula. The old
            // `- 2` forced extra rows on narrow landscape spans and shoved the
            // stick / HOME cluster above the safe top.
            let mut max_cols = ((span - gap) / 78).max(1);
            let mut rows = if n > 0 {
                (n + max_cols - 1) / max_cols
            } else {
                0
            };
            let mut columns = if rows > 0 { (n + rows - 1) / rows } else { 0 };
            let mut step = ((span - gap) / (columns + 2)).clamp(48, 124);
            // HOME sits at stick_base-218; stick modifiers need ~425px of headroom.
            let min_stick_base = top + if prefs.stick { 425 } else { 280 };
            let x = corner + 24;
            if n > 0 {
                while rows > 1 && floor - 108 - (rows - 1) * 104 < min_stick_base && max_cols < n {
                    max_cols += 1;
                    rows = (n + max_cols - 1) / max_cols;
                    columns = (n + rows - 1) / rows;
                    step = ((span - gap) / (columns + 2)).clamp(48, 124);
                }
                while columns > 1 {
                    let pitch = step.min(118);
                    let right_limit = end - 8 - 2 * pitch;
                    if x + columns * step <= right_limit {
                        break;
                    }
                    columns -= 1;
                    rows = (n + columns - 1) / columns;
                    step = ((span - gap) / (columns + 2)).clamp(48, 124);
                }
                if rows > 1 {
                    row_pitch = ((floor - 108 - min_stick_base) / (rows - 1)).clamp(48, 104);
                }
            }
            layout.key_size = (step - 8).clamp(1, 96);
            let y = floor - 54 - (rows - 1).max(0) * row_pitch;
            if rows > 1 {
                layout.bottom.y -= (rows - 1) * row_pitch;
                layout.bottom.h += (rows - 1) * row_pitch;
                stick_base = layout.bottom.y;
            }
            (step, columns.max(1), x + step / 2, y)
        };
        let count = if floating { 0 } else { count };
        for (i, &id) in prefs.shortcuts[..count].iter().enumerate() {
            let (col, row) = (i as i32 % columns, i as i32 / columns);
            let h = if side { step } else { row_pitch.max(72) };
            layout.add(
                id,
                Rect::centered(
                    (
                        sx + col * step,
                        sy + row * if side { step } else { row_pitch },
                    ),
                    step,
                    h,
                ),
            );
        }
        if !side {
            let pitch = step.min(118);
            let h = if floating { pitch } else { 104 };
            let y = if floating {
                float_floor - (h + 1) / 2
            } else {
                floor - 54
            };
            for (i, id) in [SETTINGS, CYCLE].into_iter().enumerate() {
                layout.add(
                    id,
                    Rect::centered((end - 8 - pitch / 2 - pitch * i as i32, y), pitch, h),
                );
            }
        }
        // Scale the left thumb cluster and HOME/EVENT when the remaining span is
        // shorter than the designed 356 + 102 footprint.
        let remain = (end - stick_left).max(1);
        let thumb = (remain - nav_width).max(120);
        let sx_scale = ((thumb * 256) / 356).clamp(1, 256);
        let vert_room = (stick_base - top).max(1);
        let sy_design = if prefs.stick { 425 } else { 280 };
        let sy_scale = ((vert_room * 256) / sy_design).clamp(1, 256);
        let scale = |v: i32, s: i32| (v * s + 128) / 256;

        if sidebar == 0 {
            let nav_base = if floating {
                float_floor - step
            } else {
                stick_base
            };
            for (i, id) in [HOME, EVENT].into_iter().enumerate() {
                let w = scale(98, sx_scale).max(72);
                let h = scale(124, sy_scale).max(72);
                layout.add(
                    id,
                    Rect::centered(
                        (
                            end - scale(53, sx_scale).max(36),
                            nav_base - scale(218, sy_scale) + i as i32 * scale(132, sy_scale),
                        ),
                        w,
                        h,
                    ),
                );
            }
        }
        if prefs.stick {
            let (x, y) = (
                stick_left + scale(142, sx_scale),
                stick_base - scale(164, sy_scale),
            );
            let radius = scale(STICK_RADIUS, sx_scale.min(sy_scale)).max(72);
            layout.stick = Some(((x, y), radius));
            let size = scale(118, sx_scale.min(sy_scale)).max(72);
            for (id, cx, cy) in [
                (MOVE_ATTACK, x, y - scale(178, sy_scale)),
                (FORCE, x + scale(154, sx_scale), y - scale(89, sy_scale)),
                (CANCEL, x + scale(154, sx_scale), y + scale(89, sy_scale)),
            ] {
                layout.add(id, Rect::centered((cx, cy), size, size));
            }
            // The grip keeps its touch target even when the wheel has to shrink.
            layout.handle_dx = (radius - 8).min(x - stick_left - HANDLE_RADIUS);
            let min_x = stick_left + layout.handle_dx + HANDLE_RADIUS;
            let min_y = top + scale(178, sy_scale) + size / 2;
            let right = end - nav_width - scale(154, sx_scale) - (size + 1) / 2;
            let (right, bottom) = if let Some(bar) = layout.floating {
                (
                    right.min(bar.right - (step + 1) / 2),
                    stick_base - FLOAT_OFFSET,
                )
            } else {
                (right, stick_base - scale(89, sy_scale) - (size + 1) / 2)
            };
            layout.travel = Rect {
                x: min_x,
                y: min_y,
                w: (right - min_x).max(0),
                h: (bottom - min_y).max(0),
            };
            if let Some([u, v]) = prefs.stick_position {
                let coord = |t: u16, extent| (i32::from(t) * extent + 32767) / 65535;
                layout.move_stick((
                    min_x + coord(u, layout.travel.w),
                    min_y + coord(v, layout.travel.h),
                ));
            } else if floating {
                layout.move_stick((x, y));
            }
        } else {
            // Derive all three hit boxes from one integer pitch so their
            // edges remain adjacent even when the available width is odd.
            let w = ((thumb - 16) / 3).clamp(72, 112);
            for id in MOVE_ATTACK..=CANCEL {
                let h = scale(126, sy_scale).max(72);
                layout.add(
                    id,
                    Rect::centered(
                        (
                            stick_left + 16 + w / 2 + i32::from(id) * w,
                            stick_base - scale(74, sy_scale),
                        ),
                        w,
                        h,
                    ),
                );
            }
        }
        layout
    }

    fn with_overlay(
        mut self,
        width: i32,
        left: i32,
        top: i32,
        right: i32,
        floor: i32,
        editing: bool,
    ) -> Self {
        let avail_h = (floor - top - 24).max(320);
        let h = 664.min(avail_h);
        let w = 920.min((width - left - right - 36).max(280));
        let r = Rect::centered(((width + left - right) / 2, (floor + top) / 2), w, h);
        // Keep relative control placement when the panel has to shrink vertically.
        let y = |design: i32| r.y + (design * h + 332) / 664;
        self.panel = Some(r);
        if editing {
            let rows = 2;
            let row_h = ((h - 256 - 120) / rows).clamp(72, 128);
            for i in 0..MAX_SHORTCUTS as i32 {
                let step = (w - 72) / 8;
                self.add(
                    EDIT_OFFSET + TEAM_FIRST + i as u8,
                    Rect::centered(
                        (
                            r.x + 36 + step / 2 + (i % 8) * step,
                            y(256) + (i / 8) * row_h,
                        ),
                        (step - 6).max(48),
                        (row_h - 12).clamp(64, 116),
                    ),
                );
            }
        } else {
            let row = (y(528) - y(122)) / 4;
            for (i, id) in [STICK, LESS_TRANSPARENT, DOCK, EDIT]
                .into_iter()
                .enumerate()
            {
                let mut rect = Rect {
                    x: r.x + 50,
                    y: y(122) + i as i32 * row,
                    w: w - 100,
                    h: row - 10,
                };
                if id == LESS_TRANSPARENT {
                    let edge = rect.x + rect.w;
                    rect.x = edge - 286;
                    rect.w = 88;
                    self.add(
                        MORE_TRANSPARENT,
                        Rect {
                            x: edge - rect.w,
                            ..rect
                        },
                    );
                }
                self.add(id, rect);
            }
        }
        let ids: &[u8] = if editing {
            &[EDIT, CLOSE]
        } else {
            &[RESET, MENU, CLOSE]
        };
        let step = (w - 84) / ids.len() as i32;
        for (i, &id) in ids.iter().enumerate() {
            self.add(
                id,
                Rect {
                    x: r.x + 50 + i as i32 * step,
                    y: y(528).min(r.y + h - 100),
                    w: (step - 16).max(64),
                    h: 88.min(h / 7).max(64),
                },
            );
        }
        self
    }

    fn add(&mut self, id: u8, rect: Rect) {
        self.keys[self.count] = Key { id, rect };
        self.count += 1;
    }

    pub(super) fn hit(&self, x: i32, y: i32) -> Option<Zone> {
        for Key { id, rect } in &self.keys[..self.count] {
            if rect.contains(x, y) {
                return Some(if *id <= CANCEL {
                    Zone::Modifier(*id)
                } else {
                    Zone::Button(*id)
                });
            }
        }
        if let Some(panel) = self.panel {
            return Some(if panel.contains(x, y) {
                Zone::Ignore
            } else {
                Zone::Button(CLOSE)
            });
        }
        if let Some((hx, hy)) = self.handle()
            && (x - hx).pow(2) + (y - hy).pow(2) <= HANDLE_RADIUS.pow(2)
        {
            return Some(Zone::StickHandle);
        }
        if let Some(((sx, sy), r)) = self.stick
            && (x - sx).pow(2) + (y - sy).pow(2) <= (r + 12).pow(2)
        {
            return Some(Zone::Stick((sx, sy), r));
        }
        (self.bottom.contains(x, y) || self.dock.contains(x, y)).then_some(Zone::Ignore)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{COMBAT, TEAM_FIRST};
    use super::*;

    fn prefs(stick: bool, dock: u8, count: usize) -> Prefs {
        Prefs {
            stick,
            dock,
            count,
            shortcuts: std::array::from_fn(|i| TEAM_FIRST + i as u8),
            ..Prefs::default()
        }
    }

    fn assert_disjoint_and_safe(layout: &Layout, width: i32, sidebar: i32, safe: [i32; 4]) {
        let [left, top, right, bottom] = safe;
        let (left, bottom) = if layout.panel.is_some() || layout.floating.is_some() {
            (left, bottom)
        } else {
            (0, 0)
        };
        let end = width - sidebar.max(right);
        for (i, key) in layout.keys[..layout.count].iter().enumerate() {
            let r = key.rect;
            for other in &layout.keys[..i] {
                let q = other.rect;
                assert!(
                    r.x + r.w <= q.x || q.x + q.w <= r.x || r.y + r.h <= q.y || q.y + q.h <= r.y,
                    "overlapping buttons {} and {} at {:?} vs {:?} (w={width} sb={sidebar} safe={safe:?})",
                    key.id,
                    other.id,
                    r,
                    q
                );
            }
            let (x, y) = r.center();
            let expected = if key.id <= CANCEL {
                Zone::Modifier(key.id)
            } else {
                Zone::Button(key.id)
            };
            assert_eq!(layout.hit(x, y), Some(expected), "id {}", key.id);
            if layout.panel.is_some() {
                assert!(r.x >= left && r.x + r.w <= width - right);
                assert!(r.y >= top && r.y + r.h <= HEIGHT - bottom);
            } else {
                assert!(
                    r.x >= left && r.x + r.w <= end && r.y >= top && r.y + r.h <= HEIGHT - bottom,
                    "id {} {:?} outside usable {:?}..{:?} x {:?}..{:?}",
                    key.id,
                    r,
                    left,
                    end,
                    top,
                    HEIGHT - bottom
                );
            }
        }
        if let Some(((x, y), r)) = layout.stick {
            assert_eq!(layout.hit(x, y), Some(Zone::Stick((x, y), r)));
            assert!(x - r >= left && x + r <= end);
            assert!(y - r >= top && y + r <= HEIGHT - bottom);
        }
    }

    #[test]
    fn controls_keep_their_own_hit_targets_across_docks() {
        for (width, sidebar, safe) in [
            (1280, 352, [0, 0, 0, 0]),
            (1280, 352, [110, 0, 110, 50]),
            (1280, 446, [110, 0, 110, 50]),
            (1280, 488, [152, 0, 152, 55]),
            (2076, 340, [132, 0, 132, 48]),
            (2076, 0, [132, 0, 132, 48]),
        ] {
            for dock in 0..=2 {
                for stick in [false, true] {
                    for count in [0, 1, 8, 13, 16] {
                        let layout = Layout::new(
                            width,
                            sidebar,
                            safe,
                            &prefs(stick, dock, count),
                            false,
                            false,
                            true,
                        );
                        assert_eq!(layout.stick.is_some(), stick);
                        assert_disjoint_and_safe(&layout, width, sidebar, safe);
                        assert_eq!(layout.bottom.h > 0, dock == 0);
                        assert_eq!(layout.dock.w > 0, dock == 1);
                        assert_eq!(layout.bottom.y + layout.bottom.h, HEIGHT);
                        if dock != 0 {
                            assert_eq!(layout.hit(width / 2, HEIGHT - 1), None);
                        }
                        if dock == 1 {
                            assert!(
                                layout.keys[..layout.count]
                                    .iter()
                                    .filter(|k| k.id == CYCLE || k.id == SETTINGS)
                                    .all(|k| k.rect.x + k.rect.w <= layout.dock.w)
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn landscape_rotation_protects_the_sensor_edge_without_a_bottom_gutter() {
        for safe @ [left, _, right, _] in [[152, 0, 76, 48], [0, 0, 152, 48]] {
            for dock in 0..=2 {
                for sidebar in [0, 400 + right] {
                    let layout = Layout::new(
                        2076,
                        sidebar,
                        safe,
                        &prefs(true, dock, 8),
                        false,
                        false,
                        true,
                    );
                    assert_disjoint_and_safe(&layout, 2076, sidebar, safe);
                    assert_eq!(layout.bottom.h, if dock == 0 { 108 } else { 0 });
                    assert_eq!(layout.bottom.y + layout.bottom.h, HEIGHT);
                    for k in &layout.keys[..layout.count] {
                        let r = k.rect;
                        if r.y < 640 && r.y + r.h > 320 {
                            assert!(r.x >= left && r.x + r.w <= 2076 - right);
                        }
                    }
                    let ((x, _), radius) = layout.stick.unwrap();
                    assert!(x - radius >= left);
                }
            }
        }
    }

    #[test]
    fn short_narrow_landscape_keeps_hits_inside_safe_area_for_every_dock() {
        // Canvas stays at the 1280 floor while landscape side insets + sidebar
        // leave a short playable span — the geometry that previously overlapped
        // FORCE/CANCEL with HOME or pushed the floating stick above y=0.
        for (width, inset, bottom, top) in [
            (1280, 180, 60, 0),
            (1280, 200, 70, 0),
            (1280, 240, 80, 0),
            (1280, 152, 55, 40),
            (1280, 24, 19, 42),
            (1280, 220, 70, 80),
        ] {
            let safe = [inset, top, inset, bottom];
            let sidebar = 336 + inset;
            for dock in 0..=2 {
                for stick in [false, true] {
                    for count in [0, 8, 16] {
                        for expanded in [false, true] {
                            if dock != 2 && !expanded {
                                continue;
                            }
                            let layout = Layout::new(
                                width,
                                sidebar,
                                safe,
                                &prefs(stick, dock, count),
                                false,
                                false,
                                expanded,
                            );
                            assert_disjoint_and_safe(&layout, width, sidebar, safe);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn drag_keeps_the_handle_and_orders_in_reach_and_round_trips() {
        for (width, safe) in [
            (1280, [240, 0, 240, 80]),
            (2081, [152, 0, 76, 48]),
            (2081, [0, 0, 152, 48]),
            (1280, [0; 4]),
        ] {
            for dock in 0..=2 {
                for sidebar in [0, 400 + safe[2]] {
                    let mut p = prefs(true, dock, 16);
                    let mut l = Layout::new(width, sidebar, safe, &p, false, false, true);
                    for pos in [(0, 0), (0, 1000), (width, 0), (width, 1000), (601, 475)] {
                        l.move_stick(pos);
                        let (x, y) = l.handle().unwrap();
                        assert!(x - HANDLE_RADIUS >= safe[0].max(l.dock.w));
                        assert_eq!(l.hit(x, y), Some(Zone::StickHandle));
                        assert_disjoint_and_safe(&l, width, sidebar, safe);
                        p.stick_position = l.stick_position();
                        let restored = Layout::new(width, sidebar, safe, &p, false, false, true);
                        assert_eq!(restored.stick, l.stick);
                    }
                }
            }
        }
    }

    #[test]
    fn dragging_the_stick_moves_the_floating_bar_but_not_the_fixed_keys() {
        let mut p = prefs(true, 2, 8);
        let layout = |prefs: &Prefs, open| {
            Layout::new(2076, 0, [132, 0, 132, 48], prefs, false, false, open)
        };
        let before = layout(&p, true);
        let mut moved = before;
        let ((x, y), _) = before.stick.unwrap();
        moved.move_stick((x + 250, y - 120));
        for key in &before.keys[..before.count] {
            let (u, v) = key.rect.center();
            let target = match key.id {
                SETTINGS | CYCLE | HOME | EVENT => (u, v),
                _ => (u + 250, v - 120),
            };
            assert_eq!(
                moved.hit(target.0, target.1),
                before.hit(u, v),
                "key {}",
                key.id
            );
        }
        p.stick_position = moved.stick_position();
        let closed = layout(&p, false);
        assert_eq!(closed.stick, moved.stick);
        for key in &moved.keys[..moved.count] {
            let (u, v) = key.rect.center();
            if (TEAM_FIRST..=COMBAT).contains(&key.id) {
                assert_eq!(closed.hit(u, v), None);
            } else {
                assert_eq!(closed.hit(u, v), moved.hit(u, v));
            }
        }
    }

    #[test]
    fn floating_toggle_stays_below_the_stick_while_shortcuts_wrap_at_the_edges() {
        for (width, sidebar, safe) in [
            (1280, 640, [240, 30, 240, 80]),
            (1280, 0, [152, 40, 152, 55]),
            (2076, 532, [132, 0, 132, 48]),
        ] {
            for count in [0, 1, 8, 16] {
                let p = prefs(true, 2, count);
                let mut l = Layout::new(width, sidebar, safe, &p, false, false, true);
                for x in (0..=width).step_by(31) {
                    l.move_stick((x, HEIGHT));
                    assert_disjoint_and_safe(&l, width, sidebar, safe);
                    let ((cx, cy), radius) = l.stick.unwrap();
                    let toggle = l.keys[..l.count]
                        .iter()
                        .find(|k| k.id == FLOAT)
                        .unwrap()
                        .rect;
                    assert_eq!(toggle.center().0, cx);
                    assert!(toggle.y > cy + radius);
                    for key in &l.keys[..l.count] {
                        if (TEAM_FIRST..=COMBAT).contains(&key.id) {
                            assert!(key.rect.y >= toggle.y);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn collapsed_floating_bar_retains_the_toggle_and_modifiers() {
        let prefs = prefs(true, 2, 8);
        let layout = |open| Layout::new(2076, 340, [132, 0, 132, 48], &prefs, false, false, open);
        let closed = layout(false);
        let open = layout(true);
        let anchor = closed.keys[..closed.count]
            .iter()
            .find(|k| k.id == FLOAT)
            .unwrap()
            .rect
            .center();
        assert_eq!(open.hit(anchor.0, anchor.1), Some(Zone::Button(FLOAT)));
        for &key in &open.keys[..open.count] {
            if (TEAM_FIRST..=COMBAT).contains(&key.id) {
                let (x, y) = key.rect.center();
                assert_eq!(closed.hit(x, y), None);
            }
        }
        assert!(closed.keys[..closed.count].iter().any(|k| k.id == FORCE));
    }

    #[test]
    fn editor_blocks_field_input_and_keeps_each_shortcut_addressable() {
        let prefs = Prefs::default();
        let layout = Layout::new(2076, 340, [132, 0, 132, 48], &prefs, true, true, false);
        for key in &layout.keys[..layout.count] {
            let (x, y) = key.rect.center();
            assert_eq!(layout.hit(x, y), Some(Zone::Button(key.id)));
        }
        assert_eq!(layout.hit(0, 0), Some(Zone::Button(CLOSE)));
        let panel = layout.panel.unwrap();
        assert_eq!(layout.hit(panel.x + 2, panel.y + 1), Some(Zone::Ignore));
    }

    #[test]
    fn settings_and_shortcut_editor_stay_addressable_on_narrow_landscape() {
        for (width, inset, bottom, top) in [
            (1280, 152, 55, 0),
            (1280, 200, 70, 0),
            (1280, 240, 80, 0),
            (1280, 110, 50, 42),
            (1280, 152, 55, 120),
            (1280, 180, 150, 150),
        ] {
            let safe = [inset, top, inset, bottom];
            // Overlay ignores dock mode, but still exercise each stored preference.
            for dock in 0..=2 {
                for editing in [false, true] {
                    let layout = Layout::new(
                        width,
                        336 + inset,
                        safe,
                        &prefs(true, dock, 8),
                        true,
                        editing,
                        false,
                    );
                    assert!(layout.panel.is_some());
                    assert_disjoint_and_safe(&layout, width, 336 + inset, safe);
                    if editing {
                        assert_eq!(
                            layout.keys[..layout.count]
                                .iter()
                                .filter(|k| k.id >= EDIT_OFFSET)
                                .count(),
                            MAX_SHORTCUTS
                        );
                    } else {
                        for id in [STICK, DOCK, EDIT, RESET, MENU, CLOSE] {
                            assert!(
                                layout.keys[..layout.count].iter().any(|k| k.id == id),
                                "missing {id} on safe={safe:?}"
                            );
                        }
                    }
                    assert_eq!(layout.hit(0, 0), Some(Zone::Button(CLOSE)));
                }
            }
        }
    }
}
