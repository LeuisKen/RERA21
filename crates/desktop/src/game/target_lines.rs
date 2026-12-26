//! Selected-unit Move / Attack target lines on the native battlefield.
//!
//! Explicit selection and order gestures open a 25-tick window. Rendering
//! samples the latest visible target and interpolated pose without extending it.
//! Accepted moves replace the visible target on the next simulation step.
//! Confirmed Move cells keep the final stride visible during interpolation.

use crate::canvas::Canvas;
use crate::motion::Pose;
use crate::terrain::Terrain;
use rera21_match::battle::{BattleSession, OrderTarget, Request, UnitDto};

const VIEW_W: i32 = 1112;
const VIEW_H: i32 = 960;
const ORIGIN_X: i32 = 556;
const ORIGIN_Y: i32 = 480;
/// Endpoint marker edge length in screen pixels (centered on the footpoint).
const HEAD: i32 = 3;
pub(super) const SHOW_TICKS: u32 = 25;
const MOVE_COLOR: [u8; 4] = [0, 170, 0, 255];
const ATTACK_COLOR: [u8; 4] = [173, 0, 0, 255];

/// Battlefield slices needed to project one frame of target lines.
///
/// Assembled by the parent `game` module so `draw` stays under the arg limit.
pub(super) struct DrawView<'a> {
    pub(super) art: Option<&'a crate::art::Art>,
    pub(super) land: &'a Terrain,
    pub(super) cam: (i32, i32),
    pub(super) poses: &'a [Pose],
    pub(super) units: &'a [UnitDto],
    pub(super) session: &'a BattleSession,
    pub(super) tick: u32,
    pub(super) match_over: bool,
    pub(super) show_action_lines: bool,
}

/// A tick alone cannot distinguish two orders in the same simulation step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct MoveStamp {
    pub(super) tick: u32,
    pub(super) serial: u32,
}

/// On the input tick the previous order still supplies the line. Keep world
/// targets so both ends follow the moving units and camera on every redraw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PendingMove {
    stamp: MoveStamp,
    previous: Option<OrderTarget>,
    // A move releases the previous reservation before its final paint.
    // Keep its world cell, but still require the target's visible pose.
    previous_berth: Option<(i32, i32)>,
    previous_trail: Option<(i32, i32)>,
    previous_unpainted: Option<MoveStamp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ConfirmedMove {
    id: u32,
    cell: (i32, i32),
    /// Retired by the first visible stroke after the input tick.
    pending: Option<PendingMove>,
}

/// Only the remaining display window and the last confirmed destination
/// survive a save. Pointer latency samples and pending strokes belong to the
/// old presentation and cannot be acknowledged in another process.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct SavedLines {
    start: u32,
    destinations: Vec<(u32, i32, i32)>,
}

impl SavedLines {
    pub(super) fn valid(&self, tick: u32) -> bool {
        use rera21_match::battle::MAX_MAP_AXIS;
        let cells = -MAX_MAP_AXIS..=MAX_MAP_AXIS;
        tick.wrapping_sub(self.start) < SHOW_TICKS
            && self.destinations.windows(2).all(|w| w[0].0 < w[1].0)
            && self
                .destinations
                .iter()
                .all(|(_, x, y)| cells.contains(x) && cells.contains(y))
    }

    pub(super) fn into_lines(self) -> TargetLines {
        TargetLines {
            start_tick: Some(self.start),
            confirmed: self
                .destinations
                .into_iter()
                .map(|(id, x, y)| ConfirmedMove {
                    id,
                    cell: (x, y),
                    pending: None,
                })
                .collect(),
            ..TargetLines::default()
        }
    }
}

/// Per-frame overlay of active player Move / Attack orders for the selection.
#[derive(Default)]
pub(super) struct TargetLines {
    start_tick: Option<u32>,
    next_serial: u32,
    /// Explicit Move cells recorded after a successful order, keyed by id.
    confirmed: Vec<ConfirmedMove>,
    /// Reused across dispatches. Rejected orders leave confirmed lines intact.
    before_move: Vec<(u32, PendingMove)>,
    /// Reused sorted-id scratch for prune / batch clear (selected is not sorted).
    id_scratch: Vec<u32>,
}

impl TargetLines {
    pub(super) fn saved(&self, tick: u32) -> Option<SavedLines> {
        let start = self.start_tick.filter(|_| self.active(tick))?;
        Some(SavedLines {
            start,
            destinations: self
                .confirmed
                .iter()
                .map(|m| (m.id, m.cell.0, m.cell.1))
                .collect(),
        })
    }

    fn active(&self, tick: u32) -> bool {
        self.start_tick
            .is_some_and(|start| tick.wrapping_sub(start) < SHOW_TICKS)
    }

    /// Count from the input tick, including it even if the first paint is delayed.
    pub(super) fn restart(&mut self, tick: u32) {
        if !self.active(tick) {
            self.confirmed.clear();
        }
        self.start_tick = Some(tick);
    }

    /// Reissuing an identical order is a new gesture. Simulation steps and
    /// production requests may change targets, but never restart the window.
    pub(super) fn on_dispatch(&mut self, request: &Request, tick: u32) {
        if matches!(
            request,
            Request::Move { .. }
                | Request::Attack { .. }
                | Request::ForceAttack { .. }
                | Request::AttackGround { .. }
                | Request::AttackTerrain { .. }
                | Request::Stop { .. }
                | Request::AttackMove { .. }
                | Request::Guard { .. }
                | Request::Scatter { .. }
                | Request::Deploy { .. }
                | Request::DeploySelected { .. }
                | Request::Gather { .. }
                | Request::Dock { .. }
                | Request::Board { .. }
                | Request::Unload { .. }
                | Request::Capture { .. }
                | Request::Infiltrate { .. }
                | Request::EnterFacility { .. }
                | Request::PlantCharge { .. }
                | Request::DisarmCharge { .. }
                | Request::EngineerRepair { .. }
                | Request::RepairTarget { .. }
                | Request::Demolish { .. }
                | Request::GroupTarget { .. }
                | Request::Garrison { .. }
        ) {
            self.restart(tick);
        }
    }

    /// Snapshot before dispatch mutates the session. Repeated moves within
    /// one tick all share the same prior image; only the last destination wins.
    pub(super) fn prepare_moves(&mut self, session: &BattleSession, ids: &[u32], tick: u32) {
        self.before_move.clear();
        let stamp = MoveStamp {
            tick,
            serial: self.next_serial,
        };
        self.next_serial = self.next_serial.wrapping_add(1);
        let active = self.active(tick);
        for &id in ids {
            let prior = active
                .then(|| confirmed_move(&self.confirmed, id))
                .flatten();
            let pending = prior.and_then(|m| m.pending);
            let old = pending
                .filter(|p| p.stamp.tick == tick)
                .map(|p| PendingMove { stamp, ..p })
                .unwrap_or_else(|| {
                    let previous = active.then(|| session.player_order_target(id)).flatten();
                    let previous_berth = match previous {
                        Some(OrderTarget::Approach { target }) => {
                            session.approach_destination(id, target)
                        }
                        _ => None,
                    };
                    PendingMove {
                        stamp,
                        previous,
                        previous_berth,
                        previous_trail: prior.map(|m| m.cell),
                        previous_unpainted: pending.map(|p| p.stamp),
                    }
                });
            self.before_move.push((id, old));
        }
    }

    /// Record the assigned cells after a successful order, including formations.
    pub(super) fn remember_moves(&mut self, session: &BattleSession) -> Option<MoveStamp> {
        let mut accepted = None;
        for (id, pending) in self.before_move.drain(..) {
            match session.player_order_target(id) {
                Some(OrderTarget::Move { x, y }) => {
                    accepted = Some(pending.stamp);
                    upsert_confirmed(
                        &mut self.confirmed,
                        ConfirmedMove {
                            id,
                            cell: (x, y),
                            pending: Some(pending),
                        },
                    );
                }
                _ => remove_confirmed(&mut self.confirmed, id),
            }
        }
        accepted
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
                    .retain(|m| kill.binary_search(&m.id).is_err());
                self.id_scratch = kill;
            }
        }
    }

    fn begin_frame(&mut self, tick: u32, match_over: bool) -> bool {
        if self.active(tick) && !match_over {
            return true;
        }
        self.start_tick = None;
        self.confirmed.clear();
        false
    }

    /// True only on the first visible paint of a newly accepted move.
    pub(super) fn draw(
        &mut self,
        c: &mut Canvas,
        view: DrawView<'_>,
        selected: &[u32],
        mut first_paint: impl FnMut(MoveStamp),
    ) -> bool {
        if !view.match_over {
            if let Some(art) = view.art {
                for &id in selected {
                    if let Some((x, y, lift)) = view.session.rally_destination(id)
                        && let Ok(i) = view.poses.binary_search_by_key(&id, |p| p.id)
                        && let Some((w, h)) = view.session.structure_size(id)
                        && let Some(unit) = unit_by_id(view.units, id)
                        && let Some(color) = art.group_color(Some(view.session), unit)
                    {
                        let start = crate::input::building_art_center(&view.poses[i], w, h);
                        let end = world_to_screen(view.cam, view.land.world_lifted(x, y, lift));
                        draw_rally(c, start, end, view.tick, color);
                    }
                }
            }
            if view.session.has_psychic_coverage() {
                for pose in view.poses {
                    if let Some([x, y, z]) = view.session.visible_psychic_aim(pose.id) {
                        let world = crate::motion::project_leptons(x.into(), y.into(), z.into());
                        draw_psychic(
                            c,
                            (pose.x, pose.y),
                            world_to_screen(view.cam, world),
                            view.tick,
                        );
                    }
                }
            }
        }
        if !self.begin_frame(view.tick, view.match_over) {
            return false;
        }
        if !self.confirmed.is_empty() {
            self.id_scratch.clear();
            self.id_scratch.extend_from_slice(selected);
            self.id_scratch.sort_unstable();
            prune_confirmed(&mut self.confirmed, &self.id_scratch, view.units, view.tick);
        }

        if !view.show_action_lines {
            return false;
        }
        let mut new_move = false;
        for &id in selected {
            let confirmation = self.confirmed.binary_search_by_key(&id, |m| m.id).ok();
            let saved = confirmation.map(|index| self.confirmed[index]);
            let prior = saved
                .and_then(|m| m.pending)
                .filter(|p| p.stamp.tick == view.tick);
            let order = match prior {
                Some(p) => p.previous.or_else(|| trail(&view, id, p.previous_trail?)),
                None => view
                    .session
                    .player_order_target(id)
                    .or_else(|| trail(&view, id, saved?.cell)),
            };
            let Some(order) = order else {
                if prior.is_none()
                    && let Some((x, y, lift)) = view.session.terrain_attack_endpoint(id)
                    && let Some((x0, y0)) = pose_xy(view.poses, id)
                {
                    let (dx, dy) = turret_anchor(&view, id);
                    let (x0, y0) = (x0 + dx, y0 + dy);
                    let (x1, y1) = world_to_screen(view.cam, view.land.world_lifted(x, y, lift));
                    paint_segment(c, x0, y0, x1, y1, ATTACK_COLOR);
                }
                if prior.is_none() && confirmation.is_some() {
                    remove_confirmed(&mut self.confirmed, id);
                }
                continue;
            };
            let Some((x0, y0)) = pose_xy(view.poses, id) else {
                // Selection / unit no longer posed → drop immediately.
                continue;
            };
            let cell_screen = |x, y| {
                let lift = view.session.deck_elevation(id, x, y);
                world_to_screen(view.cam, view.land.world_lifted(x, y, lift))
            };
            let (x1, y1, color) = match order {
                OrderTarget::Move { x, y } | OrderTarget::AttackGround { x, y } => {
                    let (sx, sy) = cell_screen(x, y);
                    let color = if matches!(order, OrderTarget::AttackGround { .. }) {
                        ATTACK_COLOR
                    } else {
                        MOVE_COLOR
                    };
                    (sx, sy, color)
                }
                OrderTarget::Approach { target }
                | OrderTarget::Attack { target }
                | OrderTarget::Repair { target } => {
                    let Some(pose) = crate::input::pose_by_id(view.poses, target) else {
                        continue;
                    };
                    let berth = match (order, prior) {
                        (OrderTarget::Approach { .. }, Some(p)) => p.previous_berth,
                        (OrderTarget::Approach { .. }, None) => {
                            view.session.approach_destination(id, target)
                        }
                        _ => None,
                    };
                    let (tx, ty) = if let Some((x, y)) = berth {
                        cell_screen(x, y)
                    } else if let Some((w, h)) = view.session.structure_size(target) {
                        crate::input::building_art_center(pose, w, h)
                    } else {
                        (pose.x, pose.y)
                    };
                    let color = if matches!(
                        order,
                        OrderTarget::Attack { .. } | OrderTarget::Repair { .. }
                    ) {
                        ATTACK_COLOR
                    } else {
                        MOVE_COLOR
                    };
                    (tx, ty, color)
                }
            };
            // An attack is traced from the gun, a move from the centre.
            let (dx, dy) = if color == ATTACK_COLOR {
                turret_anchor(&view, id)
            } else {
                (0, 0)
            };
            let painted = paint_segment(c, x0 + dx, y0 + dy, x1, y1, color);
            if !painted || !matches!(order, OrderTarget::Move { .. }) {
                continue;
            }
            let Some(index) = confirmation else {
                continue;
            };
            let pending = &mut self.confirmed[index].pending;
            let Some(p) = pending.as_mut() else {
                continue;
            };
            // Consecutive commands can arrive before the previous move has
            // had a chance to paint. Attribute that stroke to its own input.
            let stamp = if p.stamp.tick == view.tick {
                p.previous_unpainted.take()
            } else {
                pending.take().map(|p| p.stamp)
            };
            if let Some(stamp) = stamp {
                first_paint(stamp);
                new_move = true;
            }
        }
        new_move
    }
}

/// Screen offset from a vehicle's footpoint to the foot of its turret axis.
fn turret_anchor(view: &DrawView<'_>, id: u32) -> (i32, i32) {
    let anchor = || {
        let tid = unit_by_id(view.units, id)?.type_id.as_deref()?;
        let contacts = view.session.vehicle_attitude(id)?.contacts;
        let hull = view.session.render_body_yaw32(id)?;
        view.art?
            .turret_anchor(tid, hull, crate::art::Incline::sample(contacts))
    };
    anchor().unwrap_or_default()
}

fn trail(view: &DrawView<'_>, id: u32, (x, y): (i32, i32)) -> Option<OrderTarget> {
    trailing_last_step(unit_by_id(view.units, id)?, x, y, view)
        .then_some(OrderTarget::Move { x, y })
}

/// Player-owned and living — mind-controlled / dead units must not keep a trail.
fn trailing_owner_ok(unit: &UnitDto) -> bool {
    unit.player_commands() && unit.hp > 0
}

/// Explicit Move memory may paint only while the unit sits on the stored cell,
/// still has stride, and the footpoint has not finished walking there.
fn trailing_last_step(unit: &UnitDto, dest_x: i32, dest_y: i32, view: &DrawView<'_>) -> bool {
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

fn upsert_confirmed(confirmed: &mut Vec<ConfirmedMove>, movement: ConfirmedMove) {
    match confirmed.binary_search_by_key(&movement.id, |m| m.id) {
        Ok(i) => confirmed[i] = movement,
        Err(i) => confirmed.insert(i, movement),
    }
}

fn remove_confirmed(confirmed: &mut Vec<ConfirmedMove>, id: u32) {
    if let Ok(i) = confirmed.binary_search_by_key(&id, |m| m.id) {
        confirmed.remove(i);
    }
}

fn confirmed_move(confirmed: &[ConfirmedMove], id: u32) -> Option<&ConfirmedMove> {
    let i = confirmed.binary_search_by_key(&id, |m| m.id).ok()?;
    Some(&confirmed[i])
}

/// A temporary deselection must not expose a move early on same-tick recall.
fn prune_confirmed(
    confirmed: &mut Vec<ConfirmedMove>,
    selected_sorted: &[u32],
    units: &[UnitDto],
    tick: u32,
) {
    confirmed.retain(|m| {
        (selected_sorted.binary_search(&m.id).is_ok()
            || m.pending.is_some_and(|p| p.stamp.tick == tick))
            && unit_by_id(units, m.id).is_some_and(trailing_owner_ok)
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

pub(super) fn paint_segment(
    c: &mut Canvas,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    color: [u8; 4],
) -> bool {
    let painted = draw_line(c, x0, y0, x1, y1, color);
    painted | paint_head(c, x0, y0, color) | paint_head(c, x1, y1, color)
}

fn paint_head(c: &mut Canvas, cx: i32, cy: i32, color: [u8; 4]) -> bool {
    let mut painted = false;
    let half = HEAD / 2;
    for dy in -half..=half {
        for dx in -half..=half {
            painted |= put_field(c, cx + dx, cy + dy, color);
        }
    }
    painted
}

/// Detection traces are single-pixel marching dashes without command handles.
fn draw_psychic(c: &mut Canvas, start: (i32, i32), end: (i32, i32), tick: u32) {
    if start.0.max(end.0) < 0
        || start.0.min(end.0) >= VIEW_W
        || start.1.max(end.1) < 0
        || start.1.min(end.1) >= VIEW_H
        || start == end
    {
        return;
    }
    // Red holds for half the cycle. The other half fades through white.
    let fade = 8u32.saturating_sub((tick % 32).abs_diff(16));
    let tint = (76 + (255 - 76) * fade / 8) as u8;
    let ink = [255, tint, tint, 255];
    let mut phase = tick.wrapping_neg();
    walk_line(start.0, start.1, end.0, end.1, |x, y| {
        if phase & 7 < 5 {
            put_field(c, x, y, ink);
        }
        phase = phase.wrapping_add(1);
    });
}

fn draw_rally(c: &mut Canvas, start: (i32, i32), end: (i32, i32), tick: u32, color: [u8; 4]) {
    let phase = (i32::MAX.wrapping_sub(tick as i32) % 15) as u32;
    for (row, ink) in [(2, [0, 0, 0, 255]), (1, color), (0, color)] {
        let mut dash = phase;
        walk_line(start.0, start.1 + row, end.0, end.1 + row, |x, y| {
            if dash & 7 < 5 {
                put_field(c, x, y, ink);
            }
            dash = dash.wrapping_add(1);
        });
    }
}

pub(super) fn draw_line(
    c: &mut Canvas,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    color: [u8; 4],
) -> bool {
    let mut painted = false;
    walk_line(x0, y0, x1, y1, |x, y| painted |= put_field(c, x, y, color));
    painted
}

fn walk_line(mut x0: i32, mut y0: i32, x1: i32, y1: i32, mut visit: impl FnMut(i32, i32)) {
    let dx = (x1 - x0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let dy = -(y1 - y0).abs();
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    loop {
        visit(x0, y0);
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

pub(super) fn put_field(c: &mut Canvas, x: i32, y: i32, color: [u8; 4]) -> bool {
    if x < 0 || y < 0 || x >= VIEW_W || y >= VIEW_H {
        return false;
    }
    if (x as usize) >= c.w || (y as usize) >= c.h {
        return false;
    }
    let i = (y as usize * c.w + x as usize) * 4;
    c.pixels[i..i + 4].copy_from_slice(&color);
    true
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
            air_height: 0,
            shared_control: false,
            flash_until: 0,
        }
    }

    #[test]
    fn window_counts_simulation_ticks_including_the_input_tick() {
        let mut lines = TargetLines::default();
        assert!(!lines.begin_frame(40, false));
        lines.restart(40);
        for tick in 40..65 {
            for _ in 0..5 {
                // Pausing or rendering more often consumes no extra ticks.
                assert!(lines.begin_frame(tick, false));
            }
        }
        assert!(!lines.begin_frame(65, false));

        // Late first paint cannot shift the deadline.
        lines.restart(70);
        assert!(!lines.begin_frame(95, false));
    }

    #[test]
    fn tick_wrap_and_match_end_close_the_window() {
        let mut lines = TargetLines::default();
        lines.restart(u32::MAX - 9);
        assert!(lines.begin_frame(14, false));
        assert!(!lines.begin_frame(15, false));
        lines.restart(16);
        assert!(!lines.begin_frame(16, true));
        assert!(!lines.begin_frame(17, false));
    }

    #[test]
    fn restoring_a_live_order_keeps_its_deadline_and_final_stride() {
        let mut lines = TargetLines::default();
        lines.restart(100);
        lines.confirmed.push(ConfirmedMove {
            id: 9,
            cell: (8, 7),
            pending: None,
        });
        let bytes = serde_json::to_vec(&lines.saved(121).unwrap()).unwrap();
        let saved: SavedLines = serde_json::from_slice(&bytes).unwrap();
        assert!(saved.valid(121));
        assert!(!saved.valid(125));
        let mut resumed = saved.into_lines();
        assert_eq!(resumed.confirmed, lines.confirmed);
        assert!(resumed.begin_frame(124, false));
        assert!(!resumed.begin_frame(125, false));
        assert!(lines.saved(125).is_none());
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
    fn detection_dashes_advance_without_handles_or_sidebar_overdraw() {
        let mut c = Canvas::new();
        let bg = [17, 17, 17, 255];
        for tick in [0, 1, u32::MAX] {
            c.clear(bg);
            draw_psychic(&mut c, (1096, 120), (1140, 120), tick);
            for x in 1095..1120 {
                let on = (1096..1112).contains(&x) && (x as u32).wrapping_sub(tick) % 8 < 5;
                assert_eq!(pixel(&c, x, 120) != bg, on);
                assert_eq!(pixel(&c, x, 119), bg);
                assert_eq!(pixel(&c, x, 121), bg);
            }
        }
    }

    #[test]
    fn rally_dashes_move_with_simulation_and_use_the_house_ink() {
        let mut c = Canvas::new();
        let bg = [17, 17, 17, 255];
        for color in [[23, 140, 15, 255], [240, 30, 20, 255]] {
            let mut previous = None;
            for tick in [31, 32, 46] {
                c.clear(bg);
                draw_rally(&mut c, (1096, 120), (1150, 120), tick, color);
                let row = (1096..1112).map(|x| pixel(&c, x, 120)).collect::<Vec<_>>();
                assert_eq!(row.iter().filter(|&&p| p == color).count(), 10);
                for (x, &ink) in (1096..1112).zip(&row) {
                    assert_eq!(pixel(&c, x, 121), ink);
                    assert_eq!(
                        pixel(&c, x, 122),
                        if ink == color { [0, 0, 0, 255] } else { bg }
                    );
                }
                assert_eq!(pixel(&c, 1112, 120), bg);
                if let Some(first) = &previous {
                    assert_eq!(&row == first, tick == 46);
                } else {
                    previous = Some(row);
                }
            }
        }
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
    fn repeated_selection_and_identical_orders_each_get_a_fresh_window() {
        let mut lines = TargetLines::default();
        lines.restart(0);
        lines.restart(20);
        assert!(lines.begin_frame(44, false));
        for order in [
            Request::Move {
                ids: vec![1],
                x: 4,
                y: 2,
            },
            Request::Attack {
                ids: vec![1],
                target: 2,
            },
        ] {
            lines.on_dispatch(&order, 50);
            assert!(lines.begin_frame(50, false));
            lines.on_dispatch(&order, 70);
            assert!(lines.begin_frame(94, false));
            assert!(!lines.begin_frame(95, false));
        }
    }

    #[test]
    fn simulation_and_production_do_not_extend_an_active_window() {
        let mut lines = TargetLines::default();
        lines.restart(5);
        let step = Request::Step {
            ticks: 1,
            selected: vec![1],
        };
        lines.on_dispatch(&step, 22);
        lines.on_dispatch(&Request::Produce { kind: 1 }, 29);
        assert!(!lines.begin_frame(30, false));
        lines.on_dispatch(&step, 31);
        assert!(!lines.begin_frame(31, false));
    }

    struct OverlayTest {
        land: Terrain,
        session: BattleSession,
        lines: TargetLines,
        canvas: Canvas,
        cam: (i32, i32),
        source: (i32, i32),
        painted: Option<MoveStamp>,
    }

    impl OverlayTest {
        fn new() -> Self {
            let mut session = BattleSession::new();
            let start = br#"{
                "op":"start","profileId":"ra2","width":8,"height":6,"blocked":[],
                "units":[
                    {"id":1,"side":0,"kind":0,"x":1,"y":1,"hp":100},
                    {"id":2,"side":1,"kind":1,"x":6,"y":4,"hp":240},
                    {"id":3,"side":0,"kind":2,"x":0,"y":0,"hp":800}
                ]
            }"#;
            assert!(matches!(
                session.handle(start),
                rera21_match::battle::BattleResponse::State { .. }
            ));
            Self {
                land: crate::terrain::test_terrain_with_map(
                    8,
                    6,
                    [0, 0, 8, 6],
                    vec![(1, 1, 0, 0), (4, 2, 0, 0), (2, 4, 0, 0)],
                ),
                session,
                lines: TargetLines::default(),
                canvas: Canvas::new(),
                cam: (0, 0),
                source: (ORIGIN_X, ORIGIN_Y),
                painted: None,
            }
        }

        fn issue(&mut self, tick: u32, x: i32, y: i32) {
            let order = Request::Move { ids: vec![1], x, y };
            self.lines.prepare_moves(&self.session, &[1], tick);
            self.lines.on_dispatch(&order, tick);
            assert!(matches!(
                self.session.dispatch(order),
                rera21_match::battle::BattleResponse::State { .. }
            ));
            assert_eq!(self.lines.remember_moves(&self.session).unwrap().tick, tick);
            assert_eq!(
                self.session.player_order_target(1),
                Some(OrderTarget::Move { x, y })
            );
        }

        fn draw(&mut self, tick: u32, selected: &[u32]) -> bool {
            let poses = [Pose {
                id: 1,
                x: self.source.0 - self.cam.0,
                y: self.source.1 - self.cam.1,
                facing: 0,
                frame: 0,
                flash_q8: 0,
                cell_offset: (0, 0),
                surface: None,
                shadow_drop: 0,
                idle_ticks: 0,
                occupied: false,
            }];
            self.canvas.clear([0, 0, 0, 255]);
            self.painted = None;
            self.lines.draw(
                &mut self.canvas,
                DrawView {
                    art: None,
                    land: &self.land,
                    cam: self.cam,
                    poses: &poses,
                    units: &[unit(1, 1, 1, 0)],
                    session: &self.session,
                    tick,
                    match_over: false,
                    show_action_lines: true,
                },
                selected,
                |stamp| self.painted = Some(stamp),
            )
        }

        fn endpoint(&self, x: i32, y: i32) -> bool {
            let (sx, sy) = world_to_screen(self.cam, self.land.world(x, y));
            pixel(&self.canvas, sx, sy) == MOVE_COLOR
        }
    }

    #[test]
    fn release_is_immediate_but_line_switches_once_after_simulation_advances() {
        let mut t = OverlayTest::new();
        t.issue(0, 4, 2);
        for _ in 0..3 {
            assert!(!t.draw(0, &[1]));
            assert!(!t.endpoint(4, 2));
        }
        let step = Request::Step {
            ticks: 1,
            selected: vec![1],
        };
        let rera21_match::battle::BattleResponse::State { tick, .. } = t.session.dispatch(step)
        else {
            panic!("expected a running battle");
        };
        assert_eq!(tick, 1);
        assert!(t.draw(tick, &[1]));
        assert!(t.endpoint(4, 2));
        assert!(!t.draw(tick, &[1]));

        t.issue(1, 2, 4);
        t.cam = (11, -25);
        t.source = (491, 426);
        assert!(!t.draw(1, &[1]));
        assert!(t.endpoint(4, 2));
        assert!(!t.endpoint(2, 4));
        assert_eq!(pixel(&t.canvas, 480, 451), MOVE_COLOR);
        assert!(t.draw(2, &[1]));
        assert!(!t.endpoint(4, 2));
        assert!(t.endpoint(2, 4));
    }

    #[test]
    fn same_tick_retarget_and_selection_do_not_reveal_intermediate_orders() {
        let mut t = OverlayTest::new();
        t.issue(0, 4, 2);
        assert!(t.draw(1, &[1]));
        t.issue(2, 3, 3);
        t.issue(2, 2, 4);
        t.lines.restart(2);
        assert!(!t.draw(2, &[]));
        assert!(!t.draw(2, &[1]));
        assert!(t.endpoint(4, 2));
        assert!(!t.endpoint(3, 3));
        assert!(!t.endpoint(2, 4));
        assert!(t.draw(3, &[1]));
        assert_eq!(t.painted, Some(MoveStamp { tick: 2, serial: 2 }));
        assert!(t.endpoint(2, 4));
        assert!(!t.endpoint(3, 3));
        assert!(!t.draw(3, &[1]));
    }

    #[test]
    fn consecutive_steps_can_each_paint_a_move_before_the_next_takes_over() {
        let mut t = OverlayTest::new();
        t.issue(0, 4, 2);
        t.issue(1, 2, 4);
        assert!(t.draw(1, &[1]));
        assert_eq!(t.painted, Some(MoveStamp { tick: 0, serial: 0 }));
        assert!(t.endpoint(4, 2));
        assert!(!t.draw(1, &[1]));
        assert_eq!(t.painted, None);
        assert!(t.draw(2, &[1]));
        assert_eq!(t.painted, Some(MoveStamp { tick: 1, serial: 1 }));
        assert!(t.endpoint(2, 4));
    }

    #[test]
    fn expired_targets_stay_hidden_and_clipped_paints_do_not_signal_submission() {
        let mut t = OverlayTest::new();
        t.issue(0, 4, 2);
        assert!(t.draw(1, &[1]));
        t.issue(25, 2, 4);
        assert!(!t.draw(25, &[1]));
        assert!(!t.endpoint(4, 2));
        assert!(!t.endpoint(2, 4));
        t.cam = (1200, 0);
        assert!(!t.draw(26, &[1]));
        t.cam = (0, 0);
        assert!(t.draw(26, &[1]));
        assert!(t.endpoint(2, 4));
        assert!(!t.draw(26, &[1]));
    }

    #[test]
    fn live_destinations_update_pixels_without_restarting_the_window() {
        let mut t = OverlayTest::new();
        t.issue(0, 4, 2);
        assert!(t.draw(1, &[1]));
        // A destination update from the simulation bypasses player dispatch.
        let reroute = Request::Move {
            ids: vec![1],
            x: 2,
            y: 4,
        };
        assert!(matches!(
            t.session.dispatch(reroute),
            rera21_match::battle::BattleResponse::State { .. }
        ));
        assert!(!t.draw(24, &[1]));
        assert!(t.endpoint(2, 4));
        assert!(!t.draw(25, &[1]));
        assert!(!t.endpoint(2, 4));
        t.lines.restart(26);
        assert!(!t.draw(26, &[1]));
        assert!(t.endpoint(2, 4));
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

    fn saved(id: u32, x: i32, y: i32) -> ConfirmedMove {
        ConfirmedMove {
            id,
            cell: (x, y),
            pending: None,
        }
    }

    #[test]
    fn true_stop_clears_confirmed_so_trailing_cannot_revive() {
        let mut lines = TargetLines::default();
        upsert_confirmed(&mut lines.confirmed, saved(7, 51, 90));
        upsert_confirmed(&mut lines.confirmed, saved(3, 10, 10));
        assert_eq!(
            confirmed_move(&lines.confirmed, 7).map(|m| m.cell),
            Some((51, 90))
        );

        lines.clear_confirmed(&[7]);
        assert_eq!(confirmed_move(&lines.confirmed, 7).map(|m| m.cell), None);
        assert_eq!(
            confirmed_move(&lines.confirmed, 3).map(|m| m.cell),
            Some((10, 10))
        );
        // Stopped unit keeps stride visually, but without confirmed Move memory
        // resolve_order will not invent a green line from pose lag alone.
        assert!(
            confirmed_move(&lines.confirmed, 7)
                .map(|m| m.cell)
                .is_none()
        );
    }

    #[test]
    fn clear_confirmed_batch_single_retain() {
        let mut lines = TargetLines::default();
        upsert_confirmed(&mut lines.confirmed, saved(1, 1, 1));
        upsert_confirmed(&mut lines.confirmed, saved(2, 2, 2));
        upsert_confirmed(&mut lines.confirmed, saved(3, 3, 3));
        upsert_confirmed(&mut lines.confirmed, saved(4, 4, 4));
        // Unsorted multi-id clear: one retain, survivors stay sorted.
        lines.clear_confirmed(&[4, 1, 3]);
        assert_eq!(lines.confirmed, vec![saved(2, 2, 2)]);
        // Empty / single-id paths still work after a batch clear.
        lines.clear_confirmed(&[]);
        assert_eq!(lines.confirmed, vec![saved(2, 2, 2)]);
        lines.clear_confirmed(&[2]);
        assert!(lines.confirmed.is_empty());
    }

    #[test]
    fn confirmed_moves_reuse_stable_id_slots_and_sort() {
        let mut confirmed = Vec::new();
        upsert_confirmed(&mut confirmed, saved(9, 1, 1));
        upsert_confirmed(&mut confirmed, saved(2, 4, 5));
        upsert_confirmed(&mut confirmed, saved(9, 8, 8));
        assert_eq!(confirmed, vec![saved(2, 4, 5), saved(9, 8, 8)]);
        remove_confirmed(&mut confirmed, 2);
        assert_eq!(confirmed, vec![saved(9, 8, 8)]);
    }

    #[test]
    fn prune_drops_deselected_and_dead_confirmed() {
        let mut confirmed = vec![saved(1, 4, 2), saved(2, 5, 5), saved(3, 1, 1)];
        let units = [unit(1, 4, 2, 2), unit(2, 5, 5, 0), {
            let mut dead = unit(3, 1, 1, 1);
            dead.hp = 0;
            dead
        }];
        // Callers sort selected into a scratch buffer; do not assume click order.
        let mut selected = [3u32, 1];
        selected.sort_unstable();
        prune_confirmed(&mut confirmed, &selected, &units, 0);
        // 2 deselected, 3 dead → only living selected id 1 remains.
        assert_eq!(confirmed, vec![saved(1, 4, 2)]);
    }

    #[test]
    fn prune_binary_searches_sorted_selection_not_click_order() {
        let mut confirmed = vec![saved(2, 0, 0), saved(5, 1, 1), saved(9, 2, 2)];
        let units = [unit(2, 0, 0, 1), unit(5, 1, 1, 1), unit(9, 2, 2, 1)];
        // Multi-select click order is descending; sorted scratch is required.
        let mut selected = [9u32, 2];
        selected.sort_unstable();
        assert_eq!(selected, [2, 9]);
        prune_confirmed(&mut confirmed, &selected, &units, 0);
        assert_eq!(confirmed, vec![saved(2, 0, 0), saved(9, 2, 2)]);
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
                cell_offset: (0, 0),
                surface: None,
                shadow_drop: 0,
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
                cell_offset: (0, 0),
                surface: None,
                shadow_drop: 0,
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
                cell_offset: (0, 0),
                surface: None,
                shadow_drop: 0,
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
