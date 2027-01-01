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

#[cfg(test)]
const VIEW_W: i32 = 1112;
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
                | Request::GuardArea { .. }
                | Request::Escort { .. }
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

    /// Stage ids while the request still owns them. A rejected order must
    /// leave every remembered destination in place.
    pub(super) fn stage_clear(&mut self, ids: &[u32]) {
        self.id_scratch.clear();
        if !self.confirmed.is_empty() {
            self.id_scratch.extend_from_slice(ids);
        }
    }

    pub(super) fn commit_clear(&mut self) {
        match self.id_scratch.as_slice() {
            [] => {}
            [id] => remove_confirmed(&mut self.confirmed, *id),
            _ => {
                self.id_scratch.sort_unstable();
                self.confirmed
                    .retain(|m| self.id_scratch.binary_search(&m.id).is_err());
            }
        }
        self.id_scratch.clear();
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
        || start.0.min(end.0) >= c.field_width()
        || start.1.max(end.1) < 0
        || start.1.min(end.1) >= c.h as i32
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
    if x < 0 || y < 0 || x >= c.field_width() || y >= c.h as i32 {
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
mod tests;
