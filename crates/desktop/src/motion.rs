//! Per-unit stride tracking and screen poses for the native desktop client.
//!
//! Tracks authoritative `stride` / `stride_age` between adjacent cells with linear
//! map lerp (no per-cell brake). Non-adjacent jumps snap. Facing is 8-way
//! clockwise with 0 = north and 2 = east.
//! Live vehicle poses use the two drive samples for planar position while
//! retaining the track's height, facing, animation and click feedback.
//!
//! Bridge deck lift uses match [`BattleSession::deck_elevation`]: only units
//! actually on a live deck rise above ground `z`. Enter/exit strides lerp the
//! lift; collapse / under-deck peers stay at ground.
//!
//! Barracks exits that skip the door cell under multi-tick sampling can be seeded
//! via [`Motion::note_doorway_births`] + [`doorway`] (presentation only).

mod doorway;

use crate::terrain::Terrain;
use rera21_match::battle::{BattleResponse, BattleSession, UnitDto};
use std::collections::HashMap;

const ORIGIN_X: i32 = 556;
const ORIGIN_Y: i32 = 480;
const KIND_INFANTRY: u8 = 0;
const KIND_VEHICLE: u8 = 1;
type DrivePair = ([(i16, i16); 2], Option<[i32; 2]>);
/// Matches terrain isometric half-height so deck elev shares the cell `z` scale.
const TILE_HALF_H: i32 = 15;
const FACINGS: u8 = 8;
/// A flash counts down one per step and lights the body while the second bit
/// of the count is set. Map `flash_until` only arms the pulse.
const FLASH_TICKS: u32 = 7;
/// Extra brightness in Q8: a lit body is drawn about twice as bright.
const FLASH_Q8_ON: u8 = 255;

/// Absolute world height is rounded separately from the ground plane.
/// The seventh level is the first to need an extra scanline.
pub(crate) fn height_pixels(z: f64) -> i32 {
    (z * 0.143_503_600_826_600_85 + 0.5) as i32 + i32::from(z >= 7.0 * 104.0)
}

/// Lepton coordinates relative to the centre of cell (0, 0). Translate
/// by the camera only after truncation, including west of the origin.
pub(crate) fn project_leptons(x: f64, y: f64, z: f64) -> (i32, i32) {
    (
        ((x - y) * (30.0 / 256.0)) as i32,
        ((x + y) * (15.0 / 256.0)) as i32 - height_pixels(z),
    )
}

/// Body and contact shadow share a subcell, including the slope under
/// the actor. Round the two absolute heights independently.
pub(crate) fn infantry_projection(
    land: &Terrain,
    (x, y): (i32, i32),
    deck: f64,
    (dx, dy): (f64, f64),
    height: u32,
) -> ((i32, i32), i32) {
    let floor = (f64::from(land.z_at(x, y)) + deck) * 104.0
        + f64::from(land.rise(x, y, dx as i32, dy as i32));
    let z = floor + f64::from(height);
    let point = project_leptons(f64::from(x) * 256.0 + dx, f64::from(y) * 256.0 + dy, z);
    (point, height_pixels(z) - height_pixels(floor))
}

/// A flight height is relative to the current surface or bridge deck.
/// Keep the same projection as the projectile and beam paths.
pub(crate) fn air_lift(height: u32) -> i32 {
    if height == 0 {
        return 0;
    }
    -crate::art::beam_world3_to_iso(0.0, f64::from(height), 0.0).1
}

/// A draw candidate pairs one interpolated foot with its exact snapshot row.
/// Fog-only structures are appended to the ground list after sampling.
#[derive(Clone, Copy)]
pub(crate) struct PoseIndex {
    pub pose: usize,
    pub unit: usize,
}

impl PoseIndex {
    pub(crate) fn hidden(pose: usize) -> Self {
        Self {
            pose,
            unit: usize::MAX,
        }
    }

    pub(crate) fn shrouded(self) -> bool {
        self.unit == usize::MAX
    }
}

/// Keep the complete ID-ordered geometry for picking, cross-screen orders,
/// control beams, and door products. Only the body pass needs a draw list.
#[derive(Default)]
pub(crate) struct PoseBatch {
    pub poses: Vec<Pose>,
    pub candidates: Vec<PoseIndex>,
}

/// Screen footpoint pose for one living unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pose {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub facing: u8,
    /// Ground infantry carry the one-based action tick until the strip is known.
    pub frame: u32,
    /// Target-click body highlight in Q8 (`0` off, `128` = 0.5); never map-duration glow.
    pub flash_q8: u8,
    /// Offset from the rendered foot to the projected occupied cell.
    /// Keep both in the displayed snapshot when simulation runs ahead.
    pub cell_offset: (i32, i32),
    /// Sample the actual occupied cell with the pose. A simulation update
    /// between display and click may already have reserved the next cell.
    pub(crate) surface: Option<crate::terrain::SurfaceCell>,
    /// Distance from the sprite footpoint to its contact shadow.
    pub shadow_drop: i32,
    pub idle_ticks: u32,
    pub occupied: bool,
}

impl Pose {
    /// A structure stands still, so its pose needs no motion history.
    pub(crate) fn of_structure(id: u32, (x, y): (i32, i32)) -> Self {
        Self {
            id,
            x,
            y,
            facing: 0,
            frame: 0,
            flash_q8: 0,
            cell_offset: (0, 0),
            surface: None,
            shadow_drop: 0,
            idle_ticks: 0,
            occupied: false,
        }
    }

    /// Round absolute height once for the hull and once for its contact shadow.
    fn apply_hover(&mut self, floor: i32, clearance: u32) {
        let z = f64::from(floor);
        let lift = height_pixels(z + f64::from(clearance)) - height_pixels(z);
        self.y -= lift;
        self.shadow_drop += lift;
        self.cell_offset.1 += lift;
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct Track {
    cell_x: i32,
    cell_y: i32,
    from_x: f64,
    from_y: f64,
    /// Deck elev at stride origin (match `bridge_elev` while on deck, else 0).
    from_elev: u8,
    /// Deck elev at current cell; refreshed on stand / collapse.
    to_elev: u8,
    /// Infantry can change their occupied spot when they enter the next cell.
    from_spot: u8,
    to_spot: u8,
    start_tick: u32,
    idle_since: u32,
    #[serde(default)]
    walk_tick: u32,
    stride_dur: u16,
    facing: u8,
    moving: bool,
    kind: u8,
    type_id: String,
    /// Last `flash_until` that armed a click play (`0` = never).
    flash_armed: u32,
    /// Sim tick when the current click flash started; `None` when idle.
    flash_start: Option<u32>,
    /// Generation stamped by the latest [`Motion::update`] that listed this id.
    /// Not sim tick: same tick may sync more than once as fog lists change.
    seen_gen: u32,
}

/// Motion tracker: call [`Motion::update`] on each battle snapshot, then
/// [`Motion::poses`] for interpolated screen feet.
#[derive(Default, Debug, serde::Serialize, serde::Deserialize)]
pub struct Motion {
    tracks: HashMap<u32, Track>,
    /// Raw map facings `0..255` for scenario units; removed on first Track create.
    initial_facings: HashMap<u32, u8>,
    /// Barracks door cells for ids whose birth tick may be skipped; consumed on
    /// first Track. Never filled for opening / reinforce / other spawns.
    doorway_births: HashMap<u32, (i32, i32)>,
    /// Monotonic visit stamp for retain (independent of sim tick).
    visit_gen: u32,
}

impl Motion {
    /// Allow off-map spawn/exit interpolation but keep every coordinate in
    /// the domain of the world-to-screen arithmetic, even for an edited save.
    pub(crate) fn saved_positions_valid(&self) -> bool {
        const LIMIT: i32 = 2 * rera21_match::battle::MAX_MAP_AXIS;
        let cell = |x: i32, y: i32| (-LIMIT..=LIMIT).contains(&x) && (-LIMIT..=LIMIT).contains(&y);
        self.tracks.values().all(|t| {
            cell(t.cell_x, t.cell_y)
                && t.from_x.abs() <= f64::from(LIMIT)
                && t.from_y.abs() <= f64::from(LIMIT)
        }) && self.doorway_births.values().all(|&(x, y)| cell(x, y))
    }

    /// Build a tracker that applies each id's raw map facing once, on first Track.
    pub fn with_initial_facings(initial_facings: HashMap<u32, u8>) -> Self {
        Self {
            tracks: HashMap::new(),
            initial_facings,
            doorway_births: HashMap::new(),
            visit_gen: 0,
        }
    }

    /// Queue real barracks door cells for freshly trained infantry.
    ///
    /// Consumed on first Track create. Ids that already have a track are ignored
    /// so reappear / morph paths cannot pick up a stale door. Call before
    /// [`Motion::update`] when the host knows a walk-out birth door.
    pub fn note_doorway_births<I>(&mut self, births: I)
    where
        I: IntoIterator<Item = (u32, i32, i32)>,
    {
        for (id, door_x, door_y) in births {
            if self.tracks.contains_key(&id) {
                continue;
            }
            self.doorway_births.insert(id, (door_x, door_y));
        }
    }

    /// Sync tracks from the latest battle snapshot (stride / age / cell).
    ///
    /// Deck elev stays 0 — prefer [`Self::update_with_session`] in a live match.
    #[cfg(test)]
    pub fn update(&mut self, state: &BattleResponse) {
        self.sync_snapshot(state, |_, _, _| 0, |_| None);
    }

    /// Sync tracks and stamp each unit's match deck elev for screen lift.
    pub fn update_with_session(&mut self, state: &BattleResponse, session: &BattleSession) {
        for (id, x, y, tick) in session.warp_arrivals() {
            self.note_warp(id, x, y, tick);
        }
        self.sync_snapshot(
            state,
            |id, x, y| session.deck_elevation(id, x, y),
            |id| session.infantry_step(id),
        );
    }

    /// A teleport is a discontinuity even for adjacent tiles. Keep facing,
    /// then let a later movement in the same batch interpolate from here.
    fn note_warp(&mut self, id: u32, x: i32, y: i32, tick: u32) {
        if let Some(track) = self.tracks.get_mut(&id) {
            track.cell_x = x;
            track.cell_y = y;
            track.from_x = f64::from(x);
            track.from_y = f64::from(y);
            track.start_tick = tick;
            track.idle_since = tick;
            track.walk_tick = 0;
            track.stride_dur = 0;
            track.moving = false;
        }
    }

    /// Test helper: stamp deck elev without a live [`BattleSession`].
    #[cfg(test)]
    pub(crate) fn update_with_deck_fn(
        &mut self,
        state: &BattleResponse,
        deck: impl FnMut(u32, i32, i32) -> u8,
    ) {
        self.sync_snapshot(state, deck, |_| None);
    }

    /// Interpolated screen footpoints using master-clock `alpha` in `0..1`.
    ///
    /// Deck lift comes from tracks stamped by [`Self::update_with_session`].
    pub fn poses(
        &self,
        state: &BattleResponse,
        land: &Terrain,
        cam: (i32, i32),
        alpha: f64,
    ) -> Vec<Pose> {
        self.sample_poses(state, land, cam, alpha, |_, _, _| 0, |_| None)
    }

    /// Like [`Self::poses`], lifting untracked feet via match deck elev.
    pub fn poses_with_session(
        &self,
        state: &BattleResponse,
        land: &Terrain,
        cam: (i32, i32),
        alpha: f64,
        session: &BattleSession,
    ) -> Vec<Pose> {
        let mut batch = PoseBatch::default();
        self.sample_frame(state, land, cam, alpha, Some(session), (&mut batch, None));
        batch.poses
    }

    pub(crate) fn sample_frame(
        &self,
        state: &BattleResponse,
        land: &Terrain,
        cam: (i32, i32),
        alpha: f64,
        session: Option<&BattleSession>,
        (batch, width): (&mut PoseBatch, Option<i32>),
    ) {
        self.sample_into(
            state,
            land,
            cam,
            alpha,
            (
                |id, x, y| session.map_or(0, |s| s.deck_elevation(id, x, y)),
                |id| {
                    session
                        .and_then(|s| s.drive_samples(id))
                        .map(|s| (s.offsets, s.heights))
                },
            ),
            (batch, width),
        );
        let Some(session) = session else { return };
        let poses = &mut batch.poses;
        for id in session.visible_charge_flashes() {
            if let Ok(i) = poses.binary_search_by_key(&id, |p| p.id) {
                poses[i].flash_q8 = FLASH_Q8_ON;
            }
        }
        // Keep depth, pointer cell and shadow on the travel surface.
        for (id, clearance) in session.visible_hover_clearances() {
            if let Ok(i) = poses.binary_search_by_key(&id, |p| p.id)
                && let Some(([_, _, floor], _)) = session.surface_position(id)
            {
                poses[i].apply_hover(floor, clearance);
            }
        }
        // The gap removes the deck immediately. Only lower the actor's feet;
        // it must still pass behind surviving sections and ground scenery.
        for (id, height) in session.visible_bridge_falls() {
            if let Ok(i) = poses.binary_search_by_key(&id, |p| p.id) {
                poses[i].y -= (height as i32 * TILE_HALF_H + 52) / 104;
            }
        }
    }

    fn sync_snapshot(
        &mut self,
        state: &BattleResponse,
        mut deck: impl FnMut(u32, i32, i32) -> u8,
        mut step: impl FnMut(u32) -> Option<(u8, Option<(u32, u8)>)>,
    ) {
        let BattleResponse::State {
            tick, units, shots, ..
        } = state
        else {
            return;
        };
        let tick = *tick;
        // Fresh visit stamp per sync so same-tick fog list changes still prune correctly.
        self.visit_gen = self.visit_gen.wrapping_add(1);
        let visit_id = self.visit_gen;
        let mut visited = 0;
        for unit in units.iter() {
            let step = if unit.kind == KIND_INFANTRY {
                step(unit.id).unwrap_or_default()
            } else {
                (0, None)
            };
            visited += usize::from(self.sync_unit(tick, visit_id, unit, step, &mut deck));
        }
        for shot in shots.iter() {
            if let Some(track) = self.tracks.get_mut(&shot.from) {
                track.idle_since = tick;
            }
        }
        // Updates only add keys. Compare distinct visits with the final size so
        // simultaneous arrivals and departures cannot hide a missing track.
        if visited != self.tracks.len() {
            self.tracks.retain(|_, track| track.seen_gen == visit_id);
        }
        self.doorway_births.clear();
    }

    fn sample_poses(
        &self,
        state: &BattleResponse,
        land: &Terrain,
        cam: (i32, i32),
        alpha: f64,
        deck: impl FnMut(u32, i32, i32) -> u8,
        drive: impl FnMut(u32) -> Option<DrivePair>,
    ) -> Vec<Pose> {
        let mut batch = PoseBatch::default();
        self.sample_into(state, land, cam, alpha, (deck, drive), (&mut batch, None));
        batch.poses
    }

    fn sample_into(
        &self,
        state: &BattleResponse,
        land: &Terrain,
        cam: (i32, i32),
        alpha: f64,
        (mut deck, mut drive): (
            impl FnMut(u32, i32, i32) -> u8,
            impl FnMut(u32) -> Option<DrivePair>,
        ),
        (batch, width): (&mut PoseBatch, Option<i32>),
    ) {
        let PoseBatch {
            poses: out,
            candidates,
        } = batch;
        out.clear();
        candidates.clear();
        let BattleResponse::State {
            tick, units, cargo, ..
        } = state
        else {
            return;
        };
        let tick = *tick;
        let frac = clamp01(alpha);
        out.reserve(units.len());
        for (row, unit) in units.iter().enumerate() {
            if unit.hp <= 0 {
                continue;
            }
            let mut idle_ticks = 0;
            let track = self.tracks.get(&unit.id);
            // A foot reservation outlives the stride cooldown. Sample the
            // same contact height on arrival, at a waypoint and at rest.
            let foot_contact = unit.kind == KIND_INFANTRY
                && (unit.stride != 0 || track.is_some_and(|t| t.walk_tick != 0 || t.to_spot != 0));
            let offsets = if foot_contact || unit.kind == KIND_VEHICLE || unit.air_height != 0 {
                drive(unit.id)
            } else {
                None
            };
            let mut spot_offset = (0, 0);
            let (mx, my, elev, facing, frame, flash_q8) = match track {
                Some(track) => {
                    let (mx, my, elev, facing, frame) = sample_track(track, tick, frac, unit);
                    if offsets.is_none() && unit.kind == KIND_INFANTRY && unit.air_height == 0 {
                        spot_offset = track.spot_offset(tick, frac);
                    }
                    if frame == 0 {
                        idle_ticks = tick.saturating_sub(track.idle_since);
                    }
                    let flash_q8 = track
                        .flash_start
                        .map(|start| flash_q8_at(start, tick))
                        .unwrap_or(0);
                    (mx, my, elev, facing, frame, flash_q8)
                }
                None => (
                    f64::from(unit.x),
                    f64::from(unit.y),
                    f64::from(deck(unit.id, unit.x, unit.y)),
                    0u8,
                    0u32,
                    0u8,
                ),
            };
            let mut map_foot = (mx, my);
            let (sx, sy, shadow_drop) = if unit.kind == KIND_INFANTRY && unit.air_height != 0 {
                let ([a, b], _) = offsets.unwrap_or(([(0, 0); 2], None));
                let dx = lerp(f64::from(a.0), f64::from(b.0), frac);
                let dy = lerp(f64::from(a.1), f64::from(b.1), frac);
                let ((wx, wy), lift) =
                    infantry_projection(land, (unit.x, unit.y), elev, (dx, dy), unit.air_height);
                (wx - cam.0 + ORIGIN_X, wy - cam.1 + ORIGIN_Y, lift)
            } else {
                let (x, y) = match offsets {
                    Some(([from, to], floor)) => {
                        map_foot = (
                            f64::from(unit.x)
                                + lerp(f64::from(from.0), f64::from(to.0), frac) / 256.0,
                            f64::from(unit.y)
                                + lerp(f64::from(from.1), f64::from(to.1), frac) / 256.0,
                        );
                        drive_to_screen(land, map_foot, floor, frac, cam, elev)
                    }
                    None => map_to_screen(land, mx, my, cam, elev),
                };
                let lift = air_lift(unit.air_height);
                (x, y - lift, lift)
            };
            let x = sx + spot_offset.0;
            let y = sy + spot_offset.1;
            // Hover and deck collapse can still raise a body. Neither changes
            // its x coordinate. Keep all building anchors until the foundation
            // is known, and all aircraft whose shadow can still be seen.
            if let Some(width) = width
                && (unit.kind == 2 || crate::scene::may_draw_mobile(x, y, unit.air_height, width))
            {
                candidates.push(PoseIndex {
                    pose: out.len(),
                    unit: row,
                });
            }
            let mut surface = (unit.air_height == 0).then_some(crate::terrain::SurfaceCell {
                xy: (unit.x, unit.y),
                lift: elev as u8,
            });
            let cell_offset = if unit.air_height == 0
                && (unit.kind == KIND_INFANTRY || unit.kind == KIND_VEHICLE)
                && (offsets.is_some() || unit.stride != 0)
            {
                // Both drives and walkers reserve cells ahead of the displayed
                // position. The walk samples already include the subcell spot.
                // At a diagonal corner, rounding the two axes independently can
                // select an unrelated surface. Both axes leave the old tile together.
                let corner = unit.kind == KIND_VEHICLE
                    && (map_foot.0 - f64::from(unit.x)).abs() == 0.5
                    && (map_foot.1 - f64::from(unit.y)).abs() == 0.5;
                let (cx, cy) = if corner {
                    (
                        (2.0 * map_foot.0) as i32 - unit.x,
                        (2.0 * map_foot.1) as i32 - unit.y,
                    )
                } else {
                    (
                        (map_foot.0 + 0.5).floor() as i32,
                        (map_foot.1 + 0.5).floor() as i32,
                    )
                };
                // The host can already be off the bridge in the simulation
                // while its displayed position still lies on the last span.
                let lift = match track {
                    Some(t)
                        if t.moving
                            && (cx, cy) != (unit.x, unit.y)
                            && (t.from_x, t.from_y) == (f64::from(cx), f64::from(cy)) =>
                    {
                        t.from_elev
                    }
                    _ => deck(unit.id, cx, cy),
                };
                surface = Some(crate::terrain::SurfaceCell { xy: (cx, cy), lift });
                let (wx, wy) = land.world_lifted(cx, cy, lift);
                (wx - cam.0 + ORIGIN_X - x, wy - cam.1 + ORIGIN_Y - y)
            } else {
                (-spot_offset.0, -spot_offset.1)
            };
            out.push(Pose {
                id: unit.id,
                x,
                y,
                cell_offset,
                surface,
                facing,
                frame,
                flash_q8,
                shadow_drop,
                idle_ticks,
                occupied: unit.kind == 2
                    && cargo.as_deref().is_some_and(|rows| {
                        rows.binary_search_by_key(&unit.id, |r| r.carrier).is_ok()
                    }),
            });
        }
    }

    /// Order acknowledgements and repairs share the object flash clock.
    pub fn flash_object(&mut self, id: u32, tick: u32) {
        if let Some(track) = self.tracks.get_mut(&id) {
            track.flash_start = Some(tick);
        }
    }

    /// Arm a short target-click flash from a new valid `flash_until` pulse.
    ///
    /// Map duration is only the exclusive-end trigger; it never drives a sustained
    /// veteran/elite glow. Identical `flash_until` does not replay; in-flight pulses
    /// of the same kind do not reset. Skip-frame safe via absolute start tick.
    fn sync_flash(track: &mut Track, tick: u32, unit: &UnitDto) {
        if let Some(start) = track.flash_start
            && flash_finished(start, tick)
        {
            track.flash_start = None;
        }
        if track.flash_start.is_some() {
            // Running: remember a later exclusive end without restarting the play.
            if unit.flash_until > track.flash_armed {
                track.flash_armed = unit.flash_until;
            }
            return;
        }
        if unit.hp <= 0 {
            return;
        }
        // Exclusive end: `flash_until > tick` is live; same armed value never replays.
        if unit.flash_until > tick && unit.flash_until != track.flash_armed {
            track.flash_start = Some(tick);
            track.flash_armed = unit.flash_until;
        }
    }

    fn sync_actions(track: &mut Track, tick: u32, unit: &UnitDto, walk: Option<(u32, u8)>) {
        if let Some((age, facing)) = walk {
            track.walk_tick = age.saturating_add(1);
            track.facing = facing;
            track.idle_since = tick;
        } else if track.walk_tick != 0 {
            track.idle_since = tick;
            track.walk_tick = 0;
        }
        Self::sync_flash(track, tick, unit);
    }

    /// Apply every row, returning true only on this ID's first visit in the snapshot.
    fn sync_unit(
        &mut self,
        tick: u32,
        visit_id: u32,
        unit: &UnitDto,
        (spot, walk): (u8, Option<(u32, u8)>),
        deck: &mut impl FnMut(u32, i32, i32) -> u8,
    ) -> bool {
        let incoming = unit_type_key(unit);
        let kind = unit.kind;
        let elev = deck(unit.id, unit.x, unit.y);
        if let Some(track) = self.tracks.get_mut(&unit.id) {
            let first_visit = track.seen_gen != visit_id;
            track.seen_gen = visit_id;
            if !track.type_id.eq_ignore_ascii_case(incoming) || track.kind != kind {
                // Morph / recycle: snap pose; do not re-apply consumed scene facing.
                // Fresh Track clears flash so recycled ids never inherit the prior play.
                *track = Track::snap(unit, normalize_type_id(incoming), 0, elev);
                track.from_spot = spot;
                track.to_spot = spot;
                track.idle_since = tick;
                track.seen_gen = visit_id;
                Self::sync_actions(track, tick, unit, walk);
                return first_visit;
            }
            if track.cell_x == unit.x && track.cell_y == unit.y {
                track.to_spot = spot;
                // Same cell: drop walk once the authoritative stride cooldown ends.
                // Refresh destination elev so collapse / under-deck peers snap down.
                if track.to_elev != elev {
                    track.from_elev = elev;
                    track.to_elev = elev;
                }
                if unit.stride == 0 {
                    track.from_spot = spot;
                    if track.moving {
                        track.idle_since = tick;
                    }
                    track.moving = false;
                    track.stride_dur = 0;
                    track.from_elev = elev;
                }
                Self::sync_actions(track, tick, unit, walk);
                return first_visit;
            }
            track.idle_since = tick;
            let dx = unit.x - track.cell_x;
            let dy = unit.y - track.cell_y;
            track.from_spot = track.to_spot;
            track.to_spot = spot;
            if is_stride_teleport(dx, dy) {
                // True warps have already rebased the track. A remaining
                // multi-cell delta came from several moves in one host batch.
                if dx != 0 || dy != 0 {
                    track.facing = facing_from_delta(dx, dy);
                }
                track.cell_x = unit.x;
                track.cell_y = unit.y;
                track.from_x = f64::from(unit.x);
                track.from_y = f64::from(unit.y);
                track.from_elev = elev;
                track.to_elev = elev;
                track.start_tick = 0;
                track.stride_dur = 0;
                track.moving = false;
                track.kind = kind;
                // Same type (case-insensitive): keep stored uppercase String.
                Self::sync_actions(track, tick, unit, walk);
                return first_visit;
            }
            let old_x = track.cell_x;
            let old_y = track.cell_y;
            if dx != 0 || dy != 0 {
                track.facing = facing_from_delta(dx, dy);
            }
            if unit.stride > 0 {
                // Authoritative stride: always old cell → new cell; age anchors start.
                track.from_x = f64::from(old_x);
                track.from_y = f64::from(old_y);
                track.from_elev = track.to_elev;
                track.cell_x = unit.x;
                track.cell_y = unit.y;
                track.to_elev = elev;
                track.start_tick = stride_step_start_tick(tick, unit.stride_age);
                track.stride_dur = unit.stride;
                track.moving = true;
            } else {
                // Legacy one-tick blend: catch visual to old cell, then blend.
                let prior = if track.stride_dur > 0 {
                    stride_progress(tick, track.start_tick, track.stride_dur, 0.0)
                } else {
                    1.0
                };
                if prior >= 1.0 {
                    track.from_x = f64::from(old_x);
                    track.from_y = f64::from(old_y);
                    track.from_elev = track.to_elev;
                } else {
                    let caught = stride_map_point(
                        track.from_x,
                        track.from_y,
                        f64::from(old_x),
                        f64::from(old_y),
                        prior,
                    );
                    track.from_x = caught.0;
                    track.from_y = caught.1;
                    track.from_elev = lerp_elev_u8(track.from_elev, track.to_elev, prior);
                }
                track.cell_x = unit.x;
                track.cell_y = unit.y;
                track.to_elev = elev;
                track.start_tick = tick;
                track.stride_dur = 1;
                track.moving = true;
            }
            track.kind = kind;
            Self::sync_actions(track, tick, unit, walk);
            first_visit
        } else {
            // First Track: optional barracks door seed when birth cell was skipped.
            let type_id = normalize_type_id(incoming);
            let mut track = if let Some((door_x, door_y)) = self.doorway_births.remove(&unit.id) {
                if let Some(seed) = doorway::try_seed((door_x, door_y), unit, tick) {
                    // Exit walk owns facing; drop any pending scene facing.
                    let _ = self.initial_facings.remove(&unit.id);
                    let facing = facing_from_delta(
                        seed.cell_x.saturating_sub(seed.from_x),
                        seed.cell_y.saturating_sub(seed.from_y),
                    );
                    let from_elev = deck(unit.id, seed.from_x, seed.from_y);
                    Track::from_doorway(unit, type_id, facing, seed, from_elev, elev)
                } else {
                    let facing = self
                        .initial_facings
                        .remove(&unit.id)
                        .map(map_facing_from_raw)
                        .unwrap_or(0);
                    Track::snap(unit, type_id, facing, elev)
                }
            } else {
                // First Track only: consume raw scene facing so fogged ids cannot steal
                // it early, and re-visible units do not reset to the authored value.
                let facing = self
                    .initial_facings
                    .remove(&unit.id)
                    .map(map_facing_from_raw)
                    .unwrap_or(0);
                Track::snap(unit, type_id, facing, elev)
            };
            track.from_spot = if track.moving { 0 } else { spot };
            track.to_spot = spot;
            track.idle_since = tick;
            track.seen_gen = visit_id;
            Self::sync_actions(&mut track, tick, unit, walk);
            self.tracks.insert(unit.id, track);
            true
        }
    }
}

impl Track {
    /// Project at the cell's elevation. A quarter-cell offset must not sample
    /// the height of the neighboring terrain, especially along cliff edges.
    fn spot_offset(&self, tick: u32, frac: f64) -> (i32, i32) {
        fn project(spot: u8) -> (f64, f64) {
            let half = f64::from(TILE_HALF_H);
            match spot {
                1 => (0.0, -half * 0.5),
                2 => (half, 0.0),
                3 => (-half, 0.0),
                4 => (0.0, half * 0.5),
                _ => (0.0, 0.0),
            }
        }
        let (mut x, mut y) = project(self.to_spot);
        if self.stride_dur != 0 && self.from_spot != self.to_spot {
            let (ox, oy) = project(self.from_spot);
            let t = stride_progress(tick, self.start_tick, self.stride_dur, frac);
            x = lerp(ox, x, t);
            y = lerp(oy, y, t);
        }
        (x.floor() as i32, y.floor() as i32)
    }

    fn snap(unit: &UnitDto, type_id: String, facing: u8, elev: u8) -> Self {
        Self {
            cell_x: unit.x,
            cell_y: unit.y,
            from_x: f64::from(unit.x),
            from_y: f64::from(unit.y),
            from_elev: elev,
            to_elev: elev,
            from_spot: 0,
            to_spot: 0,
            start_tick: 0,
            idle_since: 0,
            walk_tick: 0,
            stride_dur: 0,
            // TODO(compat): factory-trained units have no scene facing entry and
            // default north here. Replace when production facing is supplied.
            facing,
            moving: false,
            kind: unit.kind,
            type_id,
            flash_armed: 0,
            flash_start: None,
            seen_gen: 0,
        }
    }

    fn from_doorway(
        unit: &UnitDto,
        type_id: String,
        facing: u8,
        seed: doorway::DoorwaySeed,
        from_elev: u8,
        to_elev: u8,
    ) -> Self {
        Self {
            cell_x: seed.cell_x,
            cell_y: seed.cell_y,
            from_x: f64::from(seed.from_x),
            from_y: f64::from(seed.from_y),
            from_elev,
            to_elev,
            from_spot: 0,
            to_spot: 0,
            start_tick: seed.start_tick,
            idle_since: 0,
            walk_tick: 0,
            stride_dur: seed.stride_dur,
            facing,
            moving: seed.moving,
            kind: unit.kind,
            type_id,
            flash_armed: 0,
            flash_start: None,
            seen_gen: 0,
        }
    }
}

fn flash_finished(start: u32, tick: u32) -> bool {
    tick.saturating_sub(start) >= FLASH_TICKS
}

fn flash_q8_at(start: u32, tick: u32) -> u8 {
    let remaining = FLASH_TICKS.saturating_sub(tick.saturating_sub(start));
    if remaining & 2 != 0 { FLASH_Q8_ON } else { 0 }
}

fn sample_track(track: &Track, tick: u32, frac: f64, unit: &UnitDto) -> (f64, f64, f64, u8, u32) {
    if !track.moving && track.stride_dur == 0 {
        return (
            f64::from(track.cell_x),
            f64::from(track.cell_y),
            f64::from(track.to_elev),
            track.facing,
            track.walk_tick,
        );
    }
    let t = stride_progress(tick, track.start_tick, track.stride_dur, frac);
    let (mx, my) = stride_map_point(
        track.from_x,
        track.from_y,
        f64::from(track.cell_x),
        f64::from(track.cell_y),
        t,
    );
    let elev = lerp(f64::from(track.from_elev), f64::from(track.to_elev), t);
    // Interpolation moves the feet, but never advances or ends an action.
    let frame = if track.walk_tick != 0 {
        track.walk_tick
    } else if track.moving && unit.kind == KIND_INFANTRY && unit.stride > 0 {
        // Snapshots without a walk clock only describe a single known leg.
        u32::from(unit.stride_age) + 1
    } else if track.moving && t < 1.0 {
        // Vehicle track animation retains its travel-relative phase.
        if unit.kind == KIND_VEHICLE {
            const TRACK_PHASES: u32 = 6;
            1 + (t * f64::from(TRACK_PHASES)) as u32
        } else {
            1
        }
    } else {
        0
    };
    (mx, my, elev, track.facing, frame)
}

fn unit_type_key(unit: &UnitDto) -> &str {
    unit.type_id.as_deref().unwrap_or("").trim()
}

fn normalize_type_id(key: &str) -> String {
    key.to_ascii_uppercase()
}

fn map_to_screen(land: &Terrain, rx: f64, ry: f64, cam: (i32, i32), elev: f64) -> (i32, i32) {
    let (wx, wy) = project_map_frac(|x, y| land.world(x, y), rx, ry);
    let lift = elev * f64::from(TILE_HALF_H);
    (
        (wx.round() as i32) - cam.0 + ORIGIN_X,
        (wy - lift).round() as i32 - cam.1 + ORIGIN_Y,
    )
}

/// Project before camera translation. The horizontal difference is signed:
/// either side of the map diagonal discards the same fractional magnitude.
fn drive_to_screen(
    land: &Terrain,
    (rx, ry): (f64, f64),
    floor: Option<[i32; 2]>,
    frac: f64,
    cam: (i32, i32),
    elev: f64,
) -> (i32, i32) {
    let (wx, wy, lift) = if let Some([a, b]) = floor {
        let z = lerp(f64::from(a), f64::from(b), frac) / 104.0;
        (
            (rx - ry) * 30.0,
            (rx + ry - z) * f64::from(TILE_HALF_H),
            0.0,
        )
    } else {
        let (x, y) = project_map_frac(|x, y| land.world(x, y), rx, ry);
        (x, y, elev * f64::from(TILE_HALF_H))
    };
    (
        wx.trunc() as i32 - cam.0 + ORIGIN_X,
        (wy - lift).floor() as i32 - cam.1 + ORIGIN_Y,
    )
}

fn lerp_elev_u8(from: u8, to: u8, t: f64) -> u8 {
    let v = lerp(f64::from(from), f64::from(to), clamp01(t));
    v.round().clamp(0.0, 255.0) as u8
}

/// Bilinear map→world via cell-corner `world` samples (continuous under frac).
fn project_map_frac(world: impl Fn(i32, i32) -> (i32, i32), rx: f64, ry: f64) -> (f64, f64) {
    let x0 = rx.floor() as i32;
    let y0 = ry.floor() as i32;
    let fx = clamp01(rx - f64::from(x0));
    let fy = clamp01(ry - f64::from(y0));
    let p00 = world(x0, y0);
    // A centred foot needs only its own cell. Integer interpolation on
    // either axis also needs just one row or column of terrain samples.
    let along = |a: (i32, i32), b: (i32, i32), t| {
        (
            lerp(f64::from(a.0), f64::from(b.0), t),
            lerp(f64::from(a.1), f64::from(b.1), t),
        )
    };
    if fx == 0.0 {
        return if fy == 0.0 {
            (f64::from(p00.0), f64::from(p00.1))
        } else {
            along(p00, world(x0, y0 + 1), fy)
        };
    }
    if fy == 0.0 {
        return along(p00, world(x0 + 1, y0), fx);
    }
    let p10 = world(x0 + 1, y0);
    let p01 = world(x0, y0 + 1);
    let p11 = world(x0 + 1, y0 + 1);
    let x = lerp(
        lerp(f64::from(p00.0), f64::from(p10.0), fx),
        lerp(f64::from(p01.0), f64::from(p11.0), fx),
        fy,
    );
    let y = lerp(
        lerp(f64::from(p00.1), f64::from(p10.1), fx),
        lerp(f64::from(p01.1), f64::from(p11.1), fx),
        fy,
    );
    (x, y)
}

fn stride_progress(tick: u32, start_tick: u32, duration_ticks: u16, tick_frac: f64) -> f64 {
    let dur = u32::from(duration_ticks.max(1));
    let elapsed = tick.saturating_sub(start_tick);
    let frac = clamp01(tick_frac);
    clamp01((f64::from(elapsed) + frac) / f64::from(dur))
}

fn stride_step_start_tick(tick: u32, stride_age: u16) -> u32 {
    tick.saturating_sub(u32::from(stride_age))
}

fn stride_map_point(px: f64, py: f64, x: f64, y: f64, progress: f64) -> (f64, f64) {
    let t = clamp01(progress);
    (lerp(px, x, t), lerp(py, y, t))
}

fn is_stride_teleport(dx: i32, dy: i32) -> bool {
    dx.abs().max(dy.abs()) > 1
}

/// Map step (dx, dy) → 8-way facing: 0 = north (−y), 2 = east (+x), clockwise.
fn facing_from_delta(dx: i32, dy: i32) -> u8 {
    if dx == 0 && dy == 0 {
        return 0;
    }
    // atan2(dx, −dy): 0 at north, +π/2 at east.
    let angle = (f64::from(dx)).atan2(-f64::from(dy));
    let step = std::f64::consts::FRAC_PI_4;
    let mut f = (angle / step).round() as i32 % i32::from(FACINGS);
    if f < 0 {
        f += i32::from(FACINGS);
    }
    f as u8
}

/// Raw map facing `0..255` (256 = full turn, 32 = one of eight) → map facing 0..7.
///
/// Map bytes are clockwise (0N/64E/128S/192W). Sim / draw yaw is CCW, so negate
/// over the 256 period (`yaw32 = wrapping_neg(raw) × 45`) then reuse the yaw32
/// octant quantizer — one integer path, no float mirror on the raw value.
fn map_facing_from_raw(raw: u8) -> u8 {
    map_facing_from_yaw32(u16::from(raw.wrapping_neg()).wrapping_mul(45))
}

/// Absolute hull yaw in 1/32° (CCW, 0 north) → map facing 0..7 (clockwise).
///
/// Same octant convention as [`map_facing_from_raw`] when
/// `yaw32 = wrapping_neg(raw) × 45`. Quantizes once with integer half-up
/// rounding (no float on the draw path).
pub(crate) fn map_facing_from_yaw32(yaw32: u16) -> u8 {
    const CIRCLE: u32 = 11_520; // 360° × 32
    const OCTANT: u32 = 1_440; // 45° × 32
    let yaw = u32::from(yaw32) % CIRCLE;
    let shifted = (yaw + CIRCLE - OCTANT) % CIRCLE;
    let shp = ((shifted + OCTANT / 2) / OCTANT) % u32::from(FACINGS);
    (u32::from(FACINGS) - 1 - shp) as u8
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn clamp01(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    v.clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests;
