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
        let mut poses = self.sample_poses(
            state,
            land,
            cam,
            alpha,
            |id, x, y| session.deck_elevation(id, x, y),
            |id| session.drive_samples(id).map(|s| (s.offsets, s.heights)),
        );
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
        poses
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
        for unit in units.iter() {
            let step = if unit.kind == KIND_INFANTRY {
                step(unit.id).unwrap_or_default()
            } else {
                (0, None)
            };
            self.sync_unit(tick, visit_id, unit, step, &mut deck);
        }
        for shot in shots.iter() {
            if let Some(track) = self.tracks.get_mut(&shot.from) {
                track.idle_since = tick;
            }
        }
        self.tracks.retain(|_, track| track.seen_gen == visit_id);
        self.doorway_births.clear();
    }

    fn sample_poses(
        &self,
        state: &BattleResponse,
        land: &Terrain,
        cam: (i32, i32),
        alpha: f64,
        mut deck: impl FnMut(u32, i32, i32) -> u8,
        mut drive: impl FnMut(u32) -> Option<([(i16, i16); 2], Option<[i32; 2]>)>,
    ) -> Vec<Pose> {
        let BattleResponse::State {
            tick, units, cargo, ..
        } = state
        else {
            return Vec::new();
        };
        let tick = *tick;
        let frac = clamp01(alpha);
        let mut out = Vec::with_capacity(units.len());
        for unit in units.iter() {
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
        out
    }

    /// A weapon returned hit points to this unit. A new dose restarts the flash.
    pub fn note_restored(&mut self, id: u32, tick: u32) {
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
        if let Some(start) = track.flash_start {
            if flash_finished(start, tick) {
                track.flash_start = None;
            }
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

    fn sync_unit(
        &mut self,
        tick: u32,
        visit_id: u32,
        unit: &UnitDto,
        (spot, walk): (u8, Option<(u32, u8)>),
        deck: &mut impl FnMut(u32, i32, i32) -> u8,
    ) {
        let incoming = unit_type_key(unit);
        let kind = unit.kind;
        let elev = deck(unit.id, unit.x, unit.y);
        if let Some(track) = self.tracks.get_mut(&unit.id) {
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
                return;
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
                return;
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
                return;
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
        } else {
            // First Track: optional barracks door seed when birth cell was skipped.
            let type_id = normalize_type_id(incoming);
            let mut track = if let Some((door_x, door_y)) = self.doorway_births.remove(&unit.id) {
                if let Some(seed) = doorway::try_seed(
                    door_x,
                    door_y,
                    unit.x,
                    unit.y,
                    kind,
                    unit.stride,
                    unit.stride_age,
                    tick,
                ) {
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
    let dur = if track.stride_dur > 0 {
        track.stride_dur
    } else {
        1
    };
    let active = track.moving || track.stride_dur > 0;
    let t = if active {
        stride_progress(tick, track.start_tick, dur, frac)
    } else {
        1.0
    };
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
mod tests {
    use super::*;

    #[test]
    fn facing_north_and_east() {
        assert_eq!(facing_from_delta(0, -1), 0);
        assert_eq!(facing_from_delta(1, -1), 1);
        assert_eq!(facing_from_delta(1, 0), 2);
        assert_eq!(facing_from_delta(1, 1), 3);
        assert_eq!(facing_from_delta(0, 1), 4);
        assert_eq!(facing_from_delta(-1, 1), 5);
        assert_eq!(facing_from_delta(-1, 0), 6);
        assert_eq!(facing_from_delta(-1, -1), 7);
    }

    #[test]
    fn raw_map_facing_cardinals_and_wrap() {
        // 0N/64E/128S/192W after 256-period negate → clockwise map facing.
        assert_eq!(map_facing_from_raw(0), 0);
        assert_eq!(map_facing_from_raw(32), 1);
        assert_eq!(map_facing_from_raw(64), 2);
        assert_eq!(map_facing_from_raw(128), 4);
        assert_eq!(map_facing_from_raw(192), 6);
        assert_eq!(map_facing_from_raw(255), 0);
        assert_eq!(map_facing_from_raw(2), 0);
        assert_eq!(map_facing_from_raw(42), 1);
        // Full 256-byte domain stays in 0..7 and matches yaw32 bridge.
        for raw in 0u8..=255 {
            let face = map_facing_from_raw(raw);
            assert!(face < FACINGS, "raw {raw}");
            let yaw = u16::from(raw.wrapping_neg()).wrapping_mul(45);
            assert_eq!(map_facing_from_yaw32(yaw), face, "raw {raw}");
        }
    }

    #[test]
    fn yaw32_eight_way_and_half_step_boundary() {
        // ForceFacing octants (CCW deg×32) → clockwise map facing.
        assert_eq!(map_facing_from_yaw32(0), 0); // N
        assert_eq!(map_facing_from_yaw32(315 * 32), 1); // NE
        assert_eq!(map_facing_from_yaw32(270 * 32), 2); // E
        assert_eq!(map_facing_from_yaw32(225 * 32), 3); // SE
        assert_eq!(map_facing_from_yaw32(180 * 32), 4); // S
        assert_eq!(map_facing_from_yaw32(135 * 32), 5); // SW
        assert_eq!(map_facing_from_yaw32(90 * 32), 6); // W
        assert_eq!(map_facing_from_yaw32(45 * 32), 7); // NW

        // Exact half-octant (22.5°): half-up toward the next SHP bucket, then invert.
        assert_eq!(map_facing_from_yaw32(720), 7); // 22.5° → same as raw 240 after negate
        assert_eq!(map_facing_from_yaw32(719), 0); // just below half-step stays north
        assert_eq!(map_facing_from_yaw32(721), 7);
        assert_eq!(map_facing_from_raw(240), 7);
        assert_eq!(map_facing_from_raw(241), 0);
        // Opposite half-step (337.5°): raw 16 after negate lands on the boundary.
        assert_eq!(map_facing_from_yaw32(10_800), 0);
        assert_eq!(map_facing_from_yaw32(10_799), 1);
        assert_eq!(map_facing_from_raw(16), 0);
        assert_eq!(map_facing_from_raw(17), 1);

        // Seed wrapping_neg(raw)×45 path matches map_facing_from_raw for cardinals.
        for raw in [0u8, 2, 32, 42, 64, 128, 192, 255] {
            let yaw = u16::from(raw.wrapping_neg()).wrapping_mul(45);
            assert_eq!(
                map_facing_from_yaw32(yaw),
                map_facing_from_raw(raw),
                "raw {raw}"
            );
        }
    }

    #[test]
    fn initial_facings_apply_once_then_travel_overrides() {
        let mut initials = HashMap::new();
        initials.insert(1, 0u8);
        initials.insert(2, 32u8);
        initials.insert(3, 64u8);
        initials.insert(4, 128u8);
        initials.insert(5, 192u8);
        initials.insert(6, 255u8);
        let mut motion = Motion::with_initial_facings(initials);
        let first = vec![
            infantry(1, 2, 2),
            infantry(2, 3, 2),
            infantry(3, 4, 2),
            infantry(4, 5, 2),
            infantry(5, 6, 2),
            infantry(6, 7, 2),
        ];
        motion.update(&state_with(0, first.clone()));
        assert_eq!(motion.tracks.get(&1).expect("1").facing, 0);
        assert_eq!(motion.tracks.get(&2).expect("2").facing, 1);
        assert_eq!(motion.tracks.get(&3).expect("3").facing, 2);
        assert_eq!(motion.tracks.get(&4).expect("4").facing, 4);
        assert_eq!(motion.tracks.get(&5).expect("5").facing, 6);
        assert_eq!(motion.tracks.get(&6).expect("6").facing, 0);
        assert!(motion.initial_facings.is_empty());

        // Travel east: same as raw-64 seed facing; overrides only when delta changes it.
        let mut u1 = first[0].clone();
        u1.x = 3;
        u1.stride = 4;
        u1.stride_age = 0;
        motion.update(&state_with(1, vec![u1]));
        assert_eq!(motion.tracks.get(&1).expect("moved").facing, 2);

        // Drop track (e.g. left snapshot), then reappear: must not restore raw 0.
        motion.update(&state_with(2, vec![]));
        assert!(!motion.tracks.contains_key(&1));
        motion.update(&state_with(3, vec![infantry(1, 3, 2)]));
        assert_eq!(motion.tracks.get(&1).expect("reappear").facing, 0);
        assert!(!motion.initial_facings.contains_key(&1));
    }

    #[test]
    fn fogged_id_does_not_consume_until_first_track() {
        let mut initials = HashMap::new();
        initials.insert(9, 192u8);
        let mut motion = Motion::with_initial_facings(initials);
        // Other units visible first: id 9 stays pending (no shroud grab).
        motion.update(&state_with(0, vec![infantry(1, 0, 0)]));
        assert!(motion.initial_facings.contains_key(&9));
        assert_eq!(motion.tracks.get(&1).expect("other").facing, 0);
        motion.update(&state_with(1, vec![infantry(9, 4, 4)]));
        assert_eq!(motion.tracks.get(&9).expect("reveal").facing, 6);
        assert!(!motion.initial_facings.contains_key(&9));
    }

    #[test]
    fn raw_64_192_new_track_matches_same_and_opposite_travel() {
        let mut initials = HashMap::new();
        initials.insert(1, 64u8);
        initials.insert(2, 192u8);
        let mut motion = Motion::with_initial_facings(initials);
        motion.update(&state_with(0, vec![infantry(1, 4, 4), infantry(2, 6, 4)]));
        assert_eq!(motion.tracks.get(&1).expect("east seed").facing, 2);
        assert_eq!(motion.tracks.get(&2).expect("west seed").facing, 6);

        // Same-direction travel keeps seeded facing.
        let mut east = infantry(1, 4, 4);
        east.x = 5;
        east.stride = 4;
        east.stride_age = 0;
        motion.update(&state_with(1, vec![east, infantry(2, 6, 4)]));
        assert_eq!(motion.tracks.get(&1).expect("east travel").facing, 2);

        // Opposite travel overrides west seed to east.
        let mut west = infantry(2, 6, 4);
        west.x = 7;
        west.stride = 4;
        west.stride_age = 0;
        motion.update(&state_with(2, vec![infantry(1, 5, 4), west]));
        assert_eq!(motion.tracks.get(&2).expect("west→east").facing, 2);
        assert_eq!(motion.tracks.get(&1).expect("hold").facing, 2);
    }

    #[test]
    fn default_motion_without_initials_stays_north_until_travel() {
        let mut motion = Motion::default();
        motion.update(&state_with(0, vec![infantry(8, 1, 1)]));
        assert_eq!(motion.tracks.get(&8).expect("spawn").facing, 0);
        let mut u = infantry(8, 1, 1);
        u.y = 2;
        u.stride = 3;
        motion.update(&state_with(1, vec![u]));
        assert_eq!(motion.tracks.get(&8).expect("south").facing, 4);
    }

    #[test]
    fn teleport_vs_adjacent() {
        assert!(!is_stride_teleport(1, 0));
        assert!(!is_stride_teleport(-1, 0));
        assert!(!is_stride_teleport(1, 1));
        assert!(is_stride_teleport(2, 0));
        assert!(is_stride_teleport(0, -3));
    }

    #[test]
    fn stride_map_point_is_linear_no_brake() {
        let start = stride_map_point(3.0, 4.0, 4.0, 4.0, 0.0);
        assert_eq!(start, (3.0, 4.0));
        let end = stride_map_point(3.0, 4.0, 4.0, 4.0, 1.0);
        assert_eq!(end, (4.0, 4.0));
        let mid = stride_map_point(0.0, 0.0, 10.0, 0.0, 0.5);
        assert!((mid.0 - 5.0).abs() < 1e-12);
        let q = stride_map_point(0.0, 0.0, 1.0, 0.0, 0.25);
        assert!((q.0 - 0.25).abs() < 1e-12);
    }

    #[test]
    fn adjacent_strides_keep_uniform_velocity() {
        let before = stride_map_point(0.0, 0.0, 1.0, 0.0, 0.9);
        let at_end = stride_map_point(0.0, 0.0, 1.0, 0.0, 1.0);
        let at_start = stride_map_point(1.0, 0.0, 2.0, 0.0, 0.0);
        let after = stride_map_point(1.0, 0.0, 2.0, 0.0, 0.1);
        assert!((at_end.0 - 1.0).abs() < 1e-12);
        assert!((at_start.0 - 1.0).abs() < 1e-12);
        assert!((at_end.0 - before.0 - (after.0 - at_start.0)).abs() < 1e-12);

        let dur = 4u16;
        let mut samples = Vec::new();
        for cell in 0..3 {
            let start_tick = cell * u32::from(dur);
            for e in 0..u32::from(dur) {
                for &alpha in &[0.0, 0.5] {
                    let p = stride_progress(start_tick + e, start_tick, dur, alpha);
                    let pt = stride_map_point(f64::from(cell), 0.0, f64::from(cell + 1), 0.0, p);
                    samples.push(pt.0);
                }
            }
        }
        for i in 1..samples.len() {
            assert!(
                samples[i] + 1e-12 >= samples[i - 1],
                "monotonic {} → {}",
                samples[i - 1],
                samples[i]
            );
        }
        let d0 = samples[1] - samples[0];
        let d1 = samples[3] - samples[2];
        assert!((d0 - d1).abs() < 1e-12);
    }

    #[test]
    fn stride_age_anchors_mid_batch_progress() {
        // Moved at tick 10 (stride 10), drawn at tick 14 (age 4) → progress 0.4.
        let hitch_start = stride_step_start_tick(14, 4);
        assert_eq!(hitch_start, 10);
        let hitch_p = stride_progress(14, hitch_start, 10, 0.0);
        assert!((hitch_p - 0.4).abs() < 1e-12);
        let hitch_x = stride_map_point(3.0, 0.0, 4.0, 0.0, hitch_p).0;
        assert!((hitch_x - 3.4).abs() < 1e-12);
        assert!(hitch_x > 3.0 + 1e-9);
    }

    #[test]
    fn project_frac_continuous_at_cell_joint() {
        let flat = |x: i32, y: i32| ((x - y) * 30, (x + y) * 15);
        let map_end = stride_map_point(2.0, 4.0, 3.0, 4.0, 1.0);
        let map_start = stride_map_point(3.0, 4.0, 4.0, 4.0, 0.0);
        let a = project_map_frac(flat, map_end.0, map_end.1);
        let b = project_map_frac(flat, map_start.0, map_start.1);
        assert!((a.0 - b.0).abs() < 1e-9);
        assert!((a.1 - b.1).abs() < 1e-9);

        let mid_map = stride_map_point(3.0, 4.0, 4.0, 4.0, 0.5);
        let mid_screen = project_map_frac(flat, mid_map.0, mid_map.1);
        let p3 = flat(3, 4);
        let p4 = flat(4, 4);
        let expected_x = (f64::from(p3.0) + f64::from(p4.0)) * 0.5;
        let expected_y = (f64::from(p3.1) + f64::from(p4.1)) * 0.5;
        assert!((mid_screen.0 - expected_x).abs() < 1e-9);
        assert!((mid_screen.1 - expected_y).abs() < 1e-9);
    }

    #[test]
    fn motion_update_tracks_stride_and_facing_east() {
        let mut motion = Motion::default();
        let u0 = UnitDto {
            id: 1,
            side: 0,
            kind: 0,
            x: 3,
            y: 4,
            hp: 100,
            type_id: Some("E1".into()),
            max_hp: Some(100),
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            air_height: 0,
            shared_control: false,
            flash_until: 0,
        };
        let s0 = state_with(0, vec![u0.clone()]);
        motion.update(&s0);
        let mut u1 = u0.clone();
        u1.x = 4;
        u1.stride = 8;
        u1.stride_age = 2;
        let s1 = state_with(12, vec![u1]);
        motion.update(&s1);
        let track = motion.tracks.get(&1).expect("track");
        assert_eq!(track.cell_x, 4);
        assert_eq!(track.cell_y, 4);
        assert_eq!(track.from_x, 3.0);
        assert_eq!(track.from_y, 4.0);
        assert_eq!(track.start_tick, 10); // 12 - 2
        assert_eq!(track.stride_dur, 8);
        assert_eq!(track.facing, 2); // +x = east
        assert!(track.moving);

        // Mid-stride progress at tick 12 age 2 → (2+0)/8 = 0.25
        let p = stride_progress(12, track.start_tick, track.stride_dur, 0.0);
        assert!((p - 0.25).abs() < 1e-12);
        let pt = stride_map_point(track.from_x, track.from_y, 4.0, 4.0, p);
        assert!((pt.0 - 3.25).abs() < 1e-12);
    }

    #[test]
    fn motion_teleport_snaps_without_lerp() {
        let mut motion = Motion::default();
        let u0 = UnitDto {
            id: 7,
            side: 0,
            kind: 1,
            x: 1,
            y: 1,
            hp: 240,
            type_id: Some("MTNK".into()),
            max_hp: None,
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            air_height: 0,
            shared_control: false,
            flash_until: 0,
        };
        motion.update(&state_with(0, vec![u0.clone()]));
        let mut u1 = u0;
        let heading = motion.tracks[&7].facing;
        motion.note_warp(7, 2, 1, 1);
        u1.x = 2;
        motion.update(&state_with(1, vec![u1.clone()]));
        assert_eq!(motion.tracks[&7].facing, heading);
        assert!(!motion.tracks[&7].moving);
        u1.x = 5;
        u1.y = 1;
        u1.stride = 10;
        motion.update(&state_with(5, vec![u1]));
        let track = motion.tracks.get(&7).expect("track");
        assert_eq!(track.from_x, 5.0);
        assert_eq!(track.cell_x, 5);
        assert!(!track.moving);
        assert_eq!(track.stride_dur, 0);
        // Multi-cell snap still records travel facing from overall delta (+x).
        assert_eq!(track.facing, 2);
    }

    #[test]
    fn eight_way_travel_then_stop_keeps_facing_and_zeros_walk_frame() {
        let steps: [(i32, i32, u8); 8] = [
            (0, -1, 0),
            (1, -1, 1),
            (1, 0, 2),
            (1, 1, 3),
            (0, 1, 4),
            (-1, 1, 5),
            (-1, 0, 6),
            (-1, -1, 7),
        ];
        for (i, &(dx, dy, want_face)) in steps.iter().enumerate() {
            let mut motion = Motion::default();
            let id = 10 + i as u32;
            let u0 = infantry(id, 8, 8);
            motion.update(&state_with(0, vec![u0.clone()]));
            let mut u1 = u0.clone();
            u1.x = 8 + dx;
            u1.y = 8 + dy;
            u1.stride = 6;
            u1.stride_age = 1;
            motion.update(&state_with(4, vec![u1.clone()]));
            {
                let track = motion.tracks.get(&id).expect("moving track");
                assert_eq!(track.facing, want_face);
                assert!(track.moving);
                let (mx, my, _, face, frame) = sample_track(track, 4, 0.0, &u1);
                assert_eq!(face, want_face);
                assert!(frame > 0, "walk frame while moving");
                assert!((mx - f64::from(8)).abs() > 1e-9 || (my - f64::from(8)).abs() > 1e-9);
            }
            // Stop: same cell, stride cooldown cleared → idle stand.
            let mut u2 = u1;
            u2.stride = 0;
            u2.stride_age = 0;
            motion.update(&state_with(20, vec![u2.clone()]));
            let track = motion.tracks.get(&id).expect("idle track");
            assert!(!track.moving);
            assert_eq!(track.stride_dur, 0);
            assert_eq!(track.facing, want_face, "idle keeps last travel face");
            let (_mx, _my, _, face, frame) = sample_track(track, 20, 0.0, &u2);
            assert_eq!(face, want_face);
            assert_eq!(frame, 0, "walk frame resets on stand");
            assert_eq!(track.facing, want_face);
        }
    }

    #[test]
    fn walking_phase_survives_hidden_steps_and_interpolation_but_not_a_stop() {
        let mut motion = Motion::default();
        let mut u = infantry(3, 9, 5);
        u.stride = 25;
        u.stride_age = 24;
        let state = state_with(90, vec![u.clone()]);
        motion.sync_snapshot(&state, |_, _, _| 0, |_| Some((2, Some((77, 6)))));
        for alpha in [0.0, 0.25, 1.0] {
            let (_, _, _, facing, phase) = sample_track(&motion.tracks[&3], 90, alpha, &u);
            assert_eq!((facing, phase), (6, 78));
        }
        u.stride = 0;
        u.stride_age = 0;
        motion.sync_snapshot(
            &state_with(91, vec![u.clone()]),
            |_, _, _| 0,
            |_| Some((2, Some((78, 6)))),
        );
        assert_eq!(sample_track(&motion.tracks[&3], 91, 0.0, &u).4, 79);
        motion.update(&state_with(92, vec![u.clone()]));
        assert_eq!(sample_track(&motion.tracks[&3], 92, 0.0, &u).4, 0);
        assert_eq!(motion.tracks[&3].idle_since, 92);
    }

    #[test]
    fn stride_gap_same_cell_keeps_facing_without_walk() {
        let mut motion = Motion::default();
        let u0 = infantry(3, 2, 5);
        motion.update(&state_with(0, vec![u0.clone()]));
        let mut u1 = u0.clone();
        u1.x = 3;
        u1.y = 5;
        u1.stride = 8;
        u1.stride_age = 0;
        motion.update(&state_with(1, vec![u1.clone()]));
        assert_eq!(motion.tracks.get(&3).expect("east").facing, 2);

        // Same cell while stride still live: facing held across the cooldown gap.
        let mut u_cool = u1.clone();
        u_cool.stride = 3;
        u_cool.stride_age = 5;
        motion.update(&state_with(6, vec![u_cool.clone()]));
        {
            let track = motion.tracks.get(&3).expect("cooldown");
            assert_eq!(track.cell_x, 3);
            assert_eq!(track.facing, 2);
            let (_mx, _my, _, face, _) = sample_track(track, 6, 0.0, &u_cool);
            assert_eq!(face, 2);
        }

        // Empty stride window: still on cell, stride 0 → stand, face unchanged.
        let mut u_idle = u_cool;
        u_idle.stride = 0;
        u_idle.stride_age = 0;
        motion.update(&state_with(10, vec![u_idle.clone()]));
        let track = motion.tracks.get(&3).expect("gap");
        assert!(!track.moving);
        assert_eq!(track.stride_dur, 0);
        assert_eq!(track.facing, 2);
        let (_mx, _my, _, face, frame) = sample_track(track, 10, 0.0, &u_idle);
        assert_eq!(face, 2);
        assert_eq!(frame, 0);
    }

    #[test]
    fn batched_multi_cell_step_snaps_but_keeps_travel_facing() {
        let mut motion = Motion::default();
        let u0 = infantry(9, 4, 4);
        motion.update(&state_with(0, vec![u0.clone()]));
        // Host batch skipped intermediate cells: +2 east in one snapshot.
        let mut u1 = u0;
        u1.x = 6;
        u1.y = 4;
        u1.stride = 8;
        u1.stride_age = 2;
        motion.update(&state_with(8, vec![u1.clone()]));
        let track = motion.tracks.get(&9).expect("batch");
        assert_eq!(track.cell_x, 6);
        assert_eq!(track.cell_y, 4);
        assert_eq!(track.from_x, 6.0);
        assert_eq!(track.from_y, 4.0);
        assert!(!track.moving);
        assert_eq!(track.stride_dur, 0);
        assert_eq!(track.facing, 2);
        let (mx, my, _, face, frame) = sample_track(track, 8, 0.0, &u1);
        assert_eq!((mx, my), (6.0, 4.0));
        assert_eq!(face, 2);
        assert_eq!(frame, 0);
        assert!(is_stride_teleport(2, 0));

        // Diagonal multi-cell batch → NE facing from overall delta.
        let mut u2 = u1;
        u2.x = 8;
        u2.y = 2;
        motion.update(&state_with(9, vec![u2]));
        let track = motion.tracks.get(&9).expect("diag batch");
        assert_eq!(track.facing, 1);
        assert_eq!(track.from_x, 8.0);
        assert!(!track.moving);
    }

    #[test]
    fn target_click_flash_starts_once_and_expires() {
        let mut motion = Motion::default();
        let mut u = infantry(1, 2, 2);
        motion.update(&state_with(10, vec![u.clone()]));
        assert_eq!(motion.tracks.get(&1).expect("track").flash_start, None);

        // New valid exclusive-end pulse arms a single click play (not map duration).
        u.flash_until = 40;
        motion.update(&state_with(10, vec![u.clone()]));
        let track = motion.tracks.get(&1).expect("armed");
        assert_eq!(track.flash_start, Some(10));
        assert_eq!(track.flash_armed, 40);
        let lit = (10..20).map(|tick| flash_q8_at(10, tick) == FLASH_Q8_ON);
        assert!(lit.eq([
            true, true, false, false, true, true, false, false, false, false
        ]));
        assert!(!flash_finished(10, 16));
        assert!(flash_finished(10, 17));

        motion.update(&state_with(17, vec![u.clone()]));
        assert_eq!(motion.tracks.get(&1).expect("done").flash_start, None);

        // Same flash_until must not replay after the click anim ends.
        motion.update(&state_with(18, vec![u.clone()]));
        assert_eq!(motion.tracks.get(&1).expect("no replay").flash_start, None);
    }

    #[test]
    fn each_restored_dose_restarts_the_flash_of_a_live_track() {
        let mut motion = Motion::default();
        let u = infantry(1, 2, 2);
        motion.note_restored(1, 9);
        assert!(motion.tracks.is_empty());
        motion.update(&state_with(10, vec![u.clone()]));
        for tick in [10, 13] {
            motion.note_restored(1, tick);
            let land = flat_land();
            let pose = |now| {
                motion.poses(&state_with(now, vec![u.clone()]), &land, (0, 0), 0.0)[0].flash_q8
            };
            assert_eq!(
                [pose(tick), pose(tick + 2), pose(tick + 4)],
                [FLASH_Q8_ON, 0, FLASH_Q8_ON]
            );
        }
        motion.update(&state_with(20, vec![u]));
        assert_eq!(motion.tracks[&1].flash_start, None);
    }

    #[test]
    fn target_click_same_until_and_in_flight_do_not_reset() {
        let mut motion = Motion::default();
        let mut u = infantry(2, 1, 1);
        u.flash_until = 30;
        motion.update(&state_with(5, vec![u.clone()]));
        assert_eq!(motion.tracks.get(&2).expect("start").flash_start, Some(5));

        // Identical pulse while running: keep original start.
        motion.update(&state_with(6, vec![u.clone()]));
        assert_eq!(motion.tracks.get(&2).expect("same").flash_start, Some(5));

        // Later exclusive end of the same kind: remember but do not restart.
        u.flash_until = 50;
        motion.update(&state_with(7, vec![u.clone()]));
        let track = motion.tracks.get(&2).expect("extend");
        assert_eq!(track.flash_start, Some(5));
        assert_eq!(track.flash_armed, 50);
    }

    #[test]
    fn target_click_missed_expired_and_dead_never_show() {
        let mut motion = Motion::default();
        // Missed: first sight after exclusive end → no arm.
        let mut missed = infantry(3, 0, 0);
        missed.flash_until = 8;
        motion.update(&state_with(8, vec![missed]));
        assert_eq!(motion.tracks.get(&3).expect("missed").flash_start, None);
        assert_eq!(motion.tracks.get(&3).expect("missed").flash_armed, 0);

        // Dead unit with a live until: track may exist from prior life, but no arm.
        let mut live = infantry(4, 4, 4);
        motion.update(&state_with(1, vec![live.clone()]));
        live.hp = 0;
        live.flash_until = 20;
        motion.update(&state_with(2, vec![live.clone()]));
        assert_eq!(motion.tracks.get(&4).expect("dead").flash_start, None);

        // poses skips hp<=0 even if a start were somehow set.
        live.hp = 0;
        let land = flat_land();
        let poses = motion.poses(&state_with(2, vec![live]), &land, (0, 0), 0.0);
        assert!(poses.iter().all(|p| p.id != 4));

        // Invisible: leave the snapshot mid-flash → track dropped (no ghost).
        let mut shown = infantry(7, 2, 2);
        shown.flash_until = 80;
        motion.update(&state_with(30, vec![shown.clone()]));
        assert!(motion.tracks.get(&7).expect("shown").flash_start.is_some());
        motion.update(&state_with(31, vec![]));
        assert!(!motion.tracks.contains_key(&7));
        // Reappear after expiry with stale until → still no flash.
        shown.flash_until = 31;
        motion.update(&state_with(32, vec![shown]));
        assert_eq!(motion.tracks.get(&7).expect("reappear").flash_start, None);
    }

    #[test]
    fn target_click_skip_frames_and_stopped_clock() {
        let mut motion = Motion::default();
        let mut u = infantry(5, 3, 3);
        u.flash_until = 100;
        motion.update(&state_with(0, vec![u.clone()]));
        assert_eq!(motion.tracks.get(&5).expect("arm").flash_start, Some(0));

        // Skip several ticks in one update: absolute start keeps phase.
        motion.update(&state_with(5, vec![u.clone()]));
        assert_eq!(motion.tracks.get(&5).expect("skip").flash_start, Some(0));
        // Two of seven steps remain: the second lit pair.
        assert_eq!(flash_q8_at(0, 5), FLASH_Q8_ON);

        // Stop-clock: same tick again does not advance or restart.
        motion.update(&state_with(5, vec![u.clone()]));
        assert_eq!(motion.tracks.get(&5).expect("pause").flash_start, Some(0));
        let land = flat_land();
        let poses = motion.poses(&state_with(5, vec![u.clone()]), &land, (0, 0), 0.0);
        assert_eq!(poses[0].flash_q8, FLASH_Q8_ON);

        // New pulse after finish.
        motion.update(&state_with(12, vec![u.clone()]));
        assert_eq!(motion.tracks.get(&5).expect("ended").flash_start, None);
        u.flash_until = 200;
        motion.update(&state_with(13, vec![u]));
        assert_eq!(motion.tracks.get(&5).expect("rearm").flash_start, Some(13));
    }

    #[test]
    fn target_click_poses_expose_flash_q8_for_body_blit() {
        let mut motion = Motion::default();
        let mut u = infantry(6, 1, 1);
        u.flash_until = 60;
        motion.update(&state_with(20, vec![u.clone()]));
        let land = flat_land();
        let on = motion.poses(&state_with(20, vec![u.clone()]), &land, (0, 0), 0.0);
        assert_eq!(on[0].flash_q8, FLASH_Q8_ON);
        let off = motion.poses(&state_with(23, vec![u]), &land, (0, 0), 0.0);
        assert_eq!(off[0].flash_q8, 0);
    }

    #[test]
    fn update_same_tick_remove_reappear_clears_flash() {
        let mut motion = Motion::default();
        let mut u = infantry(11, 2, 2);
        u.flash_until = 80;
        // Arm a click play, then drop from fog at the same sim tick.
        motion.update(&state_with(15, vec![u.clone()]));
        assert_eq!(motion.tracks.get(&11).expect("armed").flash_start, Some(15));
        assert_eq!(motion.tracks.get(&11).expect("armed").flash_armed, 80);
        motion.update(&state_with(15, vec![]));
        assert!(!motion.tracks.contains_key(&11));

        // Reappear same tick: recycled id must not inherit the prior flash play.
        // Stale exclusive end equal to current tick is not live (`flash_until > tick`).
        u.flash_until = 15;
        motion.update(&state_with(15, vec![u.clone()]));
        let track = motion.tracks.get(&11).expect("reappear");
        assert_eq!(track.flash_start, None);
        assert_eq!(track.flash_armed, 0);
        assert_eq!(track.cell_x, 2);
        assert_eq!(track.cell_y, 2);

        // A fresh live pulse after recycle still arms normally.
        u.flash_until = 90;
        motion.update(&state_with(15, vec![u]));
        assert_eq!(motion.tracks.get(&11).expect("rearm").flash_start, Some(15));
        assert_eq!(motion.tracks.get(&11).expect("rearm").flash_armed, 90);
    }

    #[test]
    fn update_case_only_type_id_keeps_track_and_string() {
        let mut motion = Motion::default();
        let mut u = infantry(12, 4, 4);
        u.type_id = Some("E1".into());
        motion.update(&state_with(1, vec![u.clone()]));
        let ptr_before = motion.tracks.get(&12).expect("spawn").type_id.as_ptr();
        let face_before = motion.tracks.get(&12).expect("spawn").facing;

        // Case-only change: no morph reset; reuse stored uppercase String.
        u.type_id = Some("e1".into());
        motion.update(&state_with(2, vec![u.clone()]));
        let track = motion.tracks.get(&12).expect("same");
        assert_eq!(track.type_id, "E1");
        assert_eq!(track.type_id.as_ptr(), ptr_before);
        assert_eq!(track.facing, face_before);
        assert!(!track.moving);
        assert_eq!(track.flash_start, None);

        // Whitespace-trimmed equivalent also keeps the buffer.
        u.type_id = Some("  E1  ".into());
        motion.update(&state_with(3, vec![u]));
        let track = motion.tracks.get(&12).expect("trim");
        assert_eq!(track.type_id.as_ptr(), ptr_before);
        assert_eq!(track.type_id, "E1");
    }

    #[test]
    fn update_real_morph_resets_pose_and_flash() {
        let mut motion = Motion::default();
        let mut u = infantry(13, 3, 3);
        u.flash_until = 50;
        motion.update(&state_with(5, vec![u.clone()]));
        // Start a stride so morph must clear walk state.
        u.x = 4;
        u.stride = 6;
        u.stride_age = 0;
        u.flash_until = 50;
        motion.update(&state_with(6, vec![u.clone()]));
        {
            let track = motion.tracks.get(&13).expect("moving");
            assert!(track.moving);
            assert_eq!(track.facing, 2);
            assert_eq!(track.flash_start, Some(5));
            assert_eq!(track.type_id, "E1");
        }

        // Real type change: snap pose (no inherited walk/flash start); store new name.
        // Live `flash_until` is re-evaluated on the fresh Track (new start, not old).
        u.type_id = Some("e2".into());
        u.stride = 0;
        u.stride_age = 0;
        u.flash_until = 50;
        motion.update(&state_with(7, vec![u.clone()]));
        let track = motion.tracks.get(&13).expect("morph");
        assert_eq!(track.type_id, "E2");
        assert_eq!(track.cell_x, 4);
        assert_eq!(track.from_x, 4.0);
        assert!(!track.moving);
        assert_eq!(track.stride_dur, 0);
        assert_eq!(track.facing, 0); // snap facing; scene facing already consumed
        assert_eq!(track.flash_start, Some(7));
        assert_eq!(track.flash_armed, 50);

        // Kind change alone is also a recycle/morph.
        u.kind = 1;
        u.flash_until = 50;
        motion.update(&state_with(8, vec![u]));
        let track = motion.tracks.get(&13).expect("kind morph");
        assert_eq!(track.kind, 1);
        assert_eq!(track.type_id, "E2");
        assert_eq!(track.facing, 0);
        assert!(!track.moving);
        // Fresh snap then re-arm from the still-live until (start is morph tick).
        assert_eq!(track.flash_start, Some(8));
        assert_eq!(track.flash_armed, 50);
    }

    #[test]
    fn update_march_keeps_click_flash_overlay() {
        let mut motion = Motion::default();
        let mut u = infantry(14, 5, 5);
        motion.update(&state_with(10, vec![u.clone()]));

        // Click highlight while standing.
        u.flash_until = 40;
        motion.update(&state_with(10, vec![u.clone()]));
        assert_eq!(motion.tracks.get(&14).expect("flash").flash_start, Some(10));

        // Begin east stride without resetting the in-flight click play.
        u.x = 6;
        u.stride = 8;
        u.stride_age = 0;
        motion.update(&state_with(11, vec![u.clone()]));
        let track = motion.tracks.get(&14).expect("march");
        assert!(track.moving);
        assert_eq!(track.facing, 2);
        assert_eq!(track.flash_start, Some(10));
        assert_eq!(track.flash_armed, 40);
        assert_eq!(flash_q8_at(10, 11), FLASH_Q8_ON);

        let land = flat_land();
        let poses = motion.poses(&state_with(11, vec![u.clone()]), &land, (0, 0), 0.0);
        assert_eq!(poses.len(), 1);
        assert_eq!(poses[0].flash_q8, FLASH_Q8_ON);
        assert!(poses[0].frame > 0, "walk frame while marching");
        assert_eq!(poses[0].facing, 2);

        // Mid-stride progress still overlays the same click phase.
        let (_mx, _my, _, face, frame) = sample_track(track, 11, 0.0, &u);
        assert_eq!(face, 2);
        assert!(frame > 0);
        assert_eq!(flash_q8_at(10, 13), 0); // restore slot under the stride
    }

    #[test]
    fn doorway_birth_skips_door_lerps_from_real_door() {
        let mut motion = Motion::default();
        // Host noted the barracks door; first sample already at exterior mid-stride.
        motion.note_doorway_births([(21, 7, 5)]);
        let mut u = infantry(21, 7, 6);
        u.stride = 8;
        u.stride_age = 2;
        motion.update(&state_with(20, vec![u.clone()]));
        let track = motion.tracks.get(&21).expect("exit");
        assert_eq!(track.from_x, 7.0);
        assert_eq!(track.from_y, 5.0);
        assert_eq!(track.cell_x, 7);
        assert_eq!(track.cell_y, 6);
        assert_eq!(track.start_tick, 18);
        assert_eq!(track.stride_dur, 8);
        assert!(track.moving);
        assert_eq!(track.facing, 4); // south door→exterior
        assert!(!motion.doorway_births.contains_key(&21));

        let p = stride_progress(20, track.start_tick, track.stride_dur, 0.0);
        assert!((p - 0.25).abs() < 1e-12);
        let (mx, my, _, face, frame) = sample_track(track, 20, 0.0, &u);
        assert!((mx - 7.0).abs() < 1e-12);
        assert!((my - 5.25).abs() < 1e-12, "must not flash at exterior y=6");
        assert_eq!(face, 4);
        assert!(frame > 0);
    }

    #[test]
    fn doorway_birth_idle_outside_catch_up_and_opening_untouched() {
        let mut motion = Motion::default();
        // Opening escort: no doorway note → snap at cell (no fake door walk).
        motion.update(&state_with(0, vec![infantry(1, 3, 3)]));
        let open = motion.tracks.get(&1).expect("opening");
        assert_eq!(open.from_x, 3.0);
        assert_eq!(open.from_y, 3.0);
        assert!(!open.moving);
        assert_eq!(open.stride_dur, 0);

        // Trained infantry first seen idle outside after skipping the whole exit.
        motion.note_doorway_births([(22, 7, 5)]);
        motion.update(&state_with(40, vec![infantry(22, 7, 6)]));
        let track = motion.tracks.get(&22).expect("catch-up");
        assert_eq!((track.from_x, track.from_y), (7.0, 5.0));
        assert_eq!((track.cell_x, track.cell_y), (7, 6));
        assert_eq!(track.start_tick, 40);
        assert_eq!(track.stride_dur, 1);
        assert!(track.moving);
        assert_eq!(track.facing, 4);
        let (mx, my, _, _, _) = sample_track(track, 40, 0.0, &infantry(22, 7, 6));
        assert!((mx - 7.0).abs() < 1e-12);
        assert!((my - 5.0).abs() < 1e-12, "alpha 0 starts on the door");
    }

    #[test]
    fn doorway_birth_still_on_door_and_non_adjacent_snap() {
        let mut motion = Motion::default();
        // First sample still on the door: ordinary snap, birth consumed.
        motion.note_doorway_births([(23, 7, 5)]);
        motion.update(&state_with(1, vec![infantry(23, 7, 5)]));
        let at_door = motion.tracks.get(&23).expect("door");
        assert_eq!(at_door.from_x, 7.0);
        assert_eq!(at_door.from_y, 5.0);
        assert!(!at_door.moving);
        assert!(!motion.doorway_births.contains_key(&23));

        // Non-adjacent first sight: refuse slide, snap at cell.
        motion.note_doorway_births([(24, 7, 5)]);
        motion.update(&state_with(2, vec![infantry(23, 7, 5), infantry(24, 9, 6)]));
        let far = motion.tracks.get(&24).expect("far");
        assert_eq!(far.from_x, 9.0);
        assert_eq!(far.from_y, 6.0);
        assert!(!far.moving);
        assert_eq!(far.stride_dur, 0);

        // Note after track exists is ignored (no stale re-seed on reappear).
        motion.note_doorway_births([(23, 0, 0)]);
        assert!(!motion.doorway_births.contains_key(&23));
    }

    fn infantry(id: u32, x: i32, y: i32) -> UnitDto {
        UnitDto {
            id,
            side: 0,
            kind: 0,
            x,
            y,
            hp: 100,
            type_id: Some("E1".into()),
            max_hp: Some(100),
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            air_height: 0,
            shared_control: false,
            flash_until: 0,
        }
    }

    fn flat_land() -> Terrain {
        crate::terrain::test_terrain_with_map(
            16,
            16,
            [0, 0, 14, 14],
            vec![(1, 1, 0, 0), (2, 2, 0, 0), (3, 3, 0, 0), (4, 4, 0, 0)],
        )
    }

    fn vehicle(id: u32, x: i32, y: i32) -> UnitDto {
        UnitDto {
            kind: KIND_VEHICLE,
            type_id: Some("MTNK".into()),
            ..infantry(id, x, y)
        }
    }

    #[test]
    fn air_height_lifts_the_pick_point_and_preserves_ground_projection() {
        let motion = Motion::default();
        let land = flat_land();
        let mut aircraft = vehicle(1, 4, 4);
        let cam = (10, 60);
        let (x, y) = map_to_screen(&land, 4.0, 4.0, cam, 0.0);
        for height in [0, 10, 500, 750, 0] {
            aircraft.air_height = height;
            let state = state_with(1, vec![aircraft.clone()]);
            let pose = motion.poses(&state, &land, cam, 0.0)[0];
            assert_eq!((pose.x, pose.y + air_lift(height)), (x, y));
        }
        assert_eq!(air_lift(500), 72);
        assert_eq!(air_lift(750), 108);
    }

    #[test]
    fn hover_rounds_the_combined_height_without_sliding_the_shadow_or_pointer_cell() {
        let motion = Motion::default();
        let land =
            crate::terrain::test_terrain_with_map(16, 16, [0, 0, 14, 14], vec![(4, 5, 2, 0)]);
        let state = state_with(1, vec![vehicle(1, 4, 5)]);
        let grounded = motion.poses(&state, &land, (0, 0), 1.0)[0];
        for (clearance, lift) in [(0, 0), (53, 7), (81, 11), (82, 12), (103, 15)] {
            let mut pose = grounded;
            pose.apply_hover(208, clearance);
            assert_eq!(pose.y, grounded.y - lift);
            assert_eq!(pose.y + pose.shadow_drop, grounded.y);
            assert_eq!(
                pose.y + pose.cell_offset.1,
                grounded.y + grounded.cell_offset.1
            );
            assert_eq!(pose.surface, grounded.surface);
        }
    }

    #[test]
    fn waypoint_and_standing_use_the_same_subcell_height_as_the_last_stride() {
        let mut motion = Motion::default();
        let land = flat_land();
        let mut u = infantry(1, 4, 4);
        let mut points = Vec::new();
        for (tick, stride, age) in [(4, 3, Some(2)), (5, 0, Some(3)), (6, 0, None)] {
            u.stride = stride;
            let state = state_with(tick, vec![u.clone()]);
            motion.sync_snapshot(&state, |_, _, _| 0, |_| Some((2, age.map(|n| (n, 2)))));
            let pose = motion.sample_poses(
                &state,
                &land,
                (0, 0),
                1.0,
                |_, _, _| 0,
                |_| Some(([(64, -64); 2], Some([52, 52]))),
            )[0];
            assert_eq!(pose.frame != 0, age.is_some());
            points.push((pose.x, pose.y));
        }
        assert_eq!(points, [(ORIGIN_X + 15, ORIGIN_Y + 112); 3]);
    }

    #[test]
    fn opening_infantry_have_distinct_pick_points_and_keep_them_until_departure() {
        let mut motion = Motion::default();
        let land = flat_land();
        let state = state_with(
            0,
            vec![infantry(1, 4, 4), infantry(2, 4, 4), infantry(3, 4, 4)],
        );
        motion.sync_snapshot(&state, |_, _, _| 0, |id| Some((id as u8 + 1, None)));
        let (cx, cy) = map_to_screen(&land, 4.0, 4.0, (0, 0), 0.0);
        let poses = motion.poses(&state, &land, (0, 0), 0.0);
        assert_eq!(
            poses
                .iter()
                .map(|p| (p.x - cx, p.y - cy))
                .collect::<Vec<_>>(),
            [(15, 0), (-15, 0), (0, 7)]
        );
        for pose in &poses {
            assert_eq!(
                (pose.x + pose.cell_offset.0, pose.y + pose.cell_offset.1),
                (cx, cy)
            );
        }
        let mut walker = infantry(1, 5, 4);
        walker.stride = 4;
        let moving = state_with(1, vec![walker]);
        motion.sync_snapshot(&moving, |_, _, _| 0, |_| Some((4, None)));
        let start = motion.poses(&moving, &land, (0, 0), 0.0)[0];
        assert_eq!((start.x, start.y), (poses[0].x, poses[0].y));
        let track = &motion.tracks[&1];
        assert_eq!(track.spot_offset(3, 0.0), (7, 3));
        assert_eq!(track.spot_offset(5, 0.0), (0, 7));
    }

    #[test]
    fn airborne_infantry_use_absolute_height_and_truncate_before_camera_translation() {
        let motion = Motion::default();
        let land =
            crate::terrain::test_terrain_with_map(16, 16, [0, 0, 14, 14], vec![(4, 5, 2, 0)]);
        let mut foot = infantry(1, 4, 5);
        foot.air_height = 60;
        let state = state_with(1, vec![foot]);
        let pose = motion.sample_poses(
            &state,
            &land,
            (0, 0),
            0.,
            |_, _, _| 0,
            |_| Some(([(0, 1); 2], None)),
        )[0];
        assert_eq!((pose.x, pose.y), (ORIGIN_X - 30, ORIGIN_Y + 135 - 38));
        assert_eq!(pose.y + pose.shadow_drop, ORIGIN_Y + 105);
    }

    #[test]
    fn horizontal_projection_is_symmetric_across_the_map_diagonal() {
        let land = flat_land();
        for floor in [None, Some([0, 0])] {
            for direction in [-1, 1] {
                let x = 4.0 + f64::from(direction * 28) / 256.0;
                let projected = drive_to_screen(&land, (x, 4.0), floor, 0.0, (91, 37), 0.0);
                assert_eq!(projected.0, ORIGIN_X - 91 + direction * 3);
            }
        }
    }

    #[test]
    fn drive_uses_fractional_offsets_before_a_grid_step() {
        let mut motion = Motion::default();
        let land = flat_land();
        let state = state_with(8, vec![vehicle(1, 4, 4)]);
        motion.update(&state);
        let cam = (123, 91);
        let (cx, cy) = map_to_screen(&land, 4.0, 4.0, cam, 0.0);
        let sample = |alpha| {
            let pose = motion.sample_poses(
                &state,
                &land,
                cam,
                alpha,
                |_, _, _| 0,
                |_| Some(([(1, -25), (2, -50)], None)),
            )[0];
            (pose.x - cx, pose.y - cy)
        };
        assert_eq!(sample(0.0), (3, -2));
        assert_eq!(sample(0.5), (4, -3));
        assert_eq!(sample(1.0), (6, -3));
        assert_eq!(sample(f64::NAN), sample(0.0));
        assert_eq!(sample(1.5), sample(1.0));
        let standalone = motion.poses(&state, &land, cam, 0.5)[0];
        assert_eq!((standalone.x, standalone.y), (cx, cy));
    }

    #[test]
    fn drive_crosses_cell_boundaries_without_reapplying_stride() {
        let mut motion = Motion::default();
        let land = flat_land();
        let before = state_with(20, vec![vehicle(1, 4, 4)]);
        motion.update(&before);
        let end = motion.sample_poses(
            &before,
            &land,
            (0, 0),
            1.0,
            |_, _, _| 0,
            |_| Some(([(0, -235), (0, -261)], None)),
        )[0];
        let mut next = vehicle(1, 4, 3);
        next.stride = 8;
        let after = state_with(21, vec![next]);
        motion.update(&after);
        let start = motion.sample_poses(
            &after,
            &land,
            (0, 0),
            0.0,
            |_, _, _| 0,
            |_| Some(([(0, -5), (0, -31)], None)),
        )[0];
        assert_eq!((end.x, end.y), (start.x, start.y));
        assert!(start.frame > 0);
        assert_eq!(start.facing, 0);
        let (cx, cy) = map_to_screen(&land, 4.0, 3.0, (0, 0), 0.0);
        assert_eq!((start.x - cx, start.y - cy), (0, -1));
    }

    #[test]
    fn vehicle_pick_tracks_the_painted_cell_on_both_diagonal_approaches() {
        let land = flat_land();
        let cam = (10, 60);
        let center = map_to_screen(&land, 4.0, 4.0, cam, 0.0);
        let motion = Motion::default();
        let state = state_with(5, vec![vehicle(1, 4, 4)]);
        for dir in [-1i16, 1] {
            let offsets = [(176 * dir, -176 * dir), (112 * dir, -112 * dir)];
            let sample = |alpha| {
                motion.sample_poses(
                    &state,
                    &land,
                    cam,
                    alpha,
                    |_, _, _| 0,
                    |_| Some((offsets, None)),
                )[0]
            };
            let before = sample(0.25);
            let after = sample(1.0);
            let hit = |p: &Pose| {
                crate::input::ground_hit(p, center.0 - 11, center.1 - 5, (1, 1)).is_some()
            };
            assert!(!hit(&before), "the reserved cell is still empty");
            assert!(hit(&after), "the hull crossed into the cursor cell");
            assert_eq!(
                before.x + before.cell_offset.0,
                center.0 + i32::from(dir) * 60
            );
            assert_eq!(after.x + after.cell_offset.0, center.0);
        }
    }

    #[test]
    fn diagonal_vehicle_keeps_the_departure_surface_at_the_shared_corner() {
        let land = flat_land();
        for (dx, dy) in [(1, -1), (-1, 1), (1, 1), (-1, -1)] {
            let start = (4 - dx, 4 - dy);
            let mut motion = Motion::default();
            let before = state_with(1, vec![vehicle(1, start.0, start.1)]);
            motion.update_with_deck_fn(&before, |_, _, _| 4);
            let mut unit = vehicle(1, 4, 4);
            unit.stride = 15;
            let state = state_with(2, vec![unit]);
            motion.update_with_deck_fn(&state, |_, _, _| 0);
            for (from, to, frac, cell) in [
                (129, 127, 0.0, start),
                (129, 127, 0.5, start),
                (128, 110, 0.0, start),
                (129, 127, 1.0, (4, 4)),
            ] {
                let sample = |k| ((-dx * k) as i16, (-dy * k) as i16);
                let pose = motion.sample_poses(
                    &state,
                    &land,
                    (0, 0),
                    frac,
                    |_, _, _| 0,
                    |_| Some(([sample(from), sample(to)], None)),
                )[0];
                let surface = pose.surface.unwrap();
                assert_eq!(surface.xy, cell, "heading {dx},{dy} from {from} at {frac}");
                assert_eq!(surface.lift, if cell == start { 4 } else { 0 });
            }
        }
    }

    #[test]
    fn vehicle_pick_keeps_the_departure_layer_until_the_half_cell_boundary() {
        let land = flat_land();
        for lift in [0u8, 4] {
            let mut motion = Motion::default();
            let before = state_with(1, vec![vehicle(1, 3, 4)]);
            motion.update_with_deck_fn(&before, |_, _, _| lift);
            let mut unit = vehicle(1, 4, 4);
            unit.stride = 8;
            let state = state_with(2, vec![unit]);
            motion.update_with_deck_fn(&state, |_, _, _| 0);
            let center = |alpha| {
                let pose = motion.sample_poses(
                    &state,
                    &land,
                    (0, 0),
                    alpha,
                    |_, _, _| 0,
                    |_| Some(([(-129, 0), (-127, 0)], Some([104 * i32::from(lift), 0]))),
                )[0];
                (pose.x + pose.cell_offset.0, pose.y + pose.cell_offset.1)
            };
            assert_eq!(
                center(0.0),
                map_to_screen(&land, 3.0, 4.0, (0, 0), f64::from(lift))
            );
            assert_eq!(center(0.5), map_to_screen(&land, 4.0, 4.0, (0, 0), 0.0));
        }
    }

    #[test]
    fn walking_infantry_pick_crosses_the_edge_with_the_displayed_foot() {
        let mut rider = infantry(1, 4, 4);
        rider.stride = 8;
        let land = flat_land();
        let state = state_with(1, vec![rider]);
        for (fraction, cx) in [(0.0, 3), (0.25, 3), (0.5, 4), (1.0, 4)] {
            let pose = Motion::default().sample_poses(
                &state,
                &land,
                (0, 0),
                fraction,
                |_, _, _| 0,
                |_| Some(([(-200, 64), (-56, 64)], None)),
            )[0];
            assert_eq!(pose.surface.unwrap().xy, (cx, 4));
            assert_eq!(
                (pose.x + pose.cell_offset.0, pose.y + pose.cell_offset.1),
                map_to_screen(&land, f64::from(cx), 4.0, (0, 0), 0.0)
            );
        }
    }

    #[test]
    fn drive_keeps_deck_and_walk_while_missing_samples_keep_the_snap() {
        let mut motion = Motion::default();
        let land = flat_land();
        motion.update(&state_with(0, vec![vehicle(1, 3, 4), vehicle(2, 1, 1)]));
        let mut moving = vehicle(1, 4, 4);
        moving.stride = 8;
        moving.stride_age = 4;
        moving.flash_until = 16;
        let mut dead = vehicle(4, 4, 4);
        dead.hp = 0;
        let state = state_with(5, vec![moving, vehicle(2, 6, 5), infantry(3, 4, 4), dead]);
        motion.update_with_deck_fn(&state, |id, _, _| if id == 1 { 4 } else { 0 });
        let fallback = motion.poses(&state, &land, (0, 0), 0.0);
        let driven = motion.sample_poses(
            &state,
            &land,
            (0, 0),
            0.0,
            |_, _, _| 0,
            |id| match id {
                1 => Some(([(1, -25), (2, -50)], None)),
                2 => None,
                _ => panic!("unexpected drive lookup for {id}"),
            },
        );
        assert_eq!(driven.len(), 3);
        assert_eq!(driven[1..], fallback[1..]);
        let snapped = map_to_screen(&land, 6.0, 5.0, (0, 0), 0.0);
        assert_eq!((driven[1].x, driven[1].y), snapped);
        let (x, y) = map_to_screen(&land, 4.0, 4.0, (0, 0), 2.0);
        let (cx, cy) = map_to_screen(&land, 4.0, 4.0, (0, 0), 0.0);
        assert_eq!(
            driven[0],
            Pose {
                x: x + 3,
                y: y - 2,
                cell_offset: (cx - x - 3, cy - y + 2),
                ..fallback[0]
            }
        );
    }

    fn state_with(tick: u32, units: Vec<UnitDto>) -> BattleResponse {
        BattleResponse::State {
            tick,
            winner: None,
            units: Box::new(units),
            credits: 0,
            queue: Box::new(Vec::new()),
            remaining: 0,
            stock: false,
            shots: Box::new(Vec::new()),
            impacts: None,
            catalog: Box::new(Vec::new()),
            current: None,
            queues: None,
            power: rera21_match::battle::Power::default(),
            depleted: Box::new(Vec::new()),
            vision: None,
            mission: None,
            cargo: None,
            controls: None,
            deployed: None,
            support: None,
            descents: None,
        }
    }

    #[test]
    fn ingress_stride_poses_then_drops_without_fake_lerp() {
        // Authoritative cell step into a shelter cell, then cargo removal: Motion
        // follows stride/age while the unit is listed, and drops the track when
        // embark removes it — no invented post-embark slide.
        let mut motion = Motion::default();
        let land = flat_land();
        let mut u = infantry(30, 3, 4);
        motion.update(&state_with(0, vec![u.clone()]));
        assert!(motion.tracks.contains_key(&30));

        u.x = 4;
        u.y = 4;
        u.stride = 9;
        u.stride_age = 0;
        motion.update(&state_with(1, vec![u.clone()]));
        let track = motion.tracks.get(&30).expect("ingress");
        assert!(track.moving);
        assert_eq!(track.stride_dur, 9);
        assert_eq!((track.from_x, track.from_y), (3.0, 4.0));
        let p = stride_progress(1, track.start_tick, track.stride_dur, 0.25);
        let (mx, my) = stride_map_point(track.from_x, track.from_y, 4.0, 4.0, p);
        assert!(mx > 3.0 && mx < 4.0);
        assert_eq!(my, 4.0);
        let poses = motion.poses(&state_with(1, vec![u.clone()]), &land, (0, 0), 0.25);
        assert_eq!(poses.len(), 1);
        assert!(poses[0].frame > 0, "walk frame from real stride");

        // Embarked: unit gone from the field snapshot → track pruned, no leftover lerp.
        motion.update(&state_with(2, vec![]));
        assert!(!motion.tracks.contains_key(&30));
        let empty = motion.poses(&state_with(2, vec![]), &land, (0, 0), 0.5);
        assert!(empty.is_empty());
    }

    #[test]
    fn deck_pose_lifts_high_bridge_by_half_h_times_elev() {
        let mut motion = Motion::default();
        let land = flat_land();
        let u = infantry(1, 4, 4);
        // High-bridge deck elev 4 → 60px screen lift (same scale as cell z).
        motion.update_with_deck_fn(&state_with(0, vec![u.clone()]), |_, _, _| 4);
        let track = motion.tracks.get(&1).expect("track");
        assert_eq!(track.to_elev, 4);
        let poses = motion.poses(&state_with(0, vec![u.clone()]), &land, (0, 0), 0.0);
        let flat = map_to_screen(&land, 4.0, 4.0, (0, 0), 0.0);
        let lifted = map_to_screen(&land, 4.0, 4.0, (0, 0), 4.0);
        assert_eq!((poses[0].x, poses[0].y), lifted);
        assert_eq!(flat.1 - lifted.1, TILE_HALF_H * 4);
        assert_eq!(lifted.0, flat.0, "deck lift is vertical only");
    }

    #[test]
    fn deck_enter_and_exit_lerp_elev_with_stride() {
        let mut motion = Motion::default();
        let land = flat_land();
        let mut u = infantry(2, 3, 4);
        motion.update_with_deck_fn(&state_with(0, vec![u.clone()]), |_, _, _| 0);
        assert_eq!(motion.tracks.get(&2).expect("ground").to_elev, 0);

        // Enter high deck: ground → elev 4 across an 8-tick stride.
        u.x = 4;
        u.stride = 8;
        u.stride_age = 0;
        motion.update_with_deck_fn(&state_with(1, vec![u.clone()]), |_, _, _| 4);
        let track = motion.tracks.get(&2).expect("enter");
        assert_eq!(track.from_elev, 0);
        assert_eq!(track.to_elev, 4);
        let (_, _, mid_elev, ..) = sample_track(track, 1, 0.0, &u);
        // age 0 at start_tick 1 → progress 0; advance age via tick.
        let (_, _, half_elev, ..) = sample_track(track, 5, 0.0, &u);
        assert!((mid_elev - 0.0).abs() < 1e-9);
        assert!(
            (half_elev - 2.0).abs() < 1e-9,
            "mid-stride elev {half_elev}"
        );
        let enter_pose = {
            let (mx, my, elev, ..) = sample_track(track, 5, 0.0, &u);
            map_to_screen(&land, mx, my, (0, 0), elev)
        };
        let ground_mid = map_to_screen(&land, 3.5, 4.0, (0, 0), 0.0);
        assert_eq!(ground_mid.1 - enter_pose.1, TILE_HALF_H * 2);

        // Arrive / stand on deck, then exit back to ground.
        u.stride = 0;
        motion.update_with_deck_fn(&state_with(10, vec![u.clone()]), |_, _, _| 4);
        assert_eq!(motion.tracks.get(&2).expect("on deck").to_elev, 4);

        u.x = 3;
        u.stride = 8;
        u.stride_age = 0;
        motion.update_with_deck_fn(&state_with(11, vec![u.clone()]), |_, _, _| 0);
        let exit = motion.tracks.get(&2).expect("exit");
        assert_eq!(exit.from_elev, 4);
        assert_eq!(exit.to_elev, 0);
        let (_, _, exit_half, ..) = sample_track(exit, 15, 0.0, &u);
        assert!((exit_half - 2.0).abs() < 1e-9, "exit mid elev {exit_half}");
    }

    #[test]
    fn deck_collapse_and_under_bridge_peer_stay_at_ground() {
        let mut motion = Motion::default();
        let land = flat_land();
        // Unit on deck.
        let on_deck = infantry(3, 4, 4);
        motion.update_with_deck_fn(&state_with(0, vec![on_deck.clone()]), |id, _, _| {
            if id == 3 { 4 } else { 0 }
        });
        assert_eq!(motion.tracks.get(&3).expect("deck").to_elev, 4);

        // Collapse: same cell, match reports elev 0 → snap down (no leftover lift).
        motion.update_with_deck_fn(&state_with(1, vec![on_deck.clone()]), |_, _, _| 0);
        let collapsed = motion.tracks.get(&3).expect("collapsed");
        assert_eq!(collapsed.from_elev, 0);
        assert_eq!(collapsed.to_elev, 0);
        let pose = motion.poses(&state_with(1, vec![on_deck.clone()]), &land, (0, 0), 0.0);
        let flat = map_to_screen(&land, 4.0, 4.0, (0, 0), 0.0);
        assert_eq!((pose[0].x, pose[0].y), flat);

        // Same-cell under-deck peer never receives deck elev (id-gated lookup).
        let under = infantry(4, 4, 4);
        motion.update_with_deck_fn(
            &state_with(2, vec![on_deck.clone(), under.clone()]),
            |id, _, _| if id == 3 { 4 } else { 0 },
        );
        assert_eq!(motion.tracks.get(&3).expect("deck again").to_elev, 4);
        assert_eq!(motion.tracks.get(&4).expect("under").to_elev, 0);
        let poses = motion.poses(&state_with(2, vec![on_deck, under]), &land, (0, 0), 0.0);
        let deck_y = poses.iter().find(|p| p.id == 3).expect("deck pose").y;
        let under_y = poses.iter().find(|p| p.id == 4).expect("under pose").y;
        assert_eq!(under_y - deck_y, TILE_HALF_H * 4);
    }

    #[test]
    fn map_to_screen_deck_matches_world_z_scale() {
        let land = flat_land();
        let (x0, y0) = map_to_screen(&land, 2.0, 2.0, (0, 0), 0.0);
        let (x1, y1) = map_to_screen(&land, 2.0, 2.0, (0, 0), 4.0);
        assert_eq!(x0, x1);
        assert_eq!(y0 - y1, TILE_HALF_H * 4);
        assert_eq!(lerp_elev_u8(0, 4, 0.5), 2);
        assert_eq!(lerp_elev_u8(4, 0, 0.25), 3);
    }
}
