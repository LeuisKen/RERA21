//! Selected-unit Move / Attack target lines on the native battlefield.
//!
//! Wall-clock visibility window; geometry tracks interpolated poses and camera
//! without restarting the timer. Parent `game` wires `mod target_lines`.
//!
//! After a successful explicit Move, destinations are remembered by stable id so
//! the last adjacent stride can still paint while the sim has already gone Idle
//! but the footpoint is still interpolating. Each successful Move also bumps the
//! show window so rapid destination changes (including re-clicks of the same
//! cell) refresh green lines without waiting for a selection change.

use crate::canvas::Canvas;
use crate::motion::Pose;
use crate::terrain::Terrain;
use rera21_match::battle::{BattleSession, OrderTarget, UnitDto};
use std::time::{Duration, Instant};

const VIEW_W: i32 = 1112;
const VIEW_H: i32 = 960;
const ORIGIN_X: i32 = 556;
const ORIGIN_Y: i32 = 480;
/// Endpoint marker edge length in screen pixels (centered on the footpoint).
const HEAD: i32 = 3;
/// Wall-clock show window after selection or active-order config changes.
const SHOW_MS: u64 = 1000;
const MOVE_COLOR: [u8; 4] = [0, 170, 0, 255];
const ATTACK_COLOR: [u8; 4] = [173, 0, 0, 255];

#[derive(Clone, Copy, Debug)]
struct Seg {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    attack: bool,
}

/// Battlefield slices needed to project one frame of target lines.
///
/// Assembled by the parent `game` module so `draw` stays under the arg limit.
pub(super) struct DrawView<'a> {
    pub(super) land: &'a Terrain,
    pub(super) cam: (i32, i32),
    pub(super) poses: &'a [Pose],
    pub(super) units: &'a [UnitDto],
    pub(super) session: &'a BattleSession,
    pub(super) match_over: bool,
}

/// Per-frame overlay of active player Move / Attack orders for the selection.
#[derive(Default)]
pub(super) struct TargetLines {
    show_start: Option<Instant>,
    selection: Vec<u32>,
    orders: Vec<(u32, OrderTarget)>,
    /// Explicit Move cells recorded after a successful `Request::Move`, keyed by id.
    confirmed: Vec<(u32, i32, i32)>,
    /// Set by [`Self::remember_moves`]; next draw restarts the wall-clock window.
    bump: bool,
    /// Reused segment list for the current frame (avoids per-frame alloc).
    scratch: Vec<Seg>,
    /// Reused order snapshot while comparing against [`Self::orders`].
    next_orders: Vec<(u32, OrderTarget)>,
    /// Reused sorted-id scratch for prune / batch clear (selected is not sorted).
    id_scratch: Vec<u32>,
}

impl TargetLines {
    /// Record real `player_order_target` Move cells right after a successful Move.
    ///
    /// Does not guess the click cell. Units that did not receive a Move are dropped.
    /// Marks [`Self::bump`] when any Move cell is stored so the next draw restarts
    /// the show window even if the resolved target cell is unchanged.
    pub(super) fn remember_moves(&mut self, session: &BattleSession, ids: &[u32]) {
        let mut stored = false;
        for &id in ids {
            match session.player_order_target(id) {
                Some(OrderTarget::Move { x, y }) => {
                    upsert_confirmed(&mut self.confirmed, id, x, y);
                    stored = true;
                }
                _ => remove_confirmed(&mut self.confirmed, id),
            }
        }
        if stored {
            self.bump = true;
        }
    }

    /// Drop remembered Move cells (Stop / Guard / Attack / AttackMove / replace).
    pub(super) fn clear_confirmed(&mut self, ids: &[u32]) {
        match ids {
            [] => {}
            [id] => remove_confirmed(&mut self.confirmed, *id),
            _ => {
                // One retain pass: avoid N× remove shifts on a sorted confirmed vec.
                let mut kill = std::mem::take(&mut self.id_scratch);
                kill.clear();
                kill.extend_from_slice(ids);
                kill.sort_unstable();
                self.confirmed
                    .retain(|(id, _, _)| kill.binary_search(id).is_err());
                self.id_scratch = kill;
            }
        }
    }

    /// A newly confirmed move must be visible before a multi-tick batch
    /// can finish it. The first draw consumes this edge, even on a re-click.
    pub(super) fn awaiting_move_frame(&self) -> bool {
        self.bump && !self.confirmed.is_empty()
    }

    /// Paint active target lines for `selected` using the real UI clock.
    pub(super) fn draw(&mut self, c: &mut Canvas, view: DrawView<'_>, selected: &[u32]) {
        self.draw_at(c, view, selected, Instant::now());
    }

    fn draw_at(&mut self, c: &mut Canvas, view: DrawView<'_>, selected: &[u32], now: Instant) {
        self.scratch.clear();
        self.next_orders.clear();

        if view.match_over {
            self.confirmed.clear();
        } else {
            // Deselect / death: keep the map keyed only by currently selected living ids.
            let mut sorted = std::mem::take(&mut self.id_scratch);
            sorted.clear();
            sorted.extend_from_slice(selected);
            sorted.sort_unstable();
            prune_confirmed(&mut self.confirmed, &sorted, view.units);
            self.id_scratch = sorted;
        }

        for &id in selected {
            let Some(order) = resolve_order(&mut self.confirmed, &view, id) else {
                continue;
            };
            let Some((x0, y0)) = pose_xy(view.poses, id) else {
                // Selection / unit no longer posed → drop immediately.
                continue;
            };
            let (x1, y1, attack) = match order {
                OrderTarget::Move { x, y } => {
                    let lift = view.session.deck_elevation(id, x, y);
                    let world = view.land.world_lifted(x, y, lift);
                    let (sx, sy) = world_to_screen(view.cam, world);
                    (sx, sy, false)
                }
                OrderTarget::Attack { target } => {
                    let Some((tx, ty)) = pose_xy(view.poses, target) else {
                        // Shrouded / missing / dead target pose → drop immediately.
                        continue;
                    };
                    (tx, ty, true)
                }
            };
            self.next_orders.push((id, order));
            self.scratch.push(Seg {
                x0,
                y0,
                x1,
                y1,
                attack,
            });
        }

        // Stable id order so multi-select compare is independent of click order.
        self.next_orders.sort_unstable_by_key(|(id, _)| *id);

        let force = std::mem::take(&mut self.bump);
        sync_timer(
            &mut self.show_start,
            &mut self.selection,
            &mut self.orders,
            selected,
            &self.next_orders,
            now,
            force,
        );

        if !is_showing(self.show_start, now) {
            if self.show_start.is_some() {
                self.show_start = None;
            }
            return;
        }

        for seg in &self.scratch {
            let color = if seg.attack { ATTACK_COLOR } else { MOVE_COLOR };
            paint_segment(c, seg.x0, seg.y0, seg.x1, seg.y1, color);
        }
    }
}

/// Prefer the live visible order; otherwise trailing last-step Move only.
fn resolve_order(
    confirmed: &mut Vec<(u32, i32, i32)>,
    view: &DrawView<'_>,
    id: u32,
) -> Option<OrderTarget> {
    if let Some(order) = view.session.player_order_target(id) {
        return Some(order);
    }
    if view.match_over {
        return None;
    }
    let (dx, dy) = confirmed_xy(confirmed, id)?;
    let unit = unit_by_id(view.units, id)?;
    if !trailing_last_step(unit, dx, dy, view) {
        remove_confirmed(confirmed, id);
        return None;
    }
    Some(OrderTarget::Move { x: dx, y: dy })
}

/// Player-owned and living — mind-controlled / dead units must not keep a trail.
fn trailing_owner_ok(unit: &UnitDto) -> bool {
    unit.side == 0 && unit.hp > 0
}

/// Explicit Move memory may paint only while the unit sits on the stored cell,
/// still has stride, and the footpoint has not finished walking there.
fn trailing_last_step(
    unit: &UnitDto,
    dest_x: i32,
    dest_y: i32,
    view: &DrawView<'_>,
) -> bool {
    if !trailing_owner_ok(unit) {
        return false;
    }
    let Some((px, py)) = pose_xy(view.poses, unit.id) else {
        return false;
    };
    let lift = view.session.deck_elevation(unit.id, dest_x, dest_y);
    let world = view.land.world_lifted(dest_x, dest_y, lift);
    let dest_screen = world_to_screen(view.cam, world);
    trailing_pose_lag(
        unit.hp,
        unit.stride,
        (unit.x, unit.y),
        (dest_x, dest_y),
        (px, py),
        dest_screen,
    )
}

/// Pure last-step gate: living, on stored dest, stride live, pose still lagging.
fn trailing_pose_lag(
    hp: i32,
    stride: u16,
    unit_xy: (i32, i32),
    dest_xy: (i32, i32),
    pose: (i32, i32),
    dest_screen: (i32, i32),
) -> bool {
    hp > 0 && stride > 0 && unit_xy == dest_xy && pose != dest_screen
}

fn sync_timer(
    show_start: &mut Option<Instant>,
    prev_selection: &mut Vec<u32>,
    prev_orders: &mut Vec<(u32, OrderTarget)>,
    selected: &[u32],
    orders: &[(u32, OrderTarget)],
    now: Instant,
    force: bool,
) {
    let selection_changed = prev_selection.as_slice() != selected;
    if selection_changed {
        prev_selection.clear();
        prev_selection.extend_from_slice(selected);
        prev_orders.clear();
        prev_orders.extend_from_slice(orders);
        *show_start = if orders.is_empty() { None } else { Some(now) };
        return;
    }

    if force {
        prev_orders.clear();
        prev_orders.extend_from_slice(orders);
        *show_start = if orders.is_empty() { None } else { Some(now) };
        return;
    }

    if prev_orders.as_slice() == orders {
        return;
    }

    // Same selection: restart only when a new or replaced valid target appears.
    // Both slices are id-sorted; binary search instead of linear find.
    let has_new_or_changed = orders.iter().any(|(id, order)| {
        match prev_orders.binary_search_by_key(id, |(pid, _)| *pid) {
            Ok(i) => prev_orders[i].1 != *order,
            Err(_) => true,
        }
    });

    prev_orders.clear();
    prev_orders.extend_from_slice(orders);
    if orders.is_empty() {
        *show_start = None;
    } else if has_new_or_changed {
        *show_start = Some(now);
    }
    // Pure reductions keep the existing window for remaining unchanged targets.
}

fn is_showing(show_start: Option<Instant>, now: Instant) -> bool {
    match show_start {
        Some(start) => now.saturating_duration_since(start) < Duration::from_millis(SHOW_MS),
        None => false,
    }
}

fn upsert_confirmed(confirmed: &mut Vec<(u32, i32, i32)>, id: u32, x: i32, y: i32) {
    match confirmed.binary_search_by_key(&id, |e| e.0) {
        Ok(i) => confirmed[i] = (id, x, y),
        Err(i) => confirmed.insert(i, (id, x, y)),
    }
}

fn remove_confirmed(confirmed: &mut Vec<(u32, i32, i32)>, id: u32) {
    if let Ok(i) = confirmed.binary_search_by_key(&id, |e| e.0) {
        confirmed.remove(i);
    }
}

fn confirmed_xy(confirmed: &[(u32, i32, i32)], id: u32) -> Option<(i32, i32)> {
    let i = confirmed.binary_search_by_key(&id, |e| e.0).ok()?;
    Some((confirmed[i].1, confirmed[i].2))
}

/// `selected_sorted` must be ascending; callers sort into a reused scratch buffer.
fn prune_confirmed(
    confirmed: &mut Vec<(u32, i32, i32)>,
    selected_sorted: &[u32],
    units: &[UnitDto],
) {
    confirmed.retain(|(id, _, _)| {
        selected_sorted.binary_search(id).is_ok()
            && unit_by_id(units, *id).is_some_and(|u| u.hp > 0)
    });
}

/// Units are id-ascending in battle snapshots; binary search.
fn unit_by_id(units: &[UnitDto], id: u32) -> Option<&UnitDto> {
    let i = units.binary_search_by_key(&id, |u| u.id).ok()?;
    Some(&units[i])
}

/// Poses are id-ascending (built from sorted living units); binary search.
fn pose_xy(poses: &[Pose], id: u32) -> Option<(i32, i32)> {
    let i = poses.binary_search_by_key(&id, |p| p.id).ok()?;
    let p = &poses[i];
    Some((p.x, p.y))
}

fn world_to_screen(cam: (i32, i32), world: (i32, i32)) -> (i32, i32) {
    (world.0 - cam.0 + ORIGIN_X, world.1 - cam.1 + ORIGIN_Y)
}

fn paint_segment(c: &mut Canvas, x0: i32, y0: i32, x1: i32, y1: i32, color: [u8; 4]) {
    draw_line(c, x0, y0, x1, y1, color);
    paint_head(c, x0, y0, color);
    paint_head(c, x1, y1, color);
}

fn paint_head(c: &mut Canvas, cx: i32, cy: i32, color: [u8; 4]) {
    let half = HEAD / 2;
    for dy in -half..=half {
        for dx in -half..=half {
            put_field(c, cx + dx, cy + dy, color);
        }
    }
}

fn draw_line(c: &mut Canvas, mut x0: i32, mut y0: i32, x1: i32, y1: i32, color: [u8; 4]) {
    let dx = (x1 - x0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let dy = -(y1 - y0).abs();
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    loop {
        put_field(c, x0, y0, color);
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x0 += sx;
        }
        if e2 <= dx {
            err += dx;
            y0 += sy;
        }
    }
}

fn put_field(c: &mut Canvas, x: i32, y: i32, color: [u8; 4]) {
    if x < 0 || y < 0 || x >= VIEW_W || y >= VIEW_H {
        return;
    }
    if (x as usize) >= c.w || (y as usize) >= c.h {
        return;
    }
    let i = (y as usize * c.w + x as usize) * 4;
    c.pixels[i..i + 4].copy_from_slice(&color);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(c: &Canvas, x: i32, y: i32) -> [u8; 4] {
        if x < 0 || y < 0 || (x as usize) >= c.w || (y as usize) >= c.h {
            return [0, 0, 0, 0];
        }
        let i = (y as usize * c.w + x as usize) * 4;
        [
            c.pixels[i],
            c.pixels[i + 1],
            c.pixels[i + 2],
            c.pixels[i + 3],
        ]
    }

    fn unit(id: u32, x: i32, y: i32, stride: u16) -> UnitDto {
        UnitDto {
            id,
            side: 0,
            kind: 0,
            x,
            y,
            hp: 100,
            type_id: None,
            max_hp: None,
            sight: None,
            sortie: false,
            stride,
            stride_age: 0,
            flash_until: 0,
        }
    }

    #[test]
    fn show_window_is_one_second_wall_clock() {
        assert_eq!(SHOW_MS, 1000);
        let start = Instant::now();
        assert!(is_showing(Some(start), start));
        assert!(is_showing(Some(start), start + Duration::from_millis(999)));
        assert!(!is_showing(
            Some(start),
            start + Duration::from_millis(1000)
        ));
        assert!(!is_showing(None, start));
    }

    #[test]
    fn move_and_attack_colors_match_contract() {
        assert_eq!(MOVE_COLOR, [0, 170, 0, 255]);
        assert_eq!(ATTACK_COLOR, [173, 0, 0, 255]);
    }

    #[test]
    fn segment_paints_thin_line_and_3x3_heads() {
        let mut c = Canvas::new();
        c.clear([0, 0, 0, 255]);
        paint_segment(&mut c, 100, 200, 130, 200, MOVE_COLOR);
        assert_eq!(pixel(&c, 100, 200), MOVE_COLOR);
        assert_eq!(pixel(&c, 130, 200), MOVE_COLOR);
        assert_eq!(pixel(&c, 115, 200), MOVE_COLOR);
        // 3×3 head around the source endpoint.
        assert_eq!(pixel(&c, 99, 199), MOVE_COLOR);
        assert_eq!(pixel(&c, 101, 201), MOVE_COLOR);
        assert_eq!(pixel(&c, 98, 200), [0, 0, 0, 255]);
        assert_eq!(pixel(&c, 100, 198), [0, 0, 0, 255]);
    }

    #[test]
    fn paint_clips_to_battlefield_not_sidebar() {
        let mut c = Canvas::new();
        c.clear([7, 7, 7, 255]);
        // Head centered on the last battlefield column must not touch sidebar.
        paint_head(&mut c, VIEW_W - 1, 40, ATTACK_COLOR);
        assert_eq!(pixel(&c, VIEW_W - 1, 40), ATTACK_COLOR);
        assert_eq!(pixel(&c, VIEW_W - 2, 40), ATTACK_COLOR);
        assert_eq!(pixel(&c, VIEW_W, 40), [7, 7, 7, 255]);
        assert_eq!(pixel(&c, VIEW_W + 10, 40), [7, 7, 7, 255]);

        draw_line(&mut c, VIEW_W - 2, 80, VIEW_W + 20, 80, MOVE_COLOR);
        assert_eq!(pixel(&c, VIEW_W - 2, 80), MOVE_COLOR);
        assert_eq!(pixel(&c, VIEW_W - 1, 80), MOVE_COLOR);
        assert_eq!(pixel(&c, VIEW_W, 80), [7, 7, 7, 255]);
    }

    #[test]
    fn selection_or_order_change_restarts_timer_pose_does_not() {
        let now = Instant::now();
        let mut show = None;
        let mut selection = Vec::new();
        let mut orders = Vec::new();

        let selected = [1u32];
        let active = [(1u32, OrderTarget::Move { x: 4, y: 2 })];
        sync_timer(
            &mut show,
            &mut selection,
            &mut orders,
            &selected,
            &active,
            now,
            false,
        );
        assert_eq!(show, Some(now));

        let later = now + Duration::from_millis(400);
        // Same selection / order snapshot: continuous move / camera must not refresh.
        sync_timer(
            &mut show,
            &mut selection,
            &mut orders,
            &selected,
            &active,
            later,
            false,
        );
        assert_eq!(show, Some(now));
        assert!(is_showing(show, later));

        let moved = [(1u32, OrderTarget::Move { x: 8, y: 2 })];
        let refresh = now + Duration::from_millis(500);
        sync_timer(
            &mut show,
            &mut selection,
            &mut orders,
            &selected,
            &moved,
            refresh,
            false,
        );
        assert_eq!(show, Some(refresh));

        // Target / order lost → clear immediately; do not keep a stale config.
        let cleared = now + Duration::from_millis(600);
        sync_timer(
            &mut show,
            &mut selection,
            &mut orders,
            &selected,
            &[],
            cleared,
            false,
        );
        assert_eq!(show, None);
        assert!(orders.is_empty());

        // Selection cleared while an order was active.
        sync_timer(
            &mut show,
            &mut selection,
            &mut orders,
            &selected,
            &active,
            cleared,
            false,
        );
        assert_eq!(show, Some(cleared));
        sync_timer(
            &mut show,
            &mut selection,
            &mut orders,
            &[],
            &[],
            cleared + Duration::from_millis(10),
            false,
        );
        assert_eq!(show, None);
        assert!(selection.is_empty());
    }

    #[test]
    fn force_bump_restarts_same_destination_window() {
        let now = Instant::now();
        let mut show = None;
        let mut selection = Vec::new();
        let mut orders = Vec::new();
        let selected = [1u32];
        let active = [(1u32, OrderTarget::Move { x: 4, y: 2 })];
        sync_timer(
            &mut show,
            &mut selection,
            &mut orders,
            &selected,
            &active,
            now,
            false,
        );
        assert_eq!(show, Some(now));

        // Same resolved cell after the window expired: without force, stay dark.
        let expired = now + Duration::from_millis(1200);
        sync_timer(
            &mut show,
            &mut selection,
            &mut orders,
            &selected,
            &active,
            expired,
            false,
        );
        assert_eq!(show, Some(now));
        assert!(!is_showing(show, expired));

        // Explicit Move bump (remember_moves) restarts even when the cell matches.
        let bumped = expired + Duration::from_millis(50);
        sync_timer(
            &mut show,
            &mut selection,
            &mut orders,
            &selected,
            &active,
            bumped,
            true,
        );
        assert_eq!(show, Some(bumped));
        assert!(is_showing(show, bumped));
    }

    #[test]
    fn multi_select_order_reduction_does_not_restart_timer() {
        let now = Instant::now();
        let mut show = None;
        let mut selection = Vec::new();
        let mut orders = Vec::new();
        let selected = [1u32, 2, 3];
        let both = [
            (1u32, OrderTarget::Move { x: 4, y: 2 }),
            (2u32, OrderTarget::Attack { target: 9 }),
            (3u32, OrderTarget::Move { x: 8, y: 1 }),
        ];
        sync_timer(
            &mut show,
            &mut selection,
            &mut orders,
            &selected,
            &both,
            now,
            false,
        );
        assert_eq!(show, Some(now));

        // One old target ends; remaining targets unchanged → keep the window.
        let later = now + Duration::from_millis(350);
        let reduced = [
            (1u32, OrderTarget::Move { x: 4, y: 2 }),
            (3u32, OrderTarget::Move { x: 8, y: 1 }),
        ];
        sync_timer(
            &mut show,
            &mut selection,
            &mut orders,
            &selected,
            &reduced,
            later,
            false,
        );
        assert_eq!(show, Some(now));
        assert_eq!(orders, reduced);

        // A genuinely new target still restarts.
        let refreshed = now + Duration::from_millis(400);
        let with_new = [
            (1u32, OrderTarget::Move { x: 4, y: 2 }),
            (3u32, OrderTarget::Move { x: 8, y: 1 }),
            (2u32, OrderTarget::Move { x: 1, y: 1 }),
        ];
        sync_timer(
            &mut show,
            &mut selection,
            &mut orders,
            &selected,
            &with_new,
            refreshed,
            false,
        );
        assert_eq!(show, Some(refreshed));
    }


    #[test]
    fn adjacent_last_step_trails_only_while_stride_and_pose_lag() {
        let dest_screen = (600, 500);
        // Mid-stride footpoint still short of the dest cell.
        assert!(trailing_pose_lag(
            100,
            4,
            (51, 90),
            (51, 90),
            (580, 490),
            dest_screen
        ));
        // Pose caught up → stop trailing even if stride cooldown remains.
        assert!(!trailing_pose_lag(
            100,
            4,
            (51, 90),
            (51, 90),
            dest_screen,
            dest_screen
        ));
        // Stride finished → clear.
        assert!(!trailing_pose_lag(
            100,
            0,
            (51, 90),
            (51, 90),
            (580, 490),
            dest_screen
        ));
        // Not yet on the stored dest cell → not the trailing-last-step case.
        assert!(!trailing_pose_lag(
            100,
            4,
            (50, 89),
            (51, 90),
            (560, 470),
            dest_screen
        ));
        // Dead unit → no trail.
        assert!(!trailing_pose_lag(
            0,
            4,
            (51, 90),
            (51, 90),
            (580, 490),
            dest_screen
        ));
    }

    #[test]
    fn trailing_owner_requires_player_side_and_living() {
        let player = unit(7, 51, 90, 4);
        assert!(trailing_owner_ok(&player));

        let mut dead = unit(7, 51, 90, 4);
        dead.hp = 0;
        assert!(!trailing_owner_ok(&dead));

        // Mind-controlled / non-player: no green trail even while living + lagging.
        let mut controlled = unit(7, 51, 90, 4);
        controlled.side = 1;
        assert!(!trailing_owner_ok(&controlled));
    }

    #[test]
    fn true_stop_clears_confirmed_so_trailing_cannot_revive() {
        let mut lines = TargetLines::default();
        upsert_confirmed(&mut lines.confirmed, 7, 51, 90);
        upsert_confirmed(&mut lines.confirmed, 3, 10, 10);
        assert_eq!(confirmed_xy(&lines.confirmed, 7), Some((51, 90)));

        lines.clear_confirmed(&[7]);
        assert_eq!(confirmed_xy(&lines.confirmed, 7), None);
        assert_eq!(confirmed_xy(&lines.confirmed, 3), Some((10, 10)));
        // Stopped unit keeps stride visually, but without confirmed Move memory
        // resolve_order will not invent a green line from pose lag alone.
        assert!(confirmed_xy(&lines.confirmed, 7).is_none());
    }

    #[test]
    fn clear_confirmed_batch_single_retain() {
        let mut lines = TargetLines::default();
        upsert_confirmed(&mut lines.confirmed, 1, 1, 1);
        upsert_confirmed(&mut lines.confirmed, 2, 2, 2);
        upsert_confirmed(&mut lines.confirmed, 3, 3, 3);
        upsert_confirmed(&mut lines.confirmed, 4, 4, 4);
        // Unsorted multi-id clear: one retain, survivors stay sorted.
        lines.clear_confirmed(&[4, 1, 3]);
        assert_eq!(lines.confirmed, vec![(2, 2, 2)]);
        // Empty / single-id paths still work after a batch clear.
        lines.clear_confirmed(&[]);
        assert_eq!(lines.confirmed, vec![(2, 2, 2)]);
        lines.clear_confirmed(&[2]);
        assert!(lines.confirmed.is_empty());
    }

    #[test]
    fn confirmed_moves_reuse_stable_id_slots_and_sort() {
        let mut confirmed = Vec::new();
        upsert_confirmed(&mut confirmed, 9, 1, 1);
        upsert_confirmed(&mut confirmed, 2, 4, 5);
        upsert_confirmed(&mut confirmed, 9, 8, 8);
        assert_eq!(confirmed, vec![(2, 4, 5), (9, 8, 8)]);
        remove_confirmed(&mut confirmed, 2);
        assert_eq!(confirmed, vec![(9, 8, 8)]);
    }

    #[test]
    fn prune_drops_deselected_and_dead_confirmed() {
        let mut confirmed = vec![(1, 4, 2), (2, 5, 5), (3, 1, 1)];
        let units = [unit(1, 4, 2, 2), unit(2, 5, 5, 0), {
            let mut dead = unit(3, 1, 1, 1);
            dead.hp = 0;
            dead
        }];
        // Callers sort selected into a scratch buffer; do not assume click order.
        let mut selected = [3u32, 1];
        selected.sort_unstable();
        prune_confirmed(&mut confirmed, &selected, &units);
        // 2 deselected, 3 dead → only living selected id 1 remains.
        assert_eq!(confirmed, vec![(1, 4, 2)]);
    }

    #[test]
    fn prune_binary_searches_sorted_selection_not_click_order() {
        let mut confirmed = vec![(2, 0, 0), (5, 1, 1), (9, 2, 2)];
        let units = [unit(2, 0, 0, 1), unit(5, 1, 1, 1), unit(9, 2, 2, 1)];
        // Multi-select click order is descending; sorted scratch is required.
        let mut selected = [9u32, 2];
        selected.sort_unstable();
        assert_eq!(selected, [2, 9]);
        prune_confirmed(&mut confirmed, &selected, &units);
        assert_eq!(confirmed, vec![(2, 0, 0), (9, 2, 2)]);
    }

    #[test]
    fn world_to_screen_matches_battlefield_origin() {
        assert_eq!(world_to_screen((0, 0), (0, 0)), (ORIGIN_X, ORIGIN_Y));
        assert_eq!(world_to_screen((40, -20), (40, -20)), (ORIGIN_X, ORIGIN_Y));
        assert_eq!(
            world_to_screen((0, 0), (30, 15)),
            (ORIGIN_X + 30, ORIGIN_Y + 15)
        );
    }

    #[test]
    fn pose_xy_binary_searches_sorted_sparse_ids() {
        let poses = [
            Pose {
                id: 2,
                x: 10,
                y: 20,
                facing: 0,
                frame: 0,
                flash_q8: 0,
                idle_ticks: 0,
                occupied: false,
            },
            Pose {
                id: 5,
                x: 30,
                y: 40,
                facing: 0,
                frame: 0,
                flash_q8: 0,
                idle_ticks: 0,
                occupied: false,
            },
            Pose {
                id: 9,
                x: 50,
                y: 60,
                facing: 0,
                frame: 0,
                flash_q8: 0,
                idle_ticks: 0,
                occupied: false,
            },
        ];
        assert_eq!(pose_xy(&poses, 5), Some((30, 40)));
        assert_eq!(pose_xy(&poses, 2), Some((10, 20)));
        assert_eq!(pose_xy(&poses, 9), Some((50, 60)));
        assert_eq!(pose_xy(&poses, 1), None);
        assert_eq!(pose_xy(&poses, 7), None);
        assert_eq!(pose_xy(&[], 5), None);
    }

    #[test]
    fn head_size_is_three_by_three() {
        assert_eq!(HEAD, 3);
    }
}
