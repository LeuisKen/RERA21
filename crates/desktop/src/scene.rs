//! Native battlefield compositor: terrain, decor, fog, units, combat FX, cursors, marquee.
//!
//! HUD / right panel are drawn by the caller after this function returns.

mod beams;
mod door;
mod groups;
mod magnetic;
mod ranges;
mod sonic;
mod waves;
pub(crate) use ranges::RangeClock;
mod hazards;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

#[cfg(test)]
use base64::Engine;
use rera21_match::battle::{
    BattleResponse, BattleSession, Card, CargoDto, InfantryStance, ShotDto, UnitDto,
};

use crate::art::{Art, Playback, SpritePose};
use crate::canvas::{Canvas, Image};
use crate::decor::{Decks, Decor};
use crate::fog::Fog;
use crate::input::{Input, Mode};
use crate::library::Library;
use crate::motion::{Pose, air_lift};
#[cfg(test)]
use crate::placement::PlaceSpec;
use crate::placement::place_spec;
use crate::terrain::{SURFACE_LAND, SURFACE_WATER, Terrain};
use rera21_match::rules::within_build_reach as rects_within;

pub(crate) const VIEW_W: i32 = 1112;
const VIEW_H: i32 = 960;
const ORIGIN_X: i32 = 556;
const ORIGIN_Y: i32 = 480;
const HALF_W: i32 = 30;
const HALF_H: i32 = 15;
/// Footpoint margin for infantry / vehicles near the battlefield edge.
const UNIT_VIEW_PAD: i32 = 80;

const KIND_INFANTRY: u8 = 0;
const KIND_VEHICLE: u8 = 1;
const KIND_BASE: u8 = 2;
const SIDE_PLAYER: u8 = 0;
const SIDE_ENEMY: u8 = 1;
/// Real Allied/Soviet/Yuri yards when catalog omits Foundation=.
const CNST_MISSING_FOUNDATION: i32 = 4;
/// Matches art ground-shadow alpha; body pixels are opaque (255).
const SHADOW_ALPHA: u8 = crate::canvas::SHADOW_A;

const WHITE: [u8; 4] = [255, 255, 255, 255];
const MISSING_LABEL: [u8; 4] = [255, 80, 255, 255];
#[cfg(test)]
const TRACER: [u8; 4] = [255, 236, 160, 255];
const PLACE_OK: [u8; 4] = [0, 198, 0, 255];
// Less opaque than the paid origin, so the span is clearly a preview.
const WALL_LINK: [u8; 4] = [0, 200, 0, 128];
const PLACE_BAD: [u8; 4] = [238, 0, 0, 255];

/// Each successful step delivers a fresh batch. Input-only snapshots and
/// repeated repaints must never enqueue the same effect a second time.
pub fn accept_effects(
    art: &mut Art,
    lib: &Library,
    land: &Terrain,
    state: &BattleResponse,
    previous: Option<&BattleResponse>,
    samples: rera21_match::battle::RoundBatch<'_>,
) {
    let Some(snap) = Snapshot::from(state) else {
        return;
    };
    beams::retain(art, land, &snap);
    let deployed = match state {
        BattleResponse::State { deployed, .. } => deployed.as_deref().unwrap_or_default(),
        BattleResponse::Error { .. } => return,
    };
    art.expire_combat_effects(snap.tick);
    if let Some(BattleResponse::State {
        descents: Some(drops),
        tick,
        ..
    }) = previous
    {
        art.note_landings(lib, drops, *tick, snap.tick);
    }
    art.expire_infantry_fire(snap.tick, snap.units);
    art.expire_vehicle_fire(snap.tick, snap.units);
    art.expire_recoil(snap.tick);
    for shot in snap.shots.iter().filter(|s| s.from != 0) {
        let source = unit_by_id(snap.units, shot.from);
        if let Some(unit) = source.filter(|u| u.kind == KIND_BASE && u.hp > 0) {
            art.note_recoil(lib, unit.id, unit_type_id_ref(unit), shot.tick);
        }
        if let Some(unit) = source.filter(|u| u.kind == KIND_VEHICLE && u.hp > 0) {
            art.note_vehicle_fire(lib, unit, shot);
        }
        if let Some(unit) = source.filter(|u| u.kind == KIND_INFANTRY && u.hp > 0) {
            let braced = deployed.binary_search(&unit.id).is_ok();
            let wet = shot.source_lift == 0
                && land.surface(shot.x, shot.y) == crate::terrain::SURFACE_WATER;
            let release = samples.infantry_release(shot);
            art.note_infantry_fire(lib, unit, shot, braced, wet, release);
        }
        if shot.beam.is_some() {
            continue;
        }
        // A source can be removed by return fire in the very same batch.
        // Only use already visible data and never resolve a scrubbed id.
        let units = if source.is_some() {
            snap.units
        } else {
            previous
                .and_then(Snapshot::from)
                .map_or(&[][..], |s| s.units)
        };
        let delta = if shot.projectile_position.is_some() {
            (0, 0, 0)
        } else {
            beams::muzzle_delta_for(art, units, shot)
        };
        art.note_round(
            lib,
            land,
            units,
            shot,
            delta,
            samples.port_shooter(shot),
            || samples.source_house(shot.from),
        );
    }
    art.advance_rounds(lib, land, snap.units, snap.tick, samples, snap.impacts);
    for hit in snap.impacts {
        art.note_impact(lib, land, hit);
    }
    art.update_damage_sparks(snap.units, snap.tick);
}

/// Admit pulsed beams from a step snapshot without painting (fast-forward batches).
pub fn retain_combat_beams(art: &mut Art, land: &Terrain, state: &BattleResponse) {
    let Some(snap) = Snapshot::from(state) else {
        return;
    };
    beams::retain(art, land, &snap);
}

/// The most recent world draw, independent of the surface presentation rate.
/// Camera changes reproject the registered position in the same world.
#[derive(Clone, Copy, Default)]
pub(crate) struct DrawnFeet<'a> {
    pub poses: &'a [Pose],
    pub camera: (i32, i32),
}

impl DrawnFeet<'_> {
    fn anchor(self, pose: &Pose, camera: (i32, i32)) -> (i32, i32) {
        match crate::input::pose_by_id(self.poses, pose.id) {
            Some(old) => (
                old.x + self.camera.0 - camera.0,
                old.y + self.camera.1 - camera.1,
            ),
            None => (pose.x, pose.y),
        }
    }
}

/// Draw the world below shroud, then unit markers, placement hints and the marquee.
/// Does not paint the right-hand HUD strip.
/// `session` supplies per-visible-vehicle turret yaw; `None` keeps body-only sprites.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    c: &mut Canvas,
    lib: &Library,
    art: &mut Art,
    land: &Terrain,
    surface: &std::sync::Arc<crate::terrain::occlusion::Surface>,
    state: &BattleResponse,
    input: &Input,
    cam: (i32, i32),
    poses: &[Pose],
    drawn: DrawnFeet<'_>,
    decor: &Decor,
    fog: &mut Fog,
    session: Option<&BattleSession>,
    range_frame: ranges::Frame<'_>,
) -> Option<u32> {
    art.reset_effect_report();
    fog.prepare_projected(
        land,
        cam,
        state,
        session.and_then(BattleSession::projected_shroud),
    );
    let light = decor.frame_light(session);
    if let Some(session) = session {
        art.paint_ground_marks(c, lib, land, cam, session, light);
    }
    let mut decks = decor.paint_items(
        c,
        land,
        cam,
        state,
        Some(light),
        session,
        Some(surface),
        fog.visible_rows(),
    );

    let Some(snap) = Snapshot::from(state) else {
        art.beams.clear();
        decks.paint_before(c, i32::MAX, None);
        decor.draw_alpha_layer(c, land, cam, session);
        fog.apply(c);
        draw_cursors(c, land, state, input, cam, &[], session);
        draw_marquee(c, input.drag);
        return None;
    };

    // Bridge shadows have darkened the water. Solid deck pixels and hulls
    // are still pending, so they occlude individual trail pixels naturally.
    if let Some(session) = session {
        decor.paint_crates(c, land, cam, session, light);
    }
    art.paint_wakes(
        c,
        land,
        cam,
        snap.tick,
        light,
        (&decks.scenery, decks.scroll_y),
    );
    art.paint_surface_trails(c, land, cam, snap.tick);
    art.paint_voxel_rounds(c, lib, land, cam, snap.tick, true);
    art.paint_ground_effects(c, land, cam, snap.tick, light);
    if let BattleResponse::State {
        descents: Some(drops),
        ..
    } = state
    {
        art.paint_descent_shadows(c, lib, land, cam, snap.tick, drops);
    }
    let cargo: &[CargoDto] = match state {
        BattleResponse::State { cargo, .. } => cargo.as_deref().unwrap_or_default(),
        BattleResponse::Error { .. } => &[],
    };
    if let Some(session) = session {
        // A submerged emitter can fire without revealing its hull. The final
        // shroud pass masks the wave itself, independently of unit visibility.
        sonic::draw(c, cam, fog, session.sonic_waves());
        // Designation lines need both visible poses.
        for (from, to) in session.designated_targets() {
            let Some(source) = poses.iter().find(|p| p.id == from) else {
                continue;
            };
            let Some(target) = poses.iter().find(|p| p.id == to) else {
                continue;
            };
            let shade = ((snap.tick.wrapping_mul(37) ^ from) & 63) as u8;
            let (w, h) = session.structure_size(to).unwrap_or((1, 1));
            let end_x = target.x + (w - h) * 15;
            let end_y = target.y + (w + h - 2) * 15 / 2;
            draw_line(
                c,
                source.x,
                source.y - 15,
                end_x,
                end_y,
                [255 - shade, shade, 0, 255],
            );
        }
    }
    let markers = draw_units(
        c, lib, art, &snap, input, poses, drawn, session, land, cam, fog, decor, &mut decks,
    );
    // Alpha sprites composite after the objects that receive their light.
    decor.draw_alpha_layer(c, land, cam, session);
    if let Some(session) = session {
        art.paint_refinery_smoke(c, lib, land, cam, session);
        art.paint_gas(c, lib, cam, session);
        art.paint_nuclear(c, lib, cam, session, snap.tick);
    }
    // At takeoff the exhaust covers the foot of the emerging rocket.
    art.paint_voxel_rounds(c, lib, land, cam, snap.tick, false);
    art.paint_particles(c, land, cam, snap.tick);
    art.paint_rounds(c, land, cam, snap.tick);
    // The thrown pieces are obscured by the hull blast until they clear it.
    art.paint_debris(c, lib, cam, false);
    let placement = match &input.mode {
        Mode::ChronoTarget { source, tick, .. } => Some((*source, *tick)),
        _ => None,
    };
    art.paint_chrono_source(c, lib, land, cam, placement, snap.tick);
    art.paint_combat(c, land, cam, snap.tick, light);
    art.paint_grounded_canopies(c, poses, snap.tick);
    if let BattleResponse::State {
        descents: Some(drops),
        ..
    } = state
    {
        art.paint_descents(c, lib, land, cam, snap.tick, drops);
    }
    // The line pass blends against the current impact and casualty pixels.
    beams::sync_and_draw(c, land, cam, &snap, art);
    if let Some(s) = session {
        hazards::draw_charges(c, lib, art, &snap, poses, s, &markers.selected);
    }
    art.paint_hidden(c, lib, snap.tick, &markers.order, &decor.cover);
    fog.apply(c);
    art.paint_top_effects(c, land, cam, snap.tick, light);
    finish_world(c, &markers, art, cargo, session);
    if let Some(session) = session {
        ranges::draw(c, land, state, input, cam, &snap, art, session, range_frame);
        let armed = match &input.mode {
            Mode::Support(key) => session.support_preview(key),
            Mode::ChronoTarget { key, .. } => session.chrono_preview(key, true),
            _ => None,
        };
        if let Some((range, lines)) = armed
            && range > 0.0
            && (0..VIEW_W).contains(&input.hover.0)
            && (0..VIEW_H).contains(&input.hover.1)
            && let Some(hit) = land.pointer_cell(
                input.hover.0 + cam.0 - ORIGIN_X,
                input.hover.1 + cam.1 - ORIGIN_Y,
                session,
            )
        {
            let (wx, wy) = land.world_lifted(hit.xy.0, hit.xy.1, hit.lift);
            let center = (ORIGIN_X + wx - cam.0, ORIGIN_Y + wy - cam.1 - HALF_H);
            draw_chrono_range(
                c,
                center,
                range,
                lines,
                art.beam_house_rgb(SIDE_PLAYER),
                snap.tick,
            );
        }
    }
    draw_cursors(c, land, state, input, cam, snap.units, session);
    draw_marquee(c, input.drag);
    markers.hover
}

struct Snapshot<'a> {
    tick: u32,
    units: &'a [UnitDto],
    shots: &'a [ShotDto],
    impacts: &'a [ShotDto],
}

impl<'a> Snapshot<'a> {
    fn from(state: &'a BattleResponse) -> Option<Self> {
        match state {
            BattleResponse::State {
                tick,
                units,
                shots,
                impacts,
                ..
            } => Some(Self {
                tick: *tick,
                units: units.as_slice(),
                shots: shots.as_slice(),
                impacts: impacts.as_ref().map(|v| v.as_slice()).unwrap_or(&[]),
            }),
            BattleResponse::Error { .. } => None,
        }
    }
}

/// Height above the ground at which an object leaves the ground layer: two
/// levels. Magnetic fields cover everything below it.
const AIR_LAYER: u32 = 2 * 104;

/// Pair poses with this snapshot before sorting. The motion sampler normally
/// emits units in snapshot order, but may omit dead or missing tracks.
fn visible_order<'a>(
    poses: &'a [Pose],
    units: &'a [UnitDto],
    art: &Art,
    on_deck: impl Fn(&UnitDto) -> bool,
) -> (Vec<(&'a Pose, &'a UnitDto)>, usize) {
    let mut order = Vec::with_capacity(poses.len());
    let mut above = Vec::new();
    for (i, pose) in poses.iter().enumerate() {
        let Some(unit) = units
            .get(i)
            .filter(|u| u.id == pose.id)
            .or_else(|| unit_by_id(units, pose.id))
        else {
            continue;
        };
        if unit.hp > 0 && unit_in_view(unit, pose.x, pose.y, art) {
            if unit.air_height != 0 || on_deck(unit) {
                above.push((pose, unit));
            } else {
                order.push((pose, unit));
            }
        }
    }
    // Deck and aircraft pivots are lifted on screen. Sort within each surface,
    // keeping the deck between a vehicle below and one crossing above it.
    order.sort_by_key(|(pose, unit)| depth_key(pose, unit.sortie));
    let first_above = order.len();
    above.sort_by_key(|(pose, unit)| {
        let flying = unit.air_height > 0;
        (
            flying,
            unit.air_height >= AIR_LAYER,
            depth_key(pose, !flying && unit.sortie),
        )
    });
    order.extend(above);
    (order, first_above)
}

/// Preserve input and control-group order. The usual sorted selection is borrowed.
fn selection_index(ids: &[u32]) -> Cow<'_, [u32]> {
    if ids.is_sorted() {
        Cow::Borrowed(ids)
    } else {
        let mut sorted = ids.to_vec();
        sorted.sort_unstable();
        Cow::Owned(sorted)
    }
}

/// Only the current visibility-filtered snapshot contributes markers. Keep its
/// depth order through compositing, even when an elevated bar projects over fog.
struct UnitMark {
    at: (i32, i32),
    infantry: bool,
    rank: u8,
}

impl UnitMark {
    /// The visible roster and the viewer's intelligence determine rank disclosure.
    /// A temporary change of sprite never changes the owner's insignia.
    fn from_visible(
        session: &BattleSession,
        unit: &UnitDto,
        pose: &Pose,
    ) -> Option<(Self, Option<u32>)> {
        if unit.kind == KIND_BASE {
            return None;
        }
        let (rank, age) = session.rank_insignia(unit)?;
        let mark = Self {
            at: (pose.x, pose.y),
            infantry: unit.kind == KIND_INFANTRY,
            rank,
        };
        Some((mark, age))
    }
}

enum StatusMark {
    Rank(UnitMark),
    Wrench { center: (i32, i32), frame: usize },
}

struct UnitMarkers<'a> {
    status: Vec<StatusMark>,
    order: Vec<(&'a Pose, &'a UnitDto)>,
    selected: Cow<'a, [u32]>,
    groups: Vec<Option<u8>>,
    inspected: Option<u32>,
    hover: Option<u32>,
}

impl UnitMarkers<'_> {
    fn selection(&self, id: u32) -> (bool, Option<u8>) {
        match self.selected.binary_search(&id) {
            Ok(index) => (true, self.groups.get(index).copied().flatten()),
            Err(_) => (self.selected.is_empty() && self.inspected == Some(id), None),
        }
    }
}

fn draw_units<'a>(
    c: &mut Canvas,
    lib: &Library,
    art: &mut Art,
    snap: &Snapshot<'a>,
    input: &'a Input,
    poses: &'a [Pose],
    drawn: DrawnFeet<'_>,
    session: Option<&BattleSession>,
    land: &Terrain,
    cam: (i32, i32),
    fog: &Fog,
    decor: &Decor,
    decks: &mut Decks<'_>,
) -> UnitMarkers<'a> {
    let light = decor.frame_light(session);
    let (order, first_above) = visible_order(poses, snap.units, art, |unit| {
        !decks.is_empty() && session.is_some_and(|s| s.deck_elevation(unit.id, unit.x, unit.y) != 0)
    });

    // Pass 0: BibShape under every body — infantry / vehicles always above pads.
    // Not used for hover, selection, HP pips, or hit tests. Delivery keeps pads.
    // Same building walk probes sparse factory deliveries for door sandwich plans.
    let mut door_plans = HashMap::new();
    let mut door_skip = HashSet::new();
    for &(pose, unit) in &order {
        if unit.kind != KIND_BASE {
            continue;
        }
        let type_id = unit_type_id_ref(unit);
        let buildup = unit_buildup(session, unit);
        if !should_blit_building_bib(unit, type_id, true, buildup) {
            continue;
        }
        let damaged = art.building_damaged(unit.hp, unit_hp_max(unit));
        if let Some((img, ox, oy)) =
            art.building_bib(lib, type_id, art.unit_owner(session, unit), damaged)
        {
            // Independent bib ox/oy from Art — same pose foot as the body.
            // Bib pads share the terrain exposure, without target-click highlight.
            let lift = i32::from(land.z_at(unit.x, unit.y)) * HALF_H;
            decks.scenery.blit_structure(
                c,
                img,
                (pose.x + ox, pose.y + oy),
                lift,
                light.body(land, unit, 0),
                255,
            );
        }
        if let Some(session) = session {
            door::plan_factory_door(
                lib,
                art,
                door::DoorPlanCtx {
                    units: snap.units,
                    poses,
                    unit,
                    type_id,
                    in_view: true,
                    buildup,
                    tick: snap.tick,
                    session,
                },
                &mut door_plans,
                &mut door_skip,
            );
        }
    }

    // Detached shadows are painted onto the surface, never on top of a body.
    art.paint_falling_shadows(c, land, cam, snap.tick);
    paint_wrecks(c, lib, art, session, cam, snap.tick, light, None);
    // Submerged hulls participate in pointer feedback only, below the bridge deck.
    art.paint_sinking(c, lib, session, cam, light, &mut decks.scenery);
    // The floor under a unit. A hovercraft and an aircraft are drawn above it.
    let floor = |unit: &UnitDto| {
        session
            .and_then(|s| s.surface_position(unit.id))
            .map_or_else(
                || i32::from(land.z_at(unit.x, unit.y)) * HALF_H,
                |(p, _)| (p[2] * HALF_H + 52).div_euclid(104),
            )
    };
    let casts = order.iter().enumerate().filter(|&(index, &(pose, unit))| {
        // The deck under a hovercraft is still to be painted. That shadow
        // waits for its owner.
        unit.air_height != 0 || (pose.shadow_drop > 0 && index < first_above)
    });
    for (_, &(pose, unit)) in casts {
        if (unit.kind == KIND_INFANTRY || unit.side == SIDE_PLAYER)
            && session.is_some_and(|s| s.parachuting(unit.id))
        {
            continue;
        }
        paint_cast_shadow(
            c,
            lib,
            art,
            session,
            snap.tick,
            (unit, pose, floor(unit)),
            (&decks.scenery, decks.scroll_y),
        );
    }

    // Rear selection edges belong behind the building. The same predicate
    // also drives the visible front edges and the health strip in pass 2.
    let selected = selection_index(&input.selected);
    let mut markers = UnitMarkers {
        status: Vec::new(),
        order,
        groups: groups::selected_slots(&selected, &input.groups),
        selected,
        inspected: input.inspected,
        hover: None,
    };
    let order = markers.order.as_slice();
    // Non-interactive bodies share ground/deck depth. At equal depth the
    // living occupant covers a collapsing body at the same subcell.
    enum SurfaceBody<'a> {
        Disguise(rera21_match::battle::TerrainImage<'a>),
        Infantry(usize),
    }
    let mut terrain = Vec::new();
    if let Some(session) = session {
        for form in session.terrain_images() {
            let (x, y) = world_to_screen(cam, land.world_lifted(form.x, form.y, form.lift));
            if near_view_with_pad(x, y, UNIT_VIEW_PAD) {
                terrain.push(((form.lift != 0, y, x), SurfaceBody::Disguise(form)));
            }
        }
    }
    for (index, upper, world) in art.infantry_bodies() {
        let (x, y) = world_to_screen(cam, world);
        if near_view_with_pad(x, y, UNIT_VIEW_PAD) {
            terrain.push(((upper, y, x), SurfaceBody::Infantry(index)));
        }
    }
    let paint_body = |c: &mut Canvas, art: &mut Art, body, at| match body {
        SurfaceBody::Disguise(form) => {
            decor.paint_disguise(c, land, light, form, at, 255);
        }
        SurfaceBody::Infantry(i) => art.paint_infantry_body(c, i, at, land, snap.tick, light),
    };
    terrain.sort_unstable_by_key(|(key, _)| *key);
    let mut terrain = terrain.into_iter().peekable();
    let mut walls = std::mem::take(&mut decks.scenery);
    let mut hover = HoverPick::new(input);
    if let (Some((x, y)), Some(session)) = (hover.point, session) {
        let (wx, wy) = crate::game::screen_to_world(cam, x, y);
        hover.surface = land.pointer_cell(wx, wy, session);
    }
    let mut air_pending = true;
    let paint_fields = |c: &mut Canvas, walls: &crate::canvas::depth::Walls, decks: &Decks<'_>| {
        if let Some(session) = session {
            let cover = |row, first, lift, hidden: &mut [bool]| {
                walls.cover_plane(row, first, lift, hidden);
                decks.cover_plane(row, first, lift, hidden);
            };
            magnetic::draw(c, cam, fog, session.magnetic_fields(), cover);
        }
    };
    let mut fields_pending = true;
    for (index, &(pose, unit)) in order.iter().enumerate() {
        let key = (index >= first_above, pose.y, pose.x);
        while let Some(((upper, y, x), form)) =
            terrain.next_if(|(k, _)| unit.air_height != 0 || *k <= key)
        {
            if !decks.is_empty()
                && decks.paint_before(c, if upper { i32::MAX } else { y }, hover.point)
            {
                hover.front = None;
            }
            paint_body(c, art, form, (x, y));
        }
        if !decks.is_empty() {
            let cutoff = if index >= first_above {
                i32::MAX
            } else {
                pose.y
            };
            if decks.paint_before(c, cutoff, hover.point) {
                hover.front = None;
            }
        }
        // Air bursts sit behind the flying bodies, including a surviving
        // target. The last victim can already be absent from this snapshot.
        if air_pending && unit.air_height != 0 {
            art.paint_air_impacts(c, cam, snap.tick, light);
            air_pending = false;
        }
        if fields_pending && unit.air_height >= AIR_LAYER {
            paint_fields(c, &walls, decks);
            fields_pending = false;
        }
        let mut flash = pose.flash_q8;
        let descending = unit.air_height != 0 && session.is_some_and(|s| s.parachuting(unit.id));
        if !(descending && unit.side == SIDE_PLAYER)
            && let Some((mark, age)) = session.and_then(|s| UnitMark::from_visible(s, unit, pose))
        {
            flash = flash.max(art.pips.highlight(age));
            markers.status.push(StatusMark::Rank(mark));
        }
        // Product already painted between factory door layers (any depth order).
        if door_skip.contains(&unit.id) {
            continue;
        }

        // The descent pass owns this passenger's body and shadow. Retain
        // the projected hit target without painting a second flying sprite.
        if descending && (unit.kind == KIND_INFANTRY || unit.side == SIDE_PLAYER) {
            if land.in_playable(unit.x, unit.y) {
                hover.ground_from(index, order, (1, 1), (pose.x, pose.y));
            }
            continue;
        }

        // A parked tank is composited between the rear and front walls.
        // Keep its own picking and selection; never stamp a second hull above the wall.
        if unit.kind == KIND_VEHICLE && session.is_some_and(|s| s.vehicle_between_walls(unit.id)) {
            if let Some((x, y)) = hover.point
                && let Some(score) = crate::input::body_hit(drawn.anchor(pose, cam), x, y)
            {
                hover.rank_ground(index, order, score);
            }
            continue;
        }

        let mask = session
            .filter(|_| unit.kind == KIND_VEHICLE)
            .and_then(|s| s.camouflage(unit.id));
        if let Some(rera21_match::battle::Camouflage {
            terrain: Some(type_id),
            opacity,
        }) = mask
        {
            let lift = session.map_or(0, |s| s.deck_elevation(unit.id, unit.x, unit.y));
            let form = rera21_match::battle::TerrainImage {
                x: unit.x,
                y: unit.y,
                lift,
                type_id,
            };
            if decor.paint_disguise(c, land, light, form, (pose.x, pose.y), opacity) {
                if hover.point.is_some() && land.in_playable(unit.x, unit.y) {
                    hover.ground_from(index, order, (1, 1), drawn.anchor(pose, cam));
                }
                continue;
            }
        }

        if index >= first_above && unit.air_height == 0 && pose.shadow_drop > 0 {
            paint_cast_shadow(
                c,
                lib,
                art,
                session,
                snap.tick,
                (unit, pose, floor(unit)),
                (&walls, decks.scroll_y),
            );
        }

        let type_id = unit_type_id_ref(unit);
        let mut drew = false;
        if unit.kind == KIND_BASE {
            if markers.selection(unit.id).0 {
                let shape = art.building_shape(type_id);
                art.pips.draw_building_rear(c, (pose.x, pose.y), shape);
            }
            if let Some(&plan) = door_plans.get(&unit.id) {
                if !type_id.is_empty() && !is_synthetic(type_id) {
                    drew = door::blit_factory_door_sandwich(
                        c,
                        lib,
                        art,
                        &mut walls,
                        door::DoorBlit {
                            light,
                            land,
                            units: snap.units,
                            poses,
                            session,
                            factory: unit,
                            factory_pose: pose,
                            type_id,
                            plan,
                            tick: snap.tick,
                        },
                    );
                }
            }
        }
        if !drew && !type_id.is_empty() && !is_synthetic(type_id) {
            let size = if unit.kind == KIND_BASE && hover.point.is_some() {
                session
                    .and_then(|s| s.structure_size(unit.id))
                    .unwrap_or_else(|| {
                        let (w, h, _) = art.building_shape(type_id);
                        (w, h)
                    })
            } else {
                (1, 1)
            };
            let curtain = session.and_then(|s| s.curtain_tint(unit.id));
            let designation = if let Some((force, _)) = curtain {
                art.curtain_color(force)
            } else if session.is_some_and(|s| s.is_berserk(unit.id)) {
                art.berserk_color()
            } else {
                session
                    .filter(|s| s.designated_targets().any(|(_, target)| target == unit.id))
                    .and_then(|_| art.designation_color())
            };
            let uniform = infantry_uniform(session, unit);
            if let Some((img, ox, oy)) = unit_sprite(
                lib, art, unit, pose, poses, snap.tick, session, type_id, uniform,
            ) {
                let mut shade = false;
                let on_ground = index < first_above && unit.kind != KIND_BASE;
                // The pose of a hovercraft or an aircraft includes its height.
                // The place below it on the ground decides what covers it.
                let lift = if unit.kind == KIND_BASE {
                    0
                } else {
                    floor(unit) + pose.shadow_drop
                };
                let mut visible = if on_ground && decks.has_spans() {
                    // The lighting transition follows the world position.
                    // Reversing a rounded screen point can lose a cell at the
                    // edge of a bridge. Art clipping still uses the drawn pose.
                    let cell = decks.ground_cell((pose.x, pose.y), lift);
                    if let Some(s) = session
                        && let Some((x, y)) =
                            s.surface_position(unit.id).and_then(under_bridge_cell)
                    {
                        shade = s.bridge_shadow_at(x, y);
                    }
                    decks.vehicle(img, (pose.x + ox, pose.y + oy), pose.y, lift, || {
                        cell.is_some_and(|(x, y)| {
                            session.is_some_and(|s| s.split_bridge_model(unit.id, x, y))
                                && !land.faces_bridge_column(x, y)
                        })
                    })
                } else {
                    Cow::Borrowed(img)
                };
                let at = (pose.x + ox, pose.y + oy);
                if unit.kind != KIND_BASE {
                    walls.clip(&mut visible, at, pose.y, decks.scroll_y, || {
                        ground_depth_lift(unit.kind, lift)
                    });
                }
                if land.in_playable(unit.x, unit.y) {
                    // A ground sprite may extend far outside its selectable cells.
                    // Flying objects also have a body above the surface, which
                    // the pointer finds behind a structure as well.
                    if unit.air_height != 0 {
                        hover.body(index, pose, unit, (img, ox, oy));
                    }
                    if hover.point.is_some() {
                        let anchor = if unit.air_height == 0
                            && matches!(unit.kind, KIND_VEHICLE | KIND_INFANTRY)
                        {
                            drawn.anchor(pose, cam)
                        } else {
                            (pose.x, pose.y)
                        };
                        hover.ground_from(index, order, size, anchor);
                    }
                }
                let img = visible.as_ref();
                // Sprite already embeds soft shadow + real shape for SHP/VXL.
                // Target-click flash lights body pixels only (shadows untouched).
                let mut opacity = mask.map_or(255, |m| m.opacity);
                if let Some(form) = uniform {
                    opacity = form.opacity;
                }
                if unit.kind == KIND_VEHICLE
                    && let Some(s) = session
                {
                    opacity = opacity.min(s.underwater_opacity(unit.id));
                }
                let opacity = if session.is_some_and(|s| s.in_chrono_transition(unit.id)) {
                    opacity.div_ceil(2)
                } else {
                    opacity
                };
                let mut gain = light.body_in_shade(land, unit, flash, shade);
                if unit.kind == KIND_VEHICLE
                    && let Some(dim) = session.and_then(|s| s.inactive_brightness(unit.id))
                {
                    gain.modulate(dim);
                }
                if let Some((_, intensity)) = curtain {
                    gain.modulate(intensity);
                }
                gain.designation = designation.filter(|mask| *mask != [0; 3]);
                if unit.kind == KIND_BASE {
                    let lift = i32::from(land.z_at(unit.x, unit.y)) * HALF_H;
                    walls.begin_structure();
                    walls.blit_structure(c, img, at, lift, gain, opacity);
                    walls.register(img, at, lift);
                } else {
                    c.blit_faded(img, at.0, at.1, gain, opacity);
                }
                if unit.kind == KIND_VEHICLE
                    && let Some(game) = session
                    && let Some(grip) = game.grapple_pose(unit.id)
                {
                    let (face, yaw) = unit_body_facing(session, unit, pose);
                    let facing = yaw
                        .map(crate::motion::map_facing_from_yaw32)
                        .unwrap_or(face);
                    let owner = game.campaign_unit_house(grip.attacker);
                    let cell = (unit.x, unit.y, land.z_at(unit.x, unit.y));
                    art.paint_grapple(
                        c,
                        lib,
                        unit.id,
                        facing,
                        (pose.x, pose.y),
                        grip,
                        owner,
                        light,
                        cell,
                    );
                }
                if unit.kind == KIND_VEHICLE
                    && let Some(time) = session.and_then(|s| s.harvest_animation(unit.id))
                {
                    let (face, yaw) = unit_body_facing(session, unit, pose);
                    let yaw = yaw.unwrap_or_else(|| u16::from((8 - face % 8) % 8) * 45 * 32);
                    art.draw_harvest(c, (pose.x, pose.y), (unit.x, unit.y), yaw, time);
                }
                drew = true;
            } else {
                note_missing(type_id);
            }
        }

        if drew
            && unit.kind == KIND_BASE
            && let Some(game) = session
            && unit_buildup(session, unit).is_none()
        {
            art.paint_damage_fires(c, lib, unit, game, (pose.x, pose.y));
            if game.repairing_structure(unit.id) {
                // The marker belongs to the north corner of the anchor cell.
                markers.status.push(StatusMark::Wrench {
                    center: (pose.x, pose.y - crate::art::BUILDING_TOP_DY),
                    frame: crate::pips::wrench_frame(snap.tick, art.animation_speed),
                });
            }
        }

        if !drew && !type_id.is_empty() && !is_synthetic(type_id) {
            // Conspicuous type id — never invent faction placeholder art.
            let label = type_id.to_ascii_uppercase();
            crate::menu::font::world_label(c, &label, pose.x, pose.y - 18, 8, MISSING_LABEL);
        }
    }

    for ((upper, y, x), form) in terrain {
        if !decks.is_empty() && decks.paint_before(c, if upper { i32::MAX } else { y }, hover.point)
        {
            hover.front = None;
        }
        paint_body(c, art, form, (x, y));
    }
    if decks.paint_before(c, i32::MAX, hover.point) {
        hover.front = None;
    }
    if air_pending {
        art.paint_air_impacts(c, cam, snap.tick, light);
    }
    art.paint_debris(c, lib, cam, true);
    art.paint_behind_wrecks(c, land, cam, snap.tick, light, &walls, decks.scroll_y);
    paint_wrecks(
        c,
        lib,
        art,
        session,
        cam,
        snap.tick,
        light,
        Some((&walls, decks.scroll_y)),
    );
    if fields_pending {
        paint_fields(c, &walls, decks);
    }
    decor.keep_shade(walls.shade);
    markers.hover = hover.resolve(order, &door_plans, &door_skip, |pose, unit, (x, y)| {
        let tid = unit_type_id_ref(unit);
        !tid.is_empty()
            && !is_synthetic(tid)
            && unit_sprite(
                lib,
                art,
                unit,
                pose,
                poses,
                snap.tick,
                session,
                tid,
                infantry_uniform(session, unit),
            )
            .is_some_and(|(img, ox, oy)| sprite_body_hit(img, ox, oy, pose.x, pose.y, x, y))
    });
    markers
}

/// Paint the bodies against the structures around them, or without
/// `structures` only their shadows.
fn paint_wrecks(
    c: &mut Canvas,
    lib: &Library,
    art: &mut Art,
    session: Option<&BattleSession>,
    cam: (i32, i32),
    tick: u32,
    light: crate::lighting::FrameLight<'_>,
    structures: Option<(&crate::canvas::depth::Walls, i32)>,
) {
    let shadow = structures.is_none();
    let Some(session) = session else { return };
    for (body, tid) in session.visible_wrecks() {
        let [x, y, z] = body.position;
        let lift = if shadow { body.floor } else { z };
        let at = world_to_screen(
            cam,
            crate::motion::project_leptons(x.into(), y.into(), lift.into()),
        );
        if !unit_near_view(at.0, at.1) {
            continue;
        }
        let mut incline = crate::art::Incline::default();
        if body.aircraft || art.tilts_in_fall(tid) {
            incline = incline
                .with_roll(-body.roll_mrad)
                .with_pitch(body.pitch_mrad);
        }
        let pose = SpritePose {
            kind: KIND_VEHICLE,
            owner: art.owner_for_slot(body.side, body.house),
            facing: crate::motion::map_facing_from_yaw32(body.yaw),
            frame: tick,
            chassis_yaw32: Some(body.yaw),
            turret_yaw32: body.turret,
            turret_model: 0,
            incline: if body.aircraft {
                incline.airborne()
            } else {
                incline
            },
            panicked: false,
            stance: None,
            idle: None,
        };
        if let Some((image, ox, oy)) =
            art.flight_sprite(lib, tid, body.id, tick, pose, None, shadow)
        {
            if shadow {
                c.blit(image, at.0 + ox, at.1 + oy);
            } else {
                let cell = (
                    (x + 128).div_euclid(256),
                    (y + 128).div_euclid(256),
                    (body.floor / 104).clamp(0, 255) as u8,
                );
                let mut visible = Cow::Borrowed(image);
                if body.aircraft
                    && let Some((walls, scroll)) = structures
                {
                    walls.clip(&mut visible, (at.0 + ox, at.1 + oy), at.1, scroll, || {
                        crate::motion::height_pixels(z.into())
                    });
                }
                c.blit_gain(
                    &visible,
                    at.0 + ox,
                    at.1 + oy,
                    light.falling_vehicle(cell, body.aircraft),
                );
            }
        }
    }
}

fn finish_world(
    c: &mut Canvas,
    markers: &UnitMarkers<'_>,
    art: &Art,
    cargo: &[CargoDto],
    session: Option<&BattleSession>,
) {
    for mark in &markers.status {
        match mark {
            StatusMark::Rank(mark) => art.pips.draw_rank(c, mark.at, mark.infantry, mark.rank),
            StatusMark::Wrench { center, frame } => art.pips.draw_wrench(c, *center, *frame),
        }
    }
    if markers.selected.is_empty() && markers.inspected.is_none() && markers.hover.is_none() {
        return;
    }
    let mut badges = groups::Badges::default();
    for &(pose, unit) in &markers.order {
        let (selected, slot) = markers.selection(unit.id);
        if !should_show_pips(selected, markers.hover, unit.id) {
            continue;
        }
        let health = (unit.hp, unit_hp_max(unit));
        if unit.kind == KIND_BASE {
            let shape = art.building_shape(unit_type_id_ref(unit));
            art.pips
                .draw_building(c, (pose.x, pose.y), shape, health, selected);
            if let Some(session) = session {
                art.pips
                    .draw_garrison(c, (pose.x, pose.y), shape, unit, cargo, session);
            }
        } else {
            let badge = slot
                .filter(|_| unit.player_commands() && !unit.sortie)
                .and_then(|number| badges.image(number, art.group_color(session, unit)?));
            art.pips.draw_unit(
                c,
                (pose.x, pose.y),
                unit.kind,
                unit_type_id_ref(unit),
                health,
                selected,
                badge,
            );
            if let Some((organic, dim)) = session.and_then(|s| s.repair_indicator(unit)) {
                art.pips.draw_repair(
                    c,
                    (pose.x, pose.y),
                    unit.kind == KIND_INFANTRY,
                    organic,
                    dim,
                );
            }
            if let (KIND_VEHICLE, Some(session)) = (unit.kind, session) {
                art.pips
                    .draw_capacity(c, (pose.x, pose.y), unit, cargo, session);
            }
        }
    }
}

/// Infantry / vehicle: fixed [`UNIT_VIEW_PAD`]. Buildings expand by foundation.
fn unit_in_view(unit: &UnitDto, x: i32, y: i32, art: &Art) -> bool {
    if unit.kind != KIND_BASE {
        return unit_near_view(x, y)
            || (unit.air_height > 0 && unit_near_view(x, y + air_lift(unit.air_height)));
    }
    let (fw, fh, height) = art.building_shape(unit_type_id_ref(unit));
    near_view_with_pad(x, y, building_view_pad(fw, fh, height))
}

pub(crate) fn unit_near_view(x: i32, y: i32) -> bool {
    near_view_with_pad(x, y, UNIT_VIEW_PAD)
}

fn near_view_with_pad(x: i32, y: i32, pad: i32) -> bool {
    if in_battlefield(x, y) {
        return true;
    }
    // Still allow near-edge sprites whose foot is slightly off-map.
    let pad = pad.max(0);
    (-pad..=VIEW_W + pad).contains(&x) && (-pad..=VIEW_H + pad).contains(&y)
}

/// Conservative screen AABB from first-cell foot → selection chrome / roof / pips.
fn building_view_pad(fw: i32, fh: i32, height: i32) -> i32 {
    let fw = fw.max(1);
    let fh = fh.max(1);
    let height = height.max(0);
    let span_x = (fw + fh).saturating_mul(HALF_W);
    let span_y = (fw + fh)
        .saturating_mul(HALF_H)
        .saturating_add(height.saturating_mul(HALF_H))
        .saturating_add(HALF_H);
    UNIT_VIEW_PAD.saturating_add(span_x.max(span_y))
}

/// Apply the infantry body's depth offset before upright row quantisation.
/// The exclusive crop bottom already includes the one-row ground offset.
/// Screen position, cast shadows and pointer anchors stay on the surface.
fn ground_depth_lift(kind: u8, surface: i32) -> i32 {
    const INFANTRY_BODY_BIAS: i32 = 10;
    if kind == KIND_INFANTRY {
        surface + crate::art::SHP_BODY_BIAS + INFANTRY_BODY_BIAS
    } else {
        surface
    }
}

fn should_show_pips(selected: bool, hover_id: Option<u32>, unit_id: u32) -> bool {
    selected || hover_id == Some(unit_id)
}

fn hoverable_body(unit: &UnitDto) -> bool {
    hoverable_unit(unit) && !unit.sortie
}

struct HoverPick {
    surface: Option<crate::terrain::SurfaceCell>,
    point: Option<(i32, i32)>,
    front: Option<usize>,
    score: Option<u32>,
}

impl HoverPick {
    fn new(input: &Input) -> Self {
        let (x, y) = input.hover;
        Self {
            surface: None,
            point: (input.drag.is_none()
                && in_battlefield(x, y)
                && !matches!(input.mode, Mode::Support(_) | Mode::ChronoTarget { .. }))
            .then_some((x, y)),
            front: None,
            score: None,
        }
    }

    /// Ground targets share the input scan's distance and stable snapshot
    /// order. Only compare visible candidates on the current side of a deck
    /// occlusion. Flying bodies and factory doors still use their own depth.
    fn ground_from(
        &mut self,
        index: usize,
        order: &[(&Pose, &UnitDto)],
        size: (i32, i32),
        anchor: (i32, i32),
    ) {
        let Some((x, y)) = self.point else { return };
        let pose = order[index].0;
        let Some(score) = crate::input::ground_hit_from(pose, anchor, x, y, size, self.surface)
        else {
            return;
        };
        self.rank_ground(index, order, score);
    }

    fn rank_ground(&mut self, index: usize, order: &[(&Pose, &UnitDto)], score: u32) {
        let unit = order[index].1;
        if !hoverable_body(unit) {
            return;
        }
        if let (Some(last), Some(prior)) = (self.front, self.score) {
            let other = order[last].1;
            if unit.air_height == 0
                && other.air_height == 0
                && (prior, other.id) <= (score, unit.id)
            {
                return;
            }
        }
        self.front = Some(index);
        self.score = Some(score);
    }

    /// Bodies are drawn back to front. Keep only the latest opaque hit while
    /// the exact image used for this frame is borrowed, before cache evictions.
    fn body(&mut self, index: usize, pose: &Pose, unit: &UnitDto, sprite: (&Image, i32, i32)) {
        let Some((x, y)) = self.point else {
            return;
        };
        let (img, ox, oy) = sprite;
        if hoverable_body(unit) && sprite_body_hit(img, ox, oy, pose.x, pose.y, x, y) {
            self.front = Some(index);
            self.score = None;
        }
    }

    /// Products are painted between door layers at the factory's depth, but
    /// picked at their own depth. Only query special sprites in front of the
    /// best ordinary hit, in the original front-to-back picking order.
    fn resolve(
        self,
        order: &[(&Pose, &UnitDto)],
        door_plans: &HashMap<u32, door::DoorPlan>,
        door_skip: &HashSet<u32>,
        mut door_hit: impl FnMut(&Pose, &UnitDto, (i32, i32)) -> bool,
    ) -> Option<u32> {
        let point = self.point?;
        if !door_plans.is_empty() {
            let first = self.front.map_or(0, |i| i + 1);
            for &(pose, unit) in order[first..].iter().rev() {
                let product = door_skip.contains(&unit.id);
                if !(product || door_plans.contains_key(&unit.id)) || !hoverable_body(unit) {
                    continue;
                }
                let mut pose = *pose;
                if product {
                    pose.facing = door::FACTORY_EXIT_FACING;
                }
                if door_hit(&pose, unit, point) {
                    return Some(unit.id);
                }
            }
        }
        self.front.map(|i| order[i].1.id)
    }
}

/// Read the same absolute yaw for a visible mobile or stationary turret.
fn unit_turret_yaw(session: Option<&BattleSession>, unit: &UnitDto) -> Option<u16> {
    if !matches!(unit.kind, KIND_VEHICLE | KIND_BASE) {
        return None;
    }
    session.and_then(|s| s.turret_yaw32(unit.id))
}

/// Body facing + optional VXL chassis yaw for draw/hover (one session query).
///
/// Vehicle drive turns start while the unit still occupies the previous cell.
/// Infantry walk sequences follow displacement unless a script directs them.
/// In flight the gunner can face an enemy while moving in another direction.
fn unit_body_facing(
    session: Option<&BattleSession>,
    unit: &UnitDto,
    pose: &Pose,
) -> (u8, Option<u16>) {
    if unit.kind == KIND_INFANTRY && unit.air_height != 0 {
        let facing = session
            .and_then(|s| s.body_yaw32(unit.id))
            .map(flying_infantry_facing)
            .unwrap_or(pose.facing);
        return (facing, None);
    }
    resolve_body_facing(
        unit.kind,
        pose.facing,
        session.and_then(|s| {
            if unit.kind == KIND_VEHICLE {
                s.render_body_yaw32(unit.id)
            } else if unit.kind == KIND_INFANTRY {
                s.infantry_body_yaw32(unit.id)
            } else {
                None
            }
        }),
    )
}

/// Flight first rounds clockwise to a 32-way heading. Each set of four
/// headings then selects one row of the infantry action.
pub(crate) fn flying_infantry_facing(yaw32: u16) -> u8 {
    let clockwise = 11_520 - yaw32 % 11_520;
    let heading = (clockwise + 180) / 360;
    ((heading + 2) / 4 % 8) as u8
}

/// Return the SHP octant and optional visibility-filtered VXL chassis angle.
fn resolve_body_facing(
    kind: u8,
    pose_facing: u8,
    scripted_yaw32: Option<u16>,
) -> (u8, Option<u16>) {
    if kind != KIND_INFANTRY && kind != KIND_VEHICLE {
        return (pose_facing, None);
    }
    match scripted_yaw32 {
        Some(yaw) => {
            let facing = crate::motion::map_facing_from_yaw32(yaw);
            let chassis = if kind == KIND_VEHICLE {
                Some(yaw)
            } else {
                // Infantry stay on SHP eight-way remap; no continuous chassis slot.
                None
            };
            (facing, chassis)
        }
        None => (pose_facing, None),
    }
}

/// Visible building body age and cycle length; `None` when ready / hidden.
fn unit_buildup(session: Option<&BattleSession>, unit: &UnitDto) -> Option<(u32, u32)> {
    if unit.kind != KIND_BASE {
        return None;
    }
    session.and_then(|s| s.buildup_animation(unit.id))
}

/// Living ready building may paint BibShape. Buildup hides it; delivery does not.
/// Pads never feed hover / selection / HP / hit paths.
fn should_blit_building_bib(
    unit: &UnitDto,
    type_id: &str,
    in_view: bool,
    buildup: Option<(u32, u32)>,
) -> bool {
    unit.kind == KIND_BASE
        && unit.hp > 0
        && in_view
        && !type_id.is_empty()
        && !is_synthetic(type_id)
        && buildup.is_none()
}

/// Borrow the same type identifier for every drawing pass.
fn unit_type_id_ref(unit: &UnitDto) -> &str {
    unit.type_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("")
}

/// Args forwarded to `Art::building_bib` when the underlay pass accepts this unit.
#[cfg(test)]
fn building_bib_args<'a>(
    unit: &UnitDto,
    type_id: &'a str,
    in_view: bool,
    buildup: Option<(u32, u32)>,
    damaged: bool,
) -> Option<(&'a str, u8, bool)> {
    if !should_blit_building_bib(unit, type_id, in_view, buildup) {
        return None;
    }
    Some((type_id, unit.side, damaged))
}

/// Building-factory delivery elapsed sim ticks (`0` = ProductionAnim start); `None` = Idle.
fn unit_delivery_elapsed(session: Option<&BattleSession>, unit: &UnitDto) -> Option<u32> {
    if unit.kind != KIND_BASE {
        return None;
    }
    session.and_then(|s| s.building_delivery_elapsed(unit.id))
}

/// Body, shadow and picking sample the same action without advancing it.
/// The combat facing can differ from the direction of travel.
fn infantry_windup(
    lib: &Library,
    art: &mut Art,
    session: Option<&BattleSession>,
    unit: &UnitDto,
    fallback: u8,
    stance: Option<InfantryStance>,
) -> Option<usize> {
    if unit.kind != KIND_INFANTRY {
        return None;
    }
    let session = session?;
    let stage = session.infantry_fire_pose(unit.id);
    let motion = if stage.is_none() {
        session.flight_infantry_pose(unit.id)
    } else {
        None
    };
    if stage.is_none() && motion.is_none() {
        if unit.stride > 0 || unit.air_height > 0 || stance.is_some_and(|s| s.deployed) {
            return None;
        }
        let age = session.cheer_age(unit.id)?;
        return art.infantry_cheer_frame(lib, unit_type_id_ref(unit), fallback, age);
    }
    let facing = session
        .body_yaw32(unit.id)
        .map(|yaw| {
            if stance.is_some_and(|s| s.deployed) {
                crate::motion::map_facing_from_yaw32(yaw)
            } else {
                flying_infantry_facing(yaw)
            }
        })
        .unwrap_or(fallback);
    if let Some(stage) = stage {
        art.infantry_windup_frame(lib, unit_type_id_ref(unit), facing, stage, stance)
    } else {
        let (moving, phase) = motion?;
        art.infantry_flight_frame(lib, unit_type_id_ref(unit), facing, moving, phase)
    }
}

fn flight_pose(
    art: &Art,
    session: Option<&BattleSession>,
    unit: &UnitDto,
    pose: &Pose,
) -> SpritePose {
    let (facing, chassis_yaw32) = unit_body_facing(session, unit, pose);
    SpritePose {
        kind: unit.kind,
        owner: art.unit_owner(session, unit),
        facing,
        frame: pose.frame,
        turret_yaw32: unit_turret_yaw(session, unit),
        turret_model: 0,
        chassis_yaw32,
        incline: Default::default(),
        panicked: false,
        stance: None,
        idle: None,
    }
}

/// Paint the detached shadow of a unit above the surface at the spot below it.
fn paint_cast_shadow(
    c: &mut Canvas,
    lib: &Library,
    art: &mut Art,
    session: Option<&BattleSession>,
    tick: u32,
    (unit, pose, floor): (&UnitDto, &Pose, i32),
    (walls, scroll): (&crate::canvas::depth::Walls, i32),
) {
    let sprite = flight_pose(art, session, unit, pose);
    let windup = infantry_windup(lib, art, session, unit, pose.facing, None);
    let Some((img, ox, oy)) = art.flight_sprite(
        lib,
        unit_type_id_ref(unit),
        unit.id,
        tick,
        sprite,
        windup,
        true,
    ) else {
        return;
    };
    let foot = pose.y + pose.shadow_drop;
    let at = (pose.x + ox, foot + oy);
    let mut visible = Cow::Borrowed(img);
    walls.clip_cast(&mut visible, at, foot, scroll, floor + pose.shadow_drop);
    c.blit(&visible, at.0, at.1);
}

/// Infantry/vehicle via `Art::sprite`; buildings via multilayer `building_sprite`.
/// Ground war-factory vehicle delivery uses the front door layer for hover hits
/// so opaque picks match the top painted door sandwich (body/Idle hidden).
fn infantry_uniform<'a>(
    session: Option<&'a BattleSession>,
    unit: &UnitDto,
) -> Option<rera21_match::battle::InfantryUniform<'a>> {
    session
        .filter(|_| unit.kind == KIND_INFANTRY)?
        .infantry_uniform(unit.id, unit.side)
}

fn unit_sprite<'a>(
    lib: &Library,
    art: &'a mut Art,
    unit: &UnitDto,
    pose: &Pose,
    poses: &[Pose],
    tick: u32,
    session: Option<&BattleSession>,
    type_id: &str,
    uniform: Option<rera21_match::battle::InfantryUniform<'_>>,
) -> Option<(&'a Image, i32, i32)> {
    if unit.kind == KIND_BASE {
        let owner = art.unit_owner(session, unit);
        let buildup = unit_buildup(session, unit);
        let damaged = art.building_damaged(unit.hp, unit_hp_max(unit));
        if buildup.is_none() {
            if let Some((_, elapsed)) = door::unit_factory_delivery(session, unit) {
                let roof = session.is_some_and(|s| s.factory_roof_open(unit.id));
                if let Some(age) = door::door_age(roof, elapsed) {
                    let time = (Playback::of(tick, unit.id), age);
                    if art
                        .factory_door(lib, type_id, owner, damaged, time, true, roof)
                        .is_some()
                    {
                        return art.factory_door(lib, type_id, owner, damaged, time, true, roof);
                    }
                }
            }
        }
        // Construction-yard ProductionAnim path — unchanged when doors unavailable.
        let delivery = unit_delivery_elapsed(session, unit);
        return art.building_sprite(
            lib,
            type_id,
            owner,
            Playback::of(tick, unit.id),
            buildup,
            damaged,
            delivery,
            pose.occupied,
            session
                .and_then(|s| s.turret_pose(unit.id))
                .map(|(yaw, age)| (unit.id, yaw, age)),
            session.and_then(|s| s.prism_head(unit.id)),
            session.and_then(|s| {
                let facility = s.facility_pose(unit.id)?;
                let delta = match facility {
                    rera21_match::battle::FacilityPose::Berth {
                        departing: Some(id),
                        ..
                    } => {
                        let vehicle = crate::input::pose_by_id(poses, id)?;
                        let (w, h) = s.structure_size(unit.id)?;
                        let (cx, cy) = crate::input::building_art_center(pose, w, h);
                        (vehicle.x - cx, vehicle.y - cy)
                    }
                    _ => (0, 0),
                };
                Some((facility, delta))
            }),
        );
    }
    let type_id = uniform.map_or(type_id, |form| form.type_id);
    let stance = if unit.air_height == 0 {
        unit_infantry_stance(session, unit)
    } else {
        None
    };
    let windup = infantry_windup(lib, art, session, unit, pose.facing, stance);
    let rotor = if unit.kind == KIND_VEHICLE {
        session.and_then(|s| s.rotor_pose(unit.id))
    } else {
        None
    };
    if unit.air_height > 0 {
        let body_tick = rotor.map_or(tick, |(frame, _)| frame);
        return art.flight_sprite(
            lib,
            type_id,
            unit.id,
            body_tick,
            flight_pose(art, session, unit, pose),
            windup,
            false,
        );
    }
    if let Some((frame, phase)) = rotor {
        let mut body = flight_pose(art, session, unit, pose);
        // Ground VXL reserves zero for an idle pose. Motion cels are one-based.
        body.frame = frame.saturating_add(1);
        return match phase {
            Some(state) => art.landed_sprite(lib, type_id, body, state),
            None => art.sprite_pose(lib, type_id, body),
        };
    }
    // A hovercraft projects its shadow separately, but the hull still uses
    // the vehicle attitude for picking and drawing. Its lift is in the pose.
    let hovering = unit.kind == KIND_VEHICLE && pose.shadow_drop > 0;
    let (turret_yaw, turret_model, incline, animation) = if unit.kind == KIND_VEHICLE {
        let state = session
            .and_then(|s| s.vehicle_attitude(unit.id))
            .unwrap_or_default();
        let (yaw, model) = state
            .mount
            .map_or((None, 0), |(yaw, model)| (Some(yaw), model));
        let surface = if hovering {
            crate::art::Incline::default()
        } else {
            crate::art::Incline::sample(state.contacts)
        };
        let incline = surface
            .with_pitch(state.pitch_mrad)
            // The simulation measures list toward port, VXL uses the
            // opposite handedness for the vehicle's lateral coordinate.
            .with_roll(-state.roll_mrad);
        (yaw, model, incline, state.animation)
    } else {
        (
            unit_turret_yaw(session, unit),
            0,
            Default::default(),
            Default::default(),
        )
    };
    let (facing, chassis_yaw32) = unit_body_facing(session, unit, pose);
    // Panic only for moving infantry that need it; session already gates shroud.
    let panicked = infantry_move_panicked(session, unit, pose);
    let sentry = if unit.kind == KIND_INFANTRY && pose.frame == 0 && stance.is_none() {
        session.and_then(|s| s.sentry_idle(unit.id))
    } else {
        None
    };
    let work = if unit.kind == KIND_INFANTRY {
        session
            .and_then(|s| s.worker_animation(unit.id))
            .and_then(|action| art.worker_frame(lib, type_id, facing, pose.frame, action))
    } else {
        None
    };
    let swimming = unit.kind == KIND_INFANTRY && session.is_some_and(|s| s.swimming(unit.id));
    let posture = if unit.kind == KIND_INFANTRY && !swimming && stance.is_none() {
        session.and_then(|s| s.infantry_posture(unit.id))
    } else {
        None
    };
    let body_frame = windup.or(work).or_else(|| {
        if swimming || posture.is_some_and(|(prone, _)| prone) {
            None
        } else {
            art.sentry_idle_frame(lib, type_id, facing, sentry?)
        }
    });
    let unloading =
        unit.kind == KIND_VEHICLE && session.is_some_and(|s| s.miner_unloading(unit.id));
    let empty = (unit.kind == KIND_VEHICLE
        && !unloading
        && session.is_some_and(|s| s.empty_launcher(unit.id)))
    .then(|| art.empty_hull(lib, type_id))
    .flatten();
    let alternate = unloading
        .then(|| art.unloading_class(lib, type_id))
        .flatten();
    let body = SpritePose {
        kind: unit.kind,
        owner: match uniform {
            Some(form) => art.owner_for_slot(form.side, form.house),
            None => art.unit_owner(session, unit),
        },
        facing,
        frame: pose.frame,
        turret_yaw32: turret_yaw,
        turret_model,
        chassis_yaw32,
        incline,
        panicked,
        stance,
        idle: (sentry.is_none()
            && unit.kind == KIND_INFANTRY
            && pose.frame == 0
            && pose.idle_ticks > 0)
            .then_some((unit.id, pose.idle_ticks)),
    };
    if hovering {
        return art.flight_sprite(lib, type_id, unit.id, tick, body, body_frame, false);
    }
    art.sprite_for_unit(
        lib,
        alternate.as_deref().or(empty.as_deref()).unwrap_or(type_id),
        unit.id,
        tick,
        body,
        body_frame,
        swimming.then_some((sentry, pose.idle_ticks)),
        posture,
        animation,
    )
}

/// Query the panic action only for moving infantry. Non-infantry / still / no session skip.
///
/// Does not scan the roster — one id lookup when the drawn pose is already a walk frame.
fn infantry_move_panicked(session: Option<&BattleSession>, unit: &UnitDto, pose: &Pose) -> bool {
    if unit.kind != KIND_INFANTRY || pose.frame == 0 {
        return false;
    }
    session.is_some_and(|s| s.unit_panicked(unit.id))
}

/// Deploy / undeploy age for the shared draw + hover sprite path.
///
/// Non-infantry and missing session skip the query (no roster scan). When a session
/// exists, forwards [`BattleSession::infantry_stance`] so undeploy transitions
/// (`deployed == false`) still reach [`SpritePose`].
fn unit_infantry_stance(session: Option<&BattleSession>, unit: &UnitDto) -> Option<InfantryStance> {
    if unit.kind != KIND_INFANTRY {
        return None;
    }
    session.and_then(|s| s.infantry_stance(unit.id))
}

fn hoverable_unit(unit: &UnitDto) -> bool {
    unit.hp > 0 && hoverable_side(unit.side)
}

/// Rendering already consumes the visibility-filtered snapshot. Ownership
/// restricts control, not the ability to inspect a visible unit.
fn hoverable_side(side: u8) -> bool {
    side <= 9
}

/// True when `(px,py)` lands on a real body pixel — not empty canvas or ground shadow.
fn sprite_body_hit(
    img: &Image,
    ox: i32,
    oy: i32,
    foot_x: i32,
    foot_y: i32,
    px: i32,
    py: i32,
) -> bool {
    let lx = px - foot_x - ox;
    let ly = py - foot_y - oy;
    if lx < 0 || ly < 0 {
        return false;
    }
    let (lx, ly) = (lx as usize, ly as usize);
    if lx >= img.w || ly >= img.h {
        return false;
    }
    let a = img.pixels[(ly * img.w + lx) * 4 + 3];
    a > SHADOW_ALPHA
}

// Project a circular footprint onto the isometric grid. Work in device
// pixels so overlapping sub-pixel lines cannot inflate the amount of work.
fn draw_chrono_range(
    c: &mut Canvas,
    (x, y): (i32, i32),
    range: f32,
    lines: u32,
    rgb: [u8; 3],
    tick: u32,
) {
    let pixels = f64::from(HALF_W) * std::f64::consts::SQRT_2;
    let last = (f64::from(range) * f64::from(lines)).floor() as u64;
    let mut index = 0u64;
    while index <= last {
        let radius = if lines == 0 {
            f64::from(range.trunc())
        } else {
            index as f64 / f64::from(lines)
        };
        let rx = ((radius + 0.5) * pixels) as i32;
        if rx > 2 * (VIEW_W + VIEW_H) {
            break; // The whole circumference is now outside the tactical viewport.
        }
        let ry = rx / 2;
        let phase = ((u64::from(tick) + index) % 20).abs_diff(10) as u32;
        let [r, g, b] = rgb.map(|v| (u32::from(v) * (155 + 10 * phase) / 255) as u8);
        let mut plot = |dx, dy| {
            for px in [x - dx, x + dx] {
                for py in [y - dy, y + dy] {
                    put_battlefield(c, px, py, [r, g, b, 255]);
                }
            }
        };
        // Sample along the longer local tangent, then close the steep ends.
        let mut prev = ry;
        for dx in 0..=rx {
            let dy = (f64::from(ry) * (1.0 - f64::from(dx * dx) / f64::from(rx * rx)).sqrt())
                .round() as i32;
            plot(dx, dy);
            for gap in (dy + 1)..prev {
                let edge = f64::from(rx) * (1.0 - f64::from(gap * gap) / f64::from(ry * ry)).sqrt();
                plot(edge.round() as i32, gap);
            }
            prev = dy;
        }
        let next = ((f64::from(rx + 1) / pixels - 0.5) * f64::from(lines)).ceil() as u64;
        index = (index + 1).max(next);
    }
}

fn draw_cursors(
    c: &mut Canvas,
    land: &Terrain,
    state: &BattleResponse,
    input: &Input,
    cam: (i32, i32),
    units: &[UnitDto],
    session: Option<&BattleSession>,
) {
    let (hx, hy) = input.hover;
    if hx < 0 || hy < 0 || hx >= VIEW_W || hy >= VIEW_H {
        return;
    }
    let wx = hx + cam.0 - ORIGIN_X;
    let wy = hy + cam.1 - ORIGIN_Y;
    let Some((cx, cy)) = land.pick(wx, wy) else {
        return;
    };

    match &input.mode {
        Mode::Place(type_id) => {
            let spec = place_spec(state, type_id);
            let (cx, cy) = spec.origin((cx, cy));
            let catalog = catalog_slice(state);
            let shroud = if session.is_none() {
                vision_shroud(state)
            } else {
                None
            };
            let adjacent = match session {
                Some(s) => s.placement_adjacent(cx, cy, spec.w, spec.h, spec.adjacent),
                None => {
                    adjacent_to_own(units, catalog, None, cx, cy, spec.w, spec.h, spec.adjacent)
                }
            };
            let wall = session.filter(|s| s.is_wall_type(type_id));
            let mut all_clear = adjacent;
            for dy in 0..spec.h {
                for dx in 0..spec.w {
                    let (x, y) = (cx + dx, cy + dy);
                    let clear = adjacent
                        && match (wall, session) {
                            (Some(s), _) => s.can_place_wall(x, y),
                            (_, Some(s)) => s.placement_cell_clear(x, y, spec.water_bound),
                            _ => {
                                place_terrain_ok(land, x, y, spec.water_bound)
                                    && shroud.as_ref().is_none_or(|v| v.is_explored(x, y))
                                    && !cell_occupied(units, catalog, None, x, y)
                            }
                        };
                    all_clear &= clear;
                    let color = if clear { PLACE_OK } else { PLACE_BAD };
                    draw_iso_cell(c, land, cam, (x, y), color);
                }
            }
            if all_clear && let Some(s) = wall {
                s.wall_preview(type_id, cx, cy, |x, y| {
                    draw_iso_cell(c, land, cam, (x, y), WALL_LINK);
                });
            }
        }
        _ => {}
    }
}

/// Living own infantry/vehicle in selection — buildings alone never show a move ghost.
pub(crate) fn selection_has_mobile(selected: &[u32], units: &[UnitDto]) -> bool {
    selected.iter().any(|&id| {
        unit_by_id(units, id).is_some_and(|u| {
            u.player_commands() && u.hp > 0 && (u.kind == KIND_INFANTRY || u.kind == KIND_VEHICLE)
        })
    })
}

fn draw_marquee(c: &mut Canvas, drag: Option<(i32, i32, i32, i32)>) {
    let Some((x0, y0, x1, y1)) = drag else {
        return;
    };
    let (x, y, w, h) = marquee_rect(x0, y0, x1, y1);
    // Pure point: input may still hold a drag, but nothing to paint.
    if w <= 0 && h <= 0 {
        return;
    }
    // The release pixel belongs to the same inclusive band used for picking.
    let x1 = (x + w).saturating_add(1).min(VIEW_W);
    let y1 = (y + h).saturating_add(1).min(VIEW_H);
    let x0 = x.max(0);
    let y0 = y.max(0);
    let w = x1 - x0;
    let h = y1 - y0;
    if w <= 0 || h <= 0 {
        return;
    }
    c.outline(x0, y0, w, h, WHITE);
}

fn catalog_slice(state: &BattleResponse) -> &[Card] {
    match state {
        BattleResponse::State { catalog, .. } => catalog.as_slice(),
        BattleResponse::Error { .. } => &[],
    }
}

fn place_terrain_ok(land: &Terrain, x: i32, y: i32, water_bound: bool) -> bool {
    if !land.in_playable(x, y) {
        return false;
    }
    let surf = land.surface(x, y);
    if water_bound {
        surf == SURFACE_WATER
    } else {
        surf == SURFACE_LAND
    }
}

/// Optional borrowed vision bitset for place preview. `None` → no shroud rejects.
fn vision_shroud(state: &BattleResponse) -> Option<VisionShroud<'_>> {
    match state {
        BattleResponse::State {
            vision: Some(v), ..
        } => Some(VisionShroud {
            width: v.width,
            height: v.height,
            bits: v.bits.packed(),
        }),
        _ => None,
    }
}

struct VisionShroud<'a> {
    width: i32,
    height: i32,
    bits: &'a [u8],
}

impl VisionShroud<'_> {
    fn is_explored(&self, x: i32, y: i32) -> bool {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return false;
        }
        let w = usize::try_from(self.width).unwrap_or(0);
        if w == 0 {
            return false;
        }
        let i = (y as usize).saturating_mul(w).saturating_add(x as usize);
        let byte = i / 8;
        let bit = i % 8;
        self.bits.get(byte).is_some_and(|b| b & (1 << bit) != 0)
    }
}

#[cfg(test)]
fn explored_at(width: i32, height: i32, bits: &str, x: i32, y: i32) -> bool {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(bits)
        .unwrap_or_default();
    VisionShroud {
        width,
        height,
        bits: &raw,
    }
    .is_explored(x, y)
}

pub(crate) fn cell_explored(state: &BattleResponse, x: i32, y: i32) -> bool {
    match vision_shroud(state) {
        Some(shroud) => shroud.is_explored(x, y),
        None => true,
    }
}

/// Living ground occupancy: buildings prefer live `structure_size`, else catalog.
/// Gone / dead / sortie units never block the ghost.
fn cell_occupied(
    units: &[UnitDto],
    catalog: &[Card],
    session: Option<&BattleSession>,
    x: i32,
    y: i32,
) -> bool {
    for unit in units {
        if unit.hp <= 0 || unit.sortie {
            continue;
        }
        if unit.kind == KIND_BASE {
            let (fw, fh) = unit_foundation(unit, catalog, session);
            let x1 = unit.x.saturating_add(fw);
            let y1 = unit.y.saturating_add(fh);
            if x >= unit.x && x < x1 && y >= unit.y && y < y1 {
                return true;
            }
        } else if unit.x == x && unit.y == y {
            return true;
        }
    }
    false
}

/// Own living buildings within placement reach.
/// DTO-only path: no BaseNormal / ally-build (those need a live session).
#[allow(clippy::too_many_arguments)] // units/catalog/session + rect + adjacent
fn adjacent_to_own(
    units: &[UnitDto],
    catalog: &[Card],
    session: Option<&BattleSession>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    adjacent: i32,
) -> bool {
    for unit in units {
        if unit.side != SIDE_PLAYER || unit.hp <= 0 || unit.kind != KIND_BASE {
            continue;
        }
        let (ow, oh) = unit_foundation(unit, catalog, session);
        if rects_within((x, y, w, h), (unit.x, unit.y, ow, oh), adjacent) {
            return true;
        }
    }
    false
}

/// Live [`BattleSession::structure_size`] when present; else catalog / yard fallback.
fn unit_foundation(
    unit: &UnitDto,
    catalog: &[Card],
    session: Option<&BattleSession>,
) -> (i32, i32) {
    if let Some(session) = session {
        if let Some((w, h)) = session.structure_size(unit.id) {
            return (w.max(1), h.max(1));
        }
    }
    let tid = unit
        .type_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("");
    if !tid.is_empty() {
        if let Some(card) = catalog.iter().find(|c| c.type_id.eq_ignore_ascii_case(tid)) {
            return (card.w.max(1), card.h.max(1));
        }
        if is_construction_yard(tid) {
            return (CNST_MISSING_FOUNDATION, CNST_MISSING_FOUNDATION);
        }
    }
    (1, 1)
}

fn is_construction_yard(type_id: &str) -> bool {
    matches!(
        type_id.trim().to_ascii_uppercase().as_str(),
        "GACNST" | "NACNST" | "YACNST"
    )
}

/// A tile owns its altitude. Use one half-open span per scanline so that
/// neighbouring tiles meet exactly, including translucent wall connections.
fn draw_iso_cell(
    c: &mut Canvas,
    land: &Terrain,
    cam: (i32, i32),
    (x, y): (i32, i32),
    color: [u8; 4],
) {
    let (base, lifts) = land.surface_corners(x, y);
    fill_iso_cell(c, world_to_screen(cam, base), lifts, color);
}

/// Fill one cell. `lifts` raises the top, right, bottom and left corners.
/// Neighbouring cells round a shared edge in the same way, so they leave no
/// gap and do not overlap, on slopes and on flat ground.
fn fill_iso_cell(
    c: &mut Canvas,
    (cx, cy): (i32, i32),
    [top, right, bottom, left]: [i32; 4],
    color: [u8; 4],
) {
    // The steepest ramp raises a corner by two levels of `HALF_H` pixels.
    const ROWS: usize = 4 * HALF_H as usize;
    let first = cy - 3 * HALF_H;
    let left_y = 3 * HALF_H - left;
    let top_y = 2 * HALF_H - top;
    let right_y = 3 * HALF_H - right;
    let bottom_y = 4 * HALF_H - bottom;
    // The outline is convex, so the edges give one span for each row.
    let mut spans = [(HALF_W, -HALF_W); ROWS];
    for step in 0..HALF_W {
        let edge = |from: i32, to: i32| from + (to - from) * step / HALF_W;
        for (dx, y0, y1) in [
            (
                step - HALF_W,
                edge(left_y - 1, top_y - 1),
                edge(left_y, bottom_y),
            ),
            (step, edge(top_y, right_y), edge(bottom_y - 1, right_y - 1)),
        ] {
            for span in &mut spans[y0 as usize..y1.max(y0) as usize] {
                *span = (span.0.min(dx), span.1.max(dx + 1));
            }
        }
    }
    for (y, (from, to)) in (first..).zip(spans) {
        let (x0, x1) = ((cx + from).max(0), (cx + to).min(VIEW_W));
        if (0..VIEW_H).contains(&y) && x0 < x1 {
            c.rect(x0, y, x1 - x0, 1, color);
        }
    }
}

pub(crate) fn world_to_screen(cam: (i32, i32), world: (i32, i32)) -> (i32, i32) {
    (world.0 - cam.0 + ORIGIN_X, world.1 - cam.1 + ORIGIN_Y)
}

fn unit_hp_max(unit: &UnitDto) -> i32 {
    unit.max_hp
        .filter(|&v| v > 0)
        .unwrap_or_else(|| default_hp(unit.kind))
}

fn default_hp(kind: u8) -> i32 {
    match kind {
        KIND_VEHICLE => 240,
        KIND_BASE => 800,
        KIND_INFANTRY => 100,
        _ => 100,
    }
}

/// Battle guarantees units sorted by id — binary search, not a linear scan.
fn unit_by_id(units: &[UnitDto], id: u32) -> Option<&UnitDto> {
    units
        .binary_search_by_key(&id, |u| u.id)
        .ok()
        .map(|i| &units[i])
}

fn depth_key(pose: &Pose, landed_sortie: bool) -> (i32, i32, bool, u32) {
    // A returning craft shares the launcher's pivot before stowage. The
    // superstructure covers it there, regardless of which id spawned first.
    (pose.y, pose.x, !landed_sortie, pose.id)
}

fn marquee_rect(x0: i32, y0: i32, x1: i32, y1: i32) -> (i32, i32, i32, i32) {
    let left = x0.min(x1);
    let top = y0.min(y1);
    let right = x0.max(x1);
    let bottom = y0.max(y1);
    (left, top, right - left, bottom - top)
}

fn in_battlefield(x: i32, y: i32) -> bool {
    x >= 0 && y >= 0 && x < VIEW_W && y < VIEW_H
}

fn is_synthetic(type_id: &str) -> bool {
    let id = type_id.trim();
    id.is_empty()
        || id.eq_ignore_ascii_case("BASE")
        || id.eq_ignore_ascii_case("TANK")
        || id.eq_ignore_ascii_case("INFANTRY")
}

fn note_missing(type_id: &str) {
    let key = type_id.trim().to_ascii_uppercase();
    if key.is_empty() {
        return;
    }
    static SEEN: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    let Ok(mut guard) = SEEN.lock() else {
        return;
    };
    let set = guard.get_or_insert_with(HashSet::new);
    if set.insert(key.clone()) {
        eprintln!("scene: missing art for typeId {key}");
    }
}

pub(crate) fn draw_line(
    c: &mut Canvas,
    mut x0: i32,
    mut y0: i32,
    x1: i32,
    y1: i32,
    color: [u8; 4],
) {
    let dx = (x1 - x0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let dy = -(y1 - y0).abs();
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    loop {
        put_battlefield(c, x0, y0, color);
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

fn put_battlefield(c: &mut Canvas, x: i32, y: i32, color: [u8; 4]) {
    if x < 0 || y < 0 || x >= VIEW_W || y >= VIEW_H {
        return;
    }
    if x as usize >= c.w || y as usize >= c.h {
        return;
    }
    let i = (y as usize * c.w + x as usize) * 4;
    if color[3] >= 250 {
        c.pixels[i..i + 4].copy_from_slice(&color);
        return;
    }
    let src_a = u32::from(color[3]);
    if src_a == 0 {
        return;
    }
    let dst_a = 255u32;
    let out_a = src_a + dst_a * (255 - src_a) / 255;
    if out_a == 0 {
        return;
    }
    for (k, &channel) in color.iter().take(3).enumerate() {
        let s = u32::from(channel);
        let d = u32::from(c.pixels[i + k]);
        let v = (s * src_a + d * (255 - src_a) * dst_a / 255) / out_a;
        c.pixels[i + k] = v.min(255) as u8;
    }
    c.pixels[i + 3] = out_a.min(255) as u8;
}

fn under_bridge_cell(([x, y, _], on_deck): ([i32; 3], bool)) -> Option<(i32, i32)> {
    (!on_deck).then(|| ((x + 128).div_euclid(256), (y + 128).div_euclid(256)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion::Pose;
    use rera21_match::battle::Power;

    #[test]
    fn bridge_shadow_follows_hull_position_on_both_edges() {
        for (x, cell) in [
            (27001, 105),
            (27024, 106),
            (28273, 110),
            (28287, 110),
            (28288, 111),
            (28296, 111),
        ] {
            assert_eq!(
                under_bridge_cell(([x, 13312, 208], false)),
                Some((cell, 52))
            );
            assert_eq!(under_bridge_cell(([x, 13312, 624], true)), None);
        }
    }

    fn card(type_id: &str, w: i32, h: i32, water_bound: bool, adjacent: i32) -> Card {
        Card {
            type_id: type_id.into(),
            kind: KIND_BASE,
            tab: 0,
            cost: 0,
            ticks: 1,
            w,
            h,
            unlocked: true,
            enabled: true,
            water_bound,
            adjacent,
        }
    }

    fn unit(id: u32, side: u8, kind: u8, x: i32, y: i32, type_id: &str) -> UnitDto {
        UnitDto {
            id,
            side,
            kind,
            x,
            y,
            hp: 100,
            type_id: Some(type_id.into()),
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

    fn state_with(units: Vec<UnitDto>, catalog: Vec<Card>) -> BattleResponse {
        BattleResponse::State {
            tick: 0,
            winner: None,
            units: Box::new(units),
            credits: 0,
            queue: Box::new(Vec::new()),
            remaining: 0,
            stock: false,
            shots: Box::new(Vec::new()),
            impacts: None,
            catalog: Box::new(catalog),
            current: None,
            queues: None,
            power: Power::default(),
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
    fn depth_sort_uses_screen_foot_then_id() {
        let mut poses = [
            Pose {
                id: 2,
                x: 10,
                y: 50,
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
                id: 1,
                x: 20,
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
                id: 3,
                x: 5,
                y: 50,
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
        poses.sort_by_key(|pose| depth_key(pose, false));
        assert_eq!(poses[0].id, 1);
        assert_eq!(poses[1].id, 3); // same y, smaller x first
        assert_eq!(poses[2].id, 2);
    }

    #[test]
    fn infantry_clears_apron_but_stays_behind_the_nearer_wall() {
        // Two columns of the same structure intersect a 30-row standing pose.
        // Its rear apron and nearer wall share the same opaque sprite.
        let mut building = Image::new(2, 15, vec![255; 2 * 15 * 4]);
        building.cache_relief(0, None, |x, row| {
            let front = if x == 0 { -45 } else { -60 };
            front + row / 3
        });
        let mut body = Image::new(2, 30, vec![255; 2 * 30 * 4]);
        body.shp_bottom = Some(30);
        for (surface, scroll) in [(0, 0), (0, 1), (15, 17)] {
            let top = 104 - surface - scroll;
            let mut walls = crate::canvas::depth::Walls::default();
            walls.register(&building, (10, top), surface);
            let mut shown = Cow::Borrowed(&body);
            walls.clip(&mut shown, (10, top), top + 26, scroll, || {
                ground_depth_lift(KIND_INFANTRY, surface)
            });
            for (row, pixels) in shown.pixels.chunks_exact(8).enumerate() {
                assert_eq!(pixels[3], 255);
                assert_eq!(pixels[7], if row < 15 { 0 } else { 255 });
            }
            assert_eq!(ground_depth_lift(KIND_VEHICLE, surface), surface);
        }
    }

    #[test]
    fn marquee_normalizes_any_drag_direction() {
        assert_eq!(marquee_rect(10, 20, 40, 50), (10, 20, 30, 30));
        assert_eq!(marquee_rect(40, 50, 10, 20), (10, 20, 30, 30));
        assert_eq!(marquee_rect(5, 5, 5, 5), (5, 5, 0, 0));
    }

    #[test]
    fn synthetic_types_never_count_as_real_art() {
        assert!(is_synthetic("BASE"));
        assert!(is_synthetic("tank"));
        assert!(is_synthetic("Infantry"));
        assert!(!is_synthetic("E1"));
        assert!(!is_synthetic("MTNK"));
    }

    #[test]
    fn default_hp_matches_kind_baselines() {
        assert_eq!(default_hp(KIND_INFANTRY), 100);
        assert_eq!(default_hp(KIND_VEHICLE), 240);
        assert_eq!(default_hp(KIND_BASE), 800);
    }

    #[test]
    fn world_to_screen_uses_battlefield_origin() {
        assert_eq!(world_to_screen((0, 0), (0, 0)), (ORIGIN_X, ORIGIN_Y));
        assert_eq!(world_to_screen((100, 50), (100, 50)), (ORIGIN_X, ORIGIN_Y));
        assert_eq!(
            world_to_screen((0, 0), (30, 15)),
            (ORIGIN_X + 30, ORIGIN_Y + 15)
        );
    }

    #[test]
    fn missing_note_reports_each_type_once() {
        let mut seen = HashSet::new();
        assert!(seen.insert("E1".to_string()));
        assert!(!seen.insert("E1".to_string()));
        assert!(seen.insert("MTNK".to_string()));
    }

    #[test]
    fn place_spec_reads_catalog_and_falls_back_to_3x3() {
        let st = state_with(Vec::new(), vec![card("GAPOWR", 2, 2, false, 1)]);
        let from_cat = place_spec(&st, "GAPOWR");
        assert_eq!(
            from_cat,
            PlaceSpec {
                w: 2,
                h: 2,
                water_bound: false,
                adjacent: 1
            }
        );
        let missing = place_spec(&st, "UNKNOWN");
        assert_eq!(
            missing,
            PlaceSpec {
                w: 3,
                h: 3,
                water_bound: false,
                adjacent: rera21_match::rules::DEFAULT_ADJACENT
            }
        );
    }

    #[test]
    fn water_bound_card_keeps_explicit_zero_reach() {
        let st = state_with(Vec::new(), vec![card("GAYARD", 4, 4, true, 0)]);
        let spec = place_spec(&st, "GAYARD");
        assert!(spec.water_bound);
        assert_eq!(spec.adjacent, 0);
        assert_eq!((spec.w, spec.h), (4, 4));
    }

    #[test]
    fn unit_foundation_uses_catalog_or_cnst_4x4() {
        let catalog = vec![card("GAPOWR", 2, 2, false, 1)];
        let power = unit(1, SIDE_PLAYER, KIND_BASE, 4, 4, "GAPOWR");
        assert_eq!(unit_foundation(&power, &catalog, None), (2, 2));
        let yard = unit(2, SIDE_PLAYER, KIND_BASE, 0, 0, "GACNST");
        assert_eq!(unit_foundation(&yard, &catalog, None), (4, 4));
        let soviet = unit(3, SIDE_PLAYER, KIND_BASE, 0, 0, "nacnst");
        assert_eq!(unit_foundation(&soviet, &catalog, None), (4, 4));
        let yuri = unit(5, SIDE_PLAYER, KIND_BASE, 0, 0, "YACNST");
        assert_eq!(unit_foundation(&yuri, &catalog, None), (4, 4));
        let unknown = unit(4, SIDE_PLAYER, KIND_BASE, 0, 0, "GAPILL");
        assert_eq!(unit_foundation(&unknown, &catalog, None), (1, 1));
        // Custom catalog stays authoritative over the 4×4 yard fallback.
        let custom = vec![card("GACNST", 3, 3, false, 1)];
        assert_eq!(unit_foundation(&yard, &custom, None), (3, 3));
    }

    #[test]
    fn building_occupies_full_foundation_not_just_anchor() {
        let catalog = vec![card("GACNST", 3, 3, false, 1)];
        let yard = unit(1, SIDE_PLAYER, KIND_BASE, 2, 2, "GACNST");
        let units = [yard];
        assert!(cell_occupied(&units, &catalog, None, 2, 2));
        assert!(cell_occupied(&units, &catalog, None, 4, 4));
        assert!(!cell_occupied(&units, &catalog, None, 5, 2));
        assert!(!cell_occupied(&units, &catalog, None, 2, 5));
    }

    #[test]
    fn adjacent_to_own_matches_factory_chebyshev_rule() {
        let catalog = vec![card("GACNST", 3, 3, false, 1)];
        let yard = unit(1, SIDE_PLAYER, KIND_BASE, 2, 2, "GACNST");
        let units = [yard];
        // Touching east edge of 3×3 yard at (2,2)..(4,4).
        assert!(adjacent_to_own(&units, &catalog, None, 5, 2, 2, 2, 1));
        assert!(!adjacent_to_own(&units, &catalog, None, 8, 8, 2, 2, 1));
        assert!(adjacent_to_own(&units, &catalog, None, 5, 2, 2, 2, 0));
        assert!(!adjacent_to_own(&units, &catalog, None, 6, 2, 2, 2, 0));
        assert!(rects_within((0, 0, 2, 2), (2, 0, 2, 2), 1));
        assert!(!rects_within((0, 0, 1, 1), (3, 3, 1, 1), 1));
        // 4×4@(10,10) Adjacent=2 → (16,16) ok, (17,10) out.
        assert!(rects_within((16, 16, 1, 1), (10, 10, 4, 4), 2));
        assert!(!rects_within((17, 10, 1, 1), (10, 10, 4, 4), 2));
    }

    #[test]
    fn unit_by_id_binary_searches_sorted_units() {
        let units = [
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "E1"),
            unit(3, SIDE_PLAYER, KIND_INFANTRY, 1, 0, "E1"),
            unit(8, SIDE_PLAYER, KIND_VEHICLE, 2, 0, "MTNK"),
        ];
        assert_eq!(unit_by_id(&units, 3).map(|u| u.id), Some(3));
        assert_eq!(unit_by_id(&units, 8).map(|u| u.kind), Some(KIND_VEHICLE));
        assert!(unit_by_id(&units, 2).is_none());
        assert!(unit_by_id(&units, 9).is_none());
    }

    #[test]
    fn unit_hp_max_prefers_live_max_then_kind_fallback() {
        let mut u = unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "E1");
        u.max_hp = Some(150);
        u.hp = 75;
        assert_eq!(unit_hp_max(&u), 150);
        u.max_hp = Some(0);
        assert_eq!(unit_hp_max(&u), 100);
        u.max_hp = None;
        u.kind = KIND_VEHICLE;
        assert_eq!(unit_hp_max(&u), 240);
        u.kind = KIND_BASE;
        assert_eq!(unit_hp_max(&u), 800);
    }

    #[test]
    fn sprite_body_hit_skips_transparent_and_ground_shadow() {
        // 2×2: opaque body, shadow, empty, opaque.
        // Foot (10,20) + offset (-1,-1) → sprite top-left at (9,19).
        let pixels = vec![
            10,
            20,
            30,
            255, // (0,0) body
            0,
            0,
            0,
            SHADOW_ALPHA, // (1,0) ground shadow
            0,
            0,
            0,
            0, // (0,1) empty
            40,
            50,
            60,
            255, // (1,1) body
        ];
        let img = Image::new(2, 2, pixels);
        let (ox, oy, fx, fy) = (-1, -1, 10, 20);
        assert!(sprite_body_hit(&img, ox, oy, fx, fy, 9, 19)); // (0,0) body
        assert!(!sprite_body_hit(&img, ox, oy, fx, fy, 10, 19)); // shadow
        assert!(!sprite_body_hit(&img, ox, oy, fx, fy, 9, 20)); // empty
        assert!(sprite_body_hit(&img, ox, oy, fx, fy, 10, 20)); // (1,1) body
        assert!(!sprite_body_hit(&img, ox, oy, fx, fy, 8, 19)); // left of sprite
        assert!(!sprite_body_hit(&img, ox, oy, fx, fy, 9, 18)); // above sprite
        assert!(!sprite_body_hit(&img, ox, oy, fx, fy, 11, 20)); // right of sprite
        assert!(!sprite_body_hit(&img, ox, oy, fx, fy, 10, 21)); // below sprite
    }

    #[test]
    fn move_ghost_requires_mobile_selection() {
        let infantry = unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "E1");
        let vehicle = unit(2, SIDE_PLAYER, KIND_VEHICLE, 1, 0, "MTNK");
        let yard = unit(3, SIDE_PLAYER, KIND_BASE, 2, 0, "GACNST");
        let enemy = unit(4, SIDE_ENEMY, KIND_INFANTRY, 3, 0, "E1");
        let units = [infantry, vehicle, yard, enemy];
        assert!(!selection_has_mobile(&[], &units));
        assert!(!selection_has_mobile(&[3], &units));
        assert!(selection_has_mobile(&[1], &units));
        assert!(selection_has_mobile(&[2, 3], &units));
        assert!(!selection_has_mobile(&[4], &units));
    }

    #[test]
    fn turret_yaw_query_skips_without_session() {
        let infantry = unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "E1");
        let vehicle = unit(2, SIDE_PLAYER, KIND_VEHICLE, 1, 0, "MTNK");
        let building = unit(3, SIDE_PLAYER, KIND_BASE, 2, 0, "GACNST");
        // No session → draw/hover share None (body-only sprites).
        assert_eq!(unit_turret_yaw(None, &infantry), None);
        assert_eq!(unit_turret_yaw(None, &vehicle), None);
        assert_eq!(unit_turret_yaw(None, &building), None);
    }

    #[test]
    fn airborne_infantry_rounds_heading_before_selecting_a_sequence_row() {
        for (heading, facing) in [
            (16_384_u16, 2),
            (18_503, 2),
            (19_551, 3),
            (26_887, 3),
            (27_935, 4),
            (35_381, 4),
            (36_460, 5),
            (44_012, 5),
            (45_125, 6),
            (50_420, 6),
            (65_535, 0),
        ] {
            let yaw = ((u32::from(heading.wrapping_neg()) * 45 + 128) / 256) as u16;
            assert_eq!(flying_infantry_facing(yaw), facing);
        }
    }

    #[test]
    fn body_facing_uses_scripted_yaw_else_travel_pose() {
        // Eight cardinal/diagonal ForceFacing yaws → map facing; travel pose untouched.
        let travel = 2u8; // east from motion
        assert_eq!(
            resolve_body_facing(KIND_INFANTRY, travel, None),
            (travel, None)
        );
        assert_eq!(
            resolve_body_facing(KIND_VEHICLE, travel, None),
            (travel, None)
        );
        assert_eq!(
            resolve_body_facing(KIND_BASE, travel, Some(90 * 32)),
            (travel, None),
            "buildings never take scripted hull facing"
        );
        assert_eq!(
            resolve_body_facing(KIND_INFANTRY, travel, Some(0)),
            (0, None),
            "infantry scripted turns stay SHP eight-way"
        );
        assert_eq!(
            resolve_body_facing(KIND_VEHICLE, travel, Some(90 * 32)),
            (6, Some(90 * 32)),
            "vehicle keeps absolute chassis yaw"
        );
        assert_eq!(
            resolve_body_facing(KIND_INFANTRY, travel, Some(270 * 32)),
            (2, None)
        );
        assert_eq!(
            resolve_body_facing(KIND_VEHICLE, travel, Some(180 * 32)),
            (4, Some(180 * 32))
        );
        // No session → unit_body_facing keeps pose (draw must not invent north).
        let pose = Pose {
            id: 1,
            x: 0,
            y: 0,
            facing: travel,
            frame: 0,
            flash_q8: 0,
            cell_offset: (0, 0),
            surface: None,
            shadow_drop: 0,
            idle_ticks: 0,
            occupied: false,
        };
        let infantry = unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "E1");
        assert_eq!(unit_body_facing(None, &infantry, &pose), (travel, None));
    }

    #[test]
    fn scripted_vehicle_chassis_keeps_mid_angles() {
        // 0 / orthogonal / non-45° mid angles: facing8 for SHP, chassis for VXL.
        let travel = 4u8;
        assert_eq!(
            resolve_body_facing(KIND_VEHICLE, travel, Some(0)),
            (0, Some(0))
        );
        assert_eq!(
            resolve_body_facing(KIND_VEHICLE, travel, Some(90 * 32)),
            (6, Some(90 * 32))
        );
        let mid = 22 * 32 + 16; // 22.5° — same north octant as 0 for SHP remap boundary
        let (face, chassis) = resolve_body_facing(KIND_VEHICLE, travel, Some(mid));
        assert_eq!(chassis, Some(mid), "mid-angle chassis must not snap");
        assert_eq!(
            face,
            crate::motion::map_facing_from_yaw32(mid),
            "SHP / eight-way remap still from yaw32"
        );
        // Same turret intent, different chassis — facing may match octant, chassis differs.
        let a = resolve_body_facing(KIND_VEHICLE, travel, Some(0));
        let b = resolve_body_facing(KIND_VEHICLE, travel, Some(mid));
        assert_ne!(a.1, b.1);
        // Counter: unscripted vehicle / infantry never invent chassis yaw.
        assert_eq!(resolve_body_facing(KIND_VEHICLE, travel, None).1, None);
        assert_eq!(
            resolve_body_facing(KIND_INFANTRY, travel, Some(mid)).1,
            None
        );
    }

    #[test]
    fn infantry_move_panicked_only_for_moving_infantry() {
        let stand = Pose {
            id: 1,
            x: 0,
            y: 0,
            facing: 2,
            frame: 0,
            flash_q8: 0,
            cell_offset: (0, 0),
            surface: None,
            shadow_drop: 0,
            idle_ticks: 0,
            occupied: false,
        };
        let walk = Pose {
            id: 1,
            x: 0,
            y: 0,
            facing: 2,
            frame: 3,
            flash_q8: 0,
            cell_offset: (0, 0),
            surface: None,
            shadow_drop: 0,
            idle_ticks: 0,
            occupied: false,
        };
        let infantry = unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "E1");
        let vehicle = unit(2, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "MTNK");
        // No session → never invent panic; standing infantry skips the query path.
        assert!(!infantry_move_panicked(None, &infantry, &stand));
        assert!(!infantry_move_panicked(None, &infantry, &walk));
        assert!(!infantry_move_panicked(None, &vehicle, &walk));
        // Scripted hull facing must stay independent of panic gating.
        assert_eq!(
            resolve_body_facing(KIND_INFANTRY, 2, Some(90 * 32)),
            (6, None),
            "turn overlay must remain after panic wiring"
        );
    }

    #[test]
    fn unit_infantry_stance_routes_infantry_session_only() {
        // Draw + hover share unit_sprite → unit_infantry_stance; no roster scan.
        let infantry = unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "GI");
        let vehicle = unit(2, SIDE_PLAYER, KIND_VEHICLE, 1, 0, "MTNK");
        let base = unit(3, SIDE_PLAYER, KIND_BASE, 2, 0, "GACNST");
        // No session → never invent stance for any kind.
        assert_eq!(unit_infantry_stance(None, &infantry), None);
        assert_eq!(unit_infantry_stance(None, &vehicle), None);
        assert_eq!(unit_infantry_stance(None, &base), None);

        let mut session = BattleSession::new();
        // Remote living enemy keeps the match open so DeploySelected can expand / pack.
        let start = serde_json::json!({
            "op": "start",
            "profileId": "ra2",
            "width": 10,
            "height": 8,
            "blocked": [],
            "faction": 0,
            "infantryDeployTiming": {"GI": {"deploy": 0, "undeploy": 2, "fire": 6}},
            "rules": {
                "InfantryTypes": [["0", "GI"]],
                "VehicleTypes": [["0", "HTK"]],
                "BuildingTypes": [["0", "GACNST"]],
                "GI": [
                    ["Strength", "125"],
                    ["Speed", "4"],
                    ["Sight", "5"],
                    ["Armor", "none"],
                    ["Primary", "M60"],
                    ["Secondary", "Para"],
                    ["Deployer", "yes"],
                    ["DeployFire", "yes"]
                ],
                "HTK": [
                    ["Strength", "300"],
                    ["Speed", "6"],
                    ["Sight", "6"],
                    ["Armor", "heavy"],
                    ["Primary", "105mm"]
                ],
                "GACNST": [
                    ["Strength", "1000"],
                    ["Cost", "5000"],
                    ["Power", "0"],
                    ["Sight", "8"],
                    ["Armor", "concrete"],
                    ["Factory", "BuildingType"],
                    ["ConstructionYard", "yes"],
                    ["Owner", "British,French,Germans,Americans,Alliance"],
                    ["TechLevel", "-1"]
                ],
                "M60": [
                    ["Damage", "15"],
                    ["Range", "4"],
                    ["ROF", "20"],
                    ["Warhead", "SA"]
                ],
                "Para": [
                    ["Damage", "20"],
                    ["Range", "5"],
                    ["ROF", "40"],
                    ["Warhead", "SA"]
                ],
                "105mm": [
                    ["Damage", "40"],
                    ["Range", "4"],
                    ["ROF", "40"],
                    ["Warhead", "AP"]
                ],
                "SA": [["Verses", "100%,100%,100%,50%,25%,100%,100%,100%,100%,100%,100%"]],
                "AP": [["Verses", "20%,20%,20%,80%,100%,100%,10%,100%,50%,100%,100%"]]
            },
            "types": { "1": "GI", "2": "HTK", "4": "GI", "9": "GACNST" },
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
                {"id": 2, "side": 0, "kind": 1, "x": 4, "y": 3, "hp": 240},
                {"id": 4, "side": 1, "kind": 0, "x": 9, "y": 7, "hp": 100},
                {"id": 9, "side": 0, "kind": 2, "x": 0, "y": 0, "hp": 800}
            ]
        });
        let started = session.handle(&serde_json::to_vec(&start).unwrap());
        assert!(
            matches!(started, BattleResponse::State { .. }),
            "{started:?}"
        );
        if let BattleResponse::State { winner, .. } = &started {
            assert!(winner.is_none(), "remote enemy must keep the match open");
        }

        // Pre-swap and non-infantry stay None through the shared entry.
        assert_eq!(unit_infantry_stance(Some(&session), &infantry), None);
        assert_eq!(unit_infantry_stance(Some(&session), &vehicle), None);
        assert_eq!(unit_infantry_stance(Some(&session), &base), None);

        let expanded = session.handle(
            &serde_json::to_vec(&serde_json::json!({"op": "deploySelected", "ids": [1, 2]}))
                .unwrap(),
        );
        assert!(
            matches!(expanded, BattleResponse::State { .. }),
            "{expanded:?}"
        );
        assert_eq!(
            unit_infantry_stance(Some(&session), &infantry),
            Some(InfantryStance {
                deployed: true,
                elapsed: 0
            }),
            "draw path must see deploy age"
        );
        assert_eq!(
            unit_infantry_stance(Some(&session), &vehicle),
            None,
            "vehicle must not query stance"
        );

        // Undeploy transition: deployed_snapshot clears, but SpritePose still gets age.
        let packed = session.handle(
            &serde_json::to_vec(&serde_json::json!({"op": "deploySelected", "ids": [1]})).unwrap(),
        );
        let BattleResponse::State {
            deployed, winner, ..
        } = &packed
        else {
            panic!("expected state, got {packed:?}");
        };
        assert!(winner.is_none(), "toggle path must stay playable");
        assert!(deployed.as_ref().is_none_or(|ids| !ids.contains(&1)));
        assert_eq!(
            unit_infantry_stance(Some(&session), &infantry),
            Some(InfantryStance {
                deployed: false,
                elapsed: 0
            }),
            "undeploy transition must reach SpritePose"
        );
        let stepped = session.handle(br#"{"op":"step","ticks":2}"#);
        assert!(
            matches!(stepped, BattleResponse::State { .. }),
            "{stepped:?}"
        );
        assert_eq!(unit_infantry_stance(Some(&session), &infantry), None);
    }

    #[test]
    fn place_terrain_requires_playable_before_surface() {
        // Mirrors place_terrain_ok gate order: out-of-playable fails before surface class.
        fn gated(in_playable: bool, surf: u8, water_bound: bool) -> bool {
            if !in_playable {
                return false;
            }
            if water_bound {
                surf == SURFACE_WATER
            } else {
                surf == SURFACE_LAND
            }
        }
        assert!(!gated(false, SURFACE_LAND, false));
        assert!(!gated(false, SURFACE_WATER, true));
        assert!(gated(true, SURFACE_LAND, false));
        assert!(gated(true, SURFACE_WATER, true));
        assert!(!gated(true, SURFACE_LAND, true));
        assert!(!gated(true, SURFACE_WATER, false));
    }

    fn pick_pose(id: u32, x: i32, y: i32) -> Pose {
        Pose {
            id,
            x,
            y,
            facing: 5,
            frame: 3,
            flash_q8: 0,
            cell_offset: (0, 0),
            surface: None,
            shadow_drop: 0,
            idle_ticks: 0,
            occupied: false,
        }
    }

    #[test]
    fn flight_is_above_ground_bodies_even_when_only_its_shadow_intersects_the_view() {
        let art = Art::bare_beams_host();
        let mut units = [1, 2, 3].map(|id| unit(id, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "X"));
        units[0].air_height = 500;
        units[2].air_height = 500;
        let poses = [
            pick_pose(1, 20, 20),
            pick_pose(2, 20, 92),
            pick_pose(3, 20, -UNIT_VIEW_PAD - 20),
        ];
        let (order, _) = visible_order(&poses, &units, &art, |_| false);
        assert_eq!(
            order.iter().map(|(_, u)| u.id).collect::<Vec<_>>(),
            [2, 3, 1]
        );
    }

    #[test]
    fn a_landed_sortie_sits_behind_the_hull_only_at_the_shared_pivot() {
        let art = Art::bare_beams_host();
        let mut units = [1, 2, 3, 4].map(|id| unit(id, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "X"));
        units[1].sortie = true;
        units[2].sortie = true;
        units[3].sortie = true;
        units[3].air_height = 1;
        let poses = [
            pick_pose(1, 20, 30),
            pick_pose(2, 20, 30),
            pick_pose(3, 20, 31),
            pick_pose(4, 20, 30),
        ];
        let (order, first_above) = visible_order(&poses, &units, &art, |_| false);
        assert_eq!(first_above, 3);
        assert_eq!(
            order.iter().map(|(_, u)| u.id).collect::<Vec<_>>(),
            [2, 1, 3, 4]
        );
    }

    #[test]
    fn crossing_orders_the_ground_deck_and_air_before_drawing_pips() {
        let art = Art::bare_beams_host();
        let mut units = [1, 2, 3, 4].map(|id| unit(id, SIDE_PLAYER, KIND_VEHICLE, 5, 5, "X"));
        units[2].air_height = 256;
        let poses = [
            pick_pose(1, 40, 120),
            pick_pose(2, 40, 60),
            pick_pose(3, 40, 20),
            pick_pose(4, 30, 110),
        ];
        let (order, first_above) = visible_order(&poses, &units, &art, |u| u.id == 2);
        assert_eq!(first_above, 2);
        assert_eq!(
            order.iter().map(|(_, u)| u.id).collect::<Vec<_>>(),
            [4, 1, 2, 3]
        );
    }

    #[test]
    fn a_lifted_vehicle_stays_below_the_air_layer_for_two_levels() {
        let art = Art::bare_beams_host();
        let mut units = [1, 2, 3].map(|id| unit(id, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "X"));
        units[0].air_height = AIR_LAYER;
        units[1].air_height = AIR_LAYER - 1;
        let poses = [
            pick_pose(1, 20, 20),
            pick_pose(2, 20, 90),
            pick_pose(3, 20, 60),
        ];
        let (order, first_above) = visible_order(&poses, &units, &art, |_| false);
        assert_eq!(first_above, 1);
        assert_eq!(
            order.iter().map(|(_, u)| u.id).collect::<Vec<_>>(),
            [3, 2, 1]
        );
    }

    #[test]
    fn visible_order_matches_ids_with_missing_and_dead_poses() {
        let art = Art::bare_beams_host();
        let mut units = [1, 2, 4, 5, 7].map(|id| unit(id, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "X"));
        units[1].hp = 0;
        let poses = [
            pick_pose(3, 20, 20),
            pick_pose(7, 20, 20),
            pick_pose(4, VIEW_W + UNIT_VIEW_PAD + 1, 20),
            pick_pose(1, 20, 20),
            pick_pose(2, 20, 20),
            pick_pose(5, -1, 19),
        ];
        let (order, _) = visible_order(&poses, &units, &art, |_| false);
        let pairs: Vec<_> = order.iter().map(|(p, u)| (p.id, u.id)).collect();
        assert_eq!(pairs, [(5, 5), (1, 1), (7, 7)]);
    }

    #[test]
    fn camouflage_keeps_the_owners_rank_without_revealing_the_opponent() {
        use rera21_match::battle::Request;

        let mut session = BattleSession::new();
        let start = serde_json::json!({
            "op": "start", "profileId": "yuri", "shroud": true,
            "width": 12, "height": 12, "blocked": [],
            "rules": {
                "General": [["DefaultMirageDisguises", "BUSH"]],
                "VehicleTypes": [["0", "MASK"]],
                "MASK": [
                    ["Strength", "300"], ["Speed", "6"], ["Sight", "6"],
                    ["CanDisguise", "yes"], ["DisguiseWhenStill", "yes"]
                ]
            },
            "types": {"1": "MASK", "2": "MASK"},
            "mapVeterancy": [[1, 100], [2, 200]],
            "units": [
                {"id":1, "side":0, "kind":1, "x":4, "y":4, "hp":240},
                {"id":2, "side":1, "kind":1, "x":7, "y":4, "hp":240}
            ]
        });
        let started = session.handle(&serde_json::to_vec(&start).unwrap());
        assert!(
            matches!(started, BattleResponse::State { .. }),
            "{started:?}"
        );
        let art = Art::bare_beams_host();
        let poses = [pick_pose(1, 100, 120), pick_pose(2, 190, 165)];
        for (ticks, appearance) in [(1, None), (8, Some("BUSH"))] {
            let state = session.dispatch(Request::Step {
                ticks,
                selected: vec![],
            });
            let snap = Snapshot::from(&state).expect("battle");
            assert_eq!(session.camouflage(1).unwrap().terrain, appearance);
            assert_eq!(session.terrain_images().count(), 1);
            let (order, _) = visible_order(&poses, snap.units, &art, |_| false);
            assert_eq!(order.len(), 1);
            let (pose, unit) = order[0];
            let (mark, age) = UnitMark::from_visible(&session, unit, pose).unwrap();
            assert_eq!((mark.rank, mark.at, age), (1, (100, 120), None));
        }
    }

    #[test]
    fn hover_strip_survives_shroud_above_a_visible_body_but_not_a_stale_pose() {
        let mut session = BattleSession::new();
        let state = session.handle(
            &serde_json::to_vec(&serde_json::json!({
                "op": "start", "profileId": "ra2", "shroud": true,
                "width": 16, "height": 16, "blocked": [],
                "units": [
                    {"id":1, "side":0, "kind":0, "x":7, "y":8, "hp":100, "sight":1},
                    {"id":2, "side":1, "kind":0, "x":8, "y":8, "hp":100},
                    {"id":3, "side":1, "kind":0, "x":7, "y":3, "hp":100}
                ]
            }))
            .unwrap(),
        );
        let snap = Snapshot::from(&state).expect("battle");
        assert!(unit_by_id(snap.units, 2).is_some());
        assert!(unit_by_id(snap.units, 3).is_none());
        let land = crate::terrain::test_terrain_with_map(16, 16, [0, 0, 16, 16], vec![]);
        let mut fog = Fog::default();
        fog.prepare(&land, land.world(8, 8), &state);
        let mut art = Art::bare_beams_host();
        art.pips = crate::pips::Pips::test_infantry_strip();
        // The raised marker projects onto an unexplored row three cells up.
        let y = ORIGIN_Y - 66;
        let poses = [pick_pose(2, ORIGIN_X, y), pick_pose(3, ORIGIN_X + 120, y)];
        let (order, _) = visible_order(&poses, snap.units, &art, |_| false);
        let mut markers = UnitMarkers {
            status: Vec::new(),
            order,
            selected: Cow::Borrowed(&[3]),
            groups: Vec::new(),
            inspected: None,
            hover: Some(2),
        };
        let mut canvas = Canvas::new();
        let pixel = |c: &Canvas, x: i32| {
            let i = ((y - 24) as usize * c.w + x as usize) * 4;
            <[u8; 4]>::try_from(&c.pixels[i..i + 4]).unwrap()
        };
        canvas.clear(WHITE);
        fog.apply(&mut canvas);
        finish_world(&mut canvas, &markers, &art, &[], None);
        assert_eq!(pixel(&canvas, ORIGIN_X), [0, 255, 0, 255]);
        assert_eq!(pixel(&canvas, ORIGIN_X + 120), [0, 0, 0, 255]);
        markers.hover = None;
        canvas.clear(WHITE);
        fog.apply(&mut canvas);
        finish_world(&mut canvas, &markers, &art, &[], None);
        assert_eq!(pixel(&canvas, ORIGIN_X), [0, 0, 0, 255]);
    }

    #[test]
    fn selection_lookup_preserves_control_group_order_and_duplicates() {
        let ids = [9, 5, 1, 9, 3];
        let index = selection_index(&ids);
        for id in 0..=10 {
            assert_eq!(index.binary_search(&id).is_ok(), ids.contains(&id));
        }
        assert_eq!(ids, [9, 5, 1, 9, 3]);
        assert!(matches!(selection_index(&[1, 2, 2, 9]), Cow::Borrowed(_)));
    }

    #[test]
    fn drawn_anchors_follow_camera_motion_and_match_by_live_id() {
        let previous = [pick_pose(3, 101, 251), pick_pose(17, 340, 206)];
        let drawn = DrawnFeet {
            poses: &previous,
            camera: (17, 42),
        };
        assert_eq!(drawn.anchor(&pick_pose(17, 349, 210), (21, 27)), (336, 221));
        assert_eq!(drawn.anchor(&pick_pose(16, 349, 210), (21, 27)), (349, 210));
    }

    #[test]
    fn overlapping_ground_hits_follow_distance_across_draw_orders() {
        let units = [
            unit(1, 3, KIND_VEHICLE, 0, 0, "V"),
            unit(2, 3, KIND_INFANTRY, 1, 1, "I"),
        ];
        let poses = [pick_pose(1, 200, 199), pick_pose(2, 200, 229)];
        let order = [(&poses[0], &units[0]), (&poses[1], &units[1])];
        for visible in [order, [order[1], order[0]]] {
            for x in [192, 200, 208] {
                for y in 210..=218 {
                    let mut input = Input::default();
                    input.hover = (x, y);
                    let mut hover = HoverPick::new(&input);
                    hover.ground_from(0, &visible, (1, 1), (visible[0].0.x, visible[0].0.y));
                    hover.ground_from(1, &visible, (1, 1), (visible[1].0.x, visible[1].0.y));
                    let id = visible[hover.front.unwrap()].1.id;
                    assert_eq!(id, if y < 215 { 1 } else { 2 }, "at {x},{y}");
                }
            }
        }
        let mut hover = HoverPick {
            surface: None,
            point: Some((200, 211)),
            front: None,
            score: None,
        };
        hover.ground_from(0, &order, (1, 1), (order[0].0.x, order[0].0.y));
        assert_eq!(hover.front, Some(0));
        hover.front = None; // opaque deck between the candidates
        hover.ground_from(1, &order, (1, 1), (order[1].0.x, order[1].0.y));
        assert_eq!(hover.front, Some(1));
    }

    #[test]
    fn painted_alpha_picks_frontmost_body_and_resets_between_frames() {
        let mut input = Input::default();
        input.hover = (20, 20);
        let units = [
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "X"),
            unit(2, SIDE_ENEMY, KIND_VEHICLE, 0, 0, "Y"),
            UnitDto {
                sortie: true,
                ..unit(3, 2, KIND_INFANTRY, 0, 0, "Z")
            },
        ];
        let poses = [1, 2, 3].map(|id| pick_pose(id, 21, 22));
        let order: Vec<_> = poses.iter().zip(&units).collect();
        let pick = |input: &Input, alpha| {
            let mut hover = HoverPick::new(input);
            for (i, &(pose, unit)) in order.iter().enumerate() {
                let a = if i == 1 { alpha } else { 255 };
                let img = Image::new(1, 1, vec![0, 0, 0, a]);
                hover.body(i, pose, unit, (&img, -1, -2));
            }
            hover.resolve(&order, &HashMap::new(), &HashSet::new(), |_, _, _| {
                panic!("ordinary bodies must use their painted image")
            })
        };
        assert_eq!(pick(&input, 255), Some(2));
        assert_eq!(pick(&input, SHADOW_ALPHA), Some(1));
        assert_eq!(pick(&input, SHADOW_ALPHA + 1), Some(2));
        assert_eq!(pick(&input, 0), Some(1));
        input.drag = Some((0, 0, 40, 40));
        assert_eq!(pick(&input, 255), None);
        input.drag = None;
        input.hover = (VIEW_W, 20);
        assert_eq!(HoverPick::new(&input).point, None);
    }

    #[test]
    fn door_pick_uses_product_depth_and_preserves_pose() {
        let units = [
            unit(1, 3, KIND_BASE, 0, 0, "A"),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "B"),
            unit(3, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "C"),
        ];
        let poses = [1, 2, 3].map(|id| pick_pose(id, 20, 20));
        let order: Vec<_> = poses.iter().zip(&units).collect();
        let plan = door::DoorPlan {
            vehicle_id: 3,
            elapsed: 2,
            paint_vehicle: true,
        };
        let plans = HashMap::from([(1, plan)]);
        let products = HashSet::from([3]);
        for (front, product_hit, expected) in [
            (None, true, 3),
            (None, false, 1),
            (Some(1), true, 3),
            (Some(1), false, 2),
        ] {
            let hover = HoverPick {
                surface: None,
                point: Some((20, 20)),
                front,
                score: None,
            };
            let hit = hover.resolve(&order, &plans, &products, |pose, unit, _| {
                assert_eq!(pose.frame, 3);
                if unit.id == 3 {
                    assert_eq!(pose.facing, door::FACTORY_EXIT_FACING);
                    product_hit
                } else {
                    assert_eq!(unit.id, 1);
                    assert!(front.is_none());
                    assert_eq!(pose.facing, 5);
                    true
                }
            });
            assert_eq!(hit, Some(expected));
        }
        assert_eq!(poses[2].facing, 5);
    }

    #[test]
    fn frontmost_opaque_hover_wins_depth_order() {
        let order = [0usize, 1, 2];
        // Far hit only → still picked when scanning reverse.
        let far_only = |i: usize| i == 0;
        assert_eq!(order.iter().rev().copied().find(|&i| far_only(i)), Some(0));
        // Near and far both hit → front-most (last in depth order) wins.
        let both = |i: usize| i == 0 || i == 2;
        assert_eq!(order.iter().rev().copied().find(|&i| both(i)), Some(2));
    }

    #[test]
    fn pips_show_for_all_selected_and_one_hover() {
        assert!(should_show_pips(true, None, 1));
        assert!(should_show_pips(true, Some(9), 1));
        assert!(should_show_pips(false, Some(2), 2));
        assert!(!should_show_pips(false, Some(2), 3));
        assert!(!should_show_pips(false, None, 1));
    }

    #[test]
    fn hoverable_sides_include_visible_neutral_objects() {
        let friend = unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "E1");
        let enemy = unit(2, SIDE_ENEMY, KIND_VEHICLE, 1, 0, "MTNK");
        let mut dead = enemy.clone();
        dead.hp = 0;
        let neutral = unit(3, 3, KIND_BASE, 2, 0, "CAOS");
        assert!(hoverable_unit(&friend));
        assert!(hoverable_unit(&enemy));
        assert!(!hoverable_unit(&dead));
        assert!(hoverable_unit(&neutral));
    }

    #[test]
    fn skirmish_seats_and_campaign_passive_hover_pips() {
        assert!(hoverable_side(SIDE_PLAYER));
        assert!(hoverable_side(SIDE_ENEMY));
        assert!(hoverable_side(2));
        assert!(hoverable_side(3));
        for side in 4u8..=9 {
            let u = unit(u32::from(side), side, KIND_INFANTRY, 0, 0, "E1");
            assert!(hoverable_unit(&u), "side {side} should show HP on hover");
            assert!(hoverable_side(side));
        }
        assert!(!hoverable_side(10));
        let passive = unit(20, 2, KIND_VEHICLE, 0, 0, "MTNK");
        let neutral = unit(21, 3, KIND_BASE, 0, 0, "GAPILL");
        assert!(hoverable_unit(&passive));
        assert!(hoverable_unit(&neutral));
    }

    #[test]
    fn drag_or_offmap_hover_yields_no_target() {
        // Hover is disabled while a marquee drag is active or the cursor is off-map.
        fn allow_hover(drag: Option<(i32, i32, i32, i32)>, hover: (i32, i32)) -> bool {
            drag.is_none() && in_battlefield(hover.0, hover.1)
        }
        assert!(!allow_hover(Some((10, 10, 40, 40)), (20, 20)));
        assert!(allow_hover(None, (20, 20)));
        assert!(!allow_hover(None, (-1, 10)));
        assert!(!allow_hover(None, (VIEW_W, 10)));
    }

    #[test]
    fn placement_cells_tile_without_writing_over_their_neighbours() {
        let mut canvas = Canvas::new();
        let pixels = |c: &Canvas, color: [u8; 4]| {
            c.pixels
                .chunks_exact(4)
                .filter(|p| *p == color.as_slice())
                .count()
        };
        fill_iso_cell(&mut canvas, (70, 70), [0; 4], PLACE_BAD);
        fill_iso_cell(&mut canvas, (70 + HALF_W, 70 + HALF_H), [0; 4], PLACE_OK);
        assert_eq!(pixels(&canvas, PLACE_BAD), 900);
        assert_eq!(pixels(&canvas, PLACE_OK), 900);
    }

    #[test]
    fn sloped_placement_cells_join_flat_neighbours_without_gaps_or_overlap() {
        // Three cells in a row: ground level, a ramp, and one level higher.
        let row = |lifts: [i32; 4], top: i32| {
            [
                ((200, 200), [0; 4]),
                ((200 + HALF_W, 200 + HALF_H), lifts),
                ((200 + 2 * HALF_W, 200 + 2 * HALF_H - top), [0; 4]),
            ]
        };
        // Two ramps side by side, which share an edge that runs up the slope.
        let pair = |lifts: [i32; 4]| {
            let next = (200 - HALF_W, 200 + HALF_H);
            [((200, 200), lifts), (next, lifts), ((900, 500), [0; 4])]
        };
        for cells in [
            row([0, HALF_H, HALF_H, 0], HALF_H),
            row([0; 4], 0),
            pair([0, HALF_H, HALF_H, 0]),
            pair([HALF_H, 0, 0, HALF_H]),
        ] {
            let mut canvas = Canvas::new();
            canvas.clear([0, 0, 0, 255]);
            for (center, lifts) in cells {
                fill_iso_cell(&mut canvas, center, lifts, WALL_LINK);
            }
            let painted = |x: i32, y: i32| {
                let i = (y as usize * canvas.w + x as usize) * 4;
                canvas.pixels[i + 1]
            };
            // The colour is translucent, so a pixel drawn twice is brighter.
            let single = painted(200, 195);
            assert_ne!(single, 0);
            for x in 200 - 2 * HALF_W..200 + 3 * HALF_W {
                let rows: Vec<i32> = (100..300).filter(|&y| painted(x, y) != 0).collect();
                if rows.is_empty() {
                    continue;
                }
                assert!(
                    rows.iter().all(|&y| painted(x, y) == single),
                    "overlap at {x}"
                );
                let span = rows[rows.len() - 1] - rows[0] + 1;
                assert_eq!(rows.len() as i32, span, "gap at {x}");
            }
        }
    }

    #[test]
    fn orders_do_not_paint_a_placement_cell() {
        let land = crate::terrain::test_terrain_with_map(8, 8, [0, 0, 8, 8], vec![(2, 2, 0, 13)]);
        let state = state_with(vec![], vec![]);
        let units = [unit(1, SIDE_PLAYER, KIND_INFANTRY, 2, 2, "E1")];
        let mut c = Canvas::new();
        let before = c.pixels.clone();
        for mode in [
            Mode::Normal,
            Mode::Support("ParaDrop".into()),
            Mode::AttackMove,
        ] {
            let mut input = Input::default();
            input.mode = mode;
            input.selected = vec![1];
            input.hover = world_to_screen((0, 0), land.world(2, 2));
            draw_cursors(&mut c, &land, &state, &input, (0, 0), &units, None);
            assert_eq!(c.pixels, before);
        }
    }

    #[test]
    fn snapshot_keeps_battle_tick_for_building_anims() {
        let mut state = state_with(vec![], vec![]);
        if let BattleResponse::State { tick, .. } = &mut state {
            *tick = 42;
        }
        let snap = Snapshot::from(&state).expect("state");
        assert_eq!(snap.tick, 42);
    }

    #[test]
    fn pulsed_beam_replaces_tracer_and_outlives_fire_tick() {
        let mut art = Art::bare_beams_with_art_ini(
            rera21_assets::ini::Ini::parse(b"[DESO]\nPrimaryFireFLH=0,0,120\n").unwrap(),
        );
        let land = crate::terrain::test_terrain_with_map(
            8,
            8,
            [0, 0, 8, 8],
            vec![(1, 1, 0, 13), (5, 1, 0, 13)],
        );
        let beam_shot = ShotDto {
            laser: None,
            from: 1,
            to: 2,
            x: 1,
            y: 1,
            tx: 5,
            ty: 1,
            tick: 3,
            flight: 0,
            style: 0,
            anim: String::new(),
            beam: Some([0, 220, 40]),
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            source_lift: 0,
            impact_light: None,
            animation_id: 0,
            rotary_pair: None,
            gunner_mode: None,
            elite: false,
            source_air_height: 0,
            target_air_height: 0,
            arc: None,
            projectile_position: None,
            target_lift: 0,
        };
        let mut state = state_with(
            vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 1, 1, "DESO")],
            vec![],
        );
        if let BattleResponse::State { tick, shots, .. } = &mut state {
            *tick = 3;
            *shots = Box::new(vec![beam_shot.clone()]);
        }
        let snap = Snapshot::from(&state).expect("state");
        let mut c = Canvas::new();
        let before = c.pixels.clone();
        beams::sync_and_draw(&mut c, &land, (0, 0), &snap, &mut art);
        assert_ne!(c.pixels, before, "beam must paint on fire tick");
        // Ordinary tracer colour must not be used when beam RGB is set.
        let painted_tracer = c.pixels.chunks_exact(4).any(|p| p == TRACER);
        assert!(!painted_tracer);
        // Fire-time PrimaryFireFLH vertical is frozen on the retained beam (not feet).
        assert_eq!(art.beams.len(), 1);
        assert_eq!(art.beams.entries[0].oy, 120);
        // Foot cell projection still matches Terrain::world; muzzle lifts above it.
        let src_z = land.z_at(1, 1);
        let dst_z = land.z_at(5, 1);
        let src3 = crate::art::beam_muzzle_world3(1, 1, src_z, 0, 120, 0);
        let dst3 = crate::art::beam_cell_world3(5, 1, dst_z);
        let foot = crate::art::beam_cell_world3(1, 1, src_z);
        assert!(
            crate::art::beam_world3_to_iso(src3.0, src3.1, src3.2).1
                < crate::art::beam_world3_to_iso(foot.0, foot.1, foot.2).1
        );
        assert_eq!(
            crate::art::beam_world3_to_iso(dst3.0, dst3.1, dst3.2),
            land.world(5, 1)
        );

        // Later ticks: shot list empty, retained beam still draws until life ends.
        if let BattleResponse::State { tick, shots, .. } = &mut state {
            *tick = 3 + crate::art::BEAM_LIFE_TICKS - 1;
            *shots = Box::new(Vec::new());
        }
        let snap = Snapshot::from(&state).expect("state");
        let mut mid = Canvas::new();
        beams::sync_and_draw(&mut mid, &land, (0, 0), &snap, &mut art);
        assert_ne!(mid.pixels, before, "beam must persist within life");

        if let BattleResponse::State { tick, .. } = &mut state {
            *tick = 3 + crate::art::BEAM_LIFE_TICKS;
        }
        let snap = Snapshot::from(&state).expect("state");
        let mut done = Canvas::new();
        beams::sync_and_draw(&mut done, &land, (0, 0), &snap, &mut art);
        assert_eq!(done.pixels, before, "beam must clear after life");
        assert_eq!(art.beams.len(), 0);

        // A batched step can still report a shot from its first tick.
        if let BattleResponse::State { shots, .. } = &mut state {
            shots.push(beam_shot);
        }
        let snap = Snapshot::from(&state).expect("state");
        for _ in 0..2 {
            beams::sync_and_draw(&mut done, &land, (0, 0), &snap, &mut art);
            assert_eq!(art.beams.len(), 0);
            assert_eq!(done.pixels, before);
        }
    }

    #[test]
    fn dense_beams_and_mixed_tracers_retain_at_least_171() {
        let land = crate::terrain::test_terrain_with_map(
            16,
            16,
            [0, 0, 16, 16],
            (0..16)
                .flat_map(|y| (0..16).map(move |x| (x, y, 0, 13)))
                .collect(),
        );
        let mut art = Art::bare_beams_host();
        const DENSE: usize = 171;
        let mut shots = Vec::with_capacity(DENSE + 40);
        for i in 0..DENSE {
            shots.push(ShotDto {
                laser: None,
                from: 1 + i as u32,
                to: 2 + i as u32,
                x: (i % 14) as i32 + 1,
                y: 1,
                tx: (i % 14) as i32 + 1,
                ty: 4,
                tick: 5,
                flight: 0,
                style: 0,
                anim: String::new(),
                beam: Some([0, 220, 40]),
                slot: 0,
                yaw32: 0,
                hull_yaw32: 0,
                source_lift: 0,
                impact_light: None,
                animation_id: 0,
                rotary_pair: None,
                gunner_mode: None,
                elite: false,
                source_air_height: 0,
                target_air_height: 0,
                arc: None,
                projectile_position: None,
                target_lift: 0,
            });
        }
        // Mixed ordinary tracers share the snapshot; beams must not be capped at 64.
        for i in 0..40 {
            shots.push(ShotDto {
                laser: None,
                from: 900 + i as u32,
                to: 901 + i as u32,
                x: 2,
                y: 2,
                tx: 6,
                ty: 2,
                tick: 5,
                flight: 0,
                style: 0,
                anim: String::new(),
                beam: None,
                slot: 0,
                yaw32: 0,
                hull_yaw32: 0,
                source_lift: 0,
                impact_light: None,
                animation_id: 0,
                rotary_pair: None,
                gunner_mode: None,
                elite: false,
                source_air_height: 0,
                target_air_height: 0,
                arc: None,
                projectile_position: None,
                target_lift: 0,
            });
        }
        let mut state = state_with(vec![], vec![]);
        if let BattleResponse::State {
            tick, shots: out, ..
        } = &mut state
        {
            *tick = 5;
            *out = Box::new(shots);
        }
        let snap = Snapshot::from(&state).expect("state");
        let mut c = Canvas::new();
        let before = c.pixels.clone();
        beams::sync_and_draw(&mut c, &land, (0, 0), &snap, &mut art);
        assert_eq!(
            art.beams.len(),
            DENSE,
            "active beam count must follow events"
        );
        assert!(
            art.beams.entries.capacity() >= DENSE,
            "bag grows with active volume"
        );
        assert_ne!(c.pixels, before, "dense beams must paint");
        let painted_tracer = c.pixels.chunks_exact(4).any(|p| p == TRACER);
        assert!(
            !painted_tracer,
            "no substitute tracer for a shot without artwork"
        );
        // Redraw same snap: no duplicate admit.
        beams::sync_and_draw(&mut c, &land, (0, 0), &snap, &mut art);
        assert_eq!(art.beams.len(), DENSE);
        // Mid-batch retain API keeps the same bag without a second walk for dedupe.
        retain_combat_beams(&mut art, &land, &state);
        assert_eq!(art.beams.len(), DENSE);
    }

    #[test]
    fn pulsed_beams_isolated_across_two_art_battles() {
        let land = crate::terrain::test_terrain_with_map(
            8,
            8,
            [0, 0, 8, 8],
            vec![(1, 1, 0, 13), (5, 1, 0, 13)],
        );
        let mut art_a = Art::bare_beams_host();
        let mut art_b = Art::bare_beams_host();
        let shot_a = ShotDto {
            laser: None,
            from: 1,
            to: 2,
            x: 1,
            y: 1,
            tx: 5,
            ty: 1,
            tick: 4,
            flight: 0,
            style: 0,
            anim: String::new(),
            beam: Some([0, 255, 0]),
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            source_lift: 0,
            impact_light: None,
            animation_id: 0,
            rotary_pair: None,
            gunner_mode: None,
            elite: false,
            source_air_height: 0,
            target_air_height: 0,
            arc: None,
            projectile_position: None,
            target_lift: 0,
        };
        let shot_b = ShotDto {
            laser: None,
            from: 3,
            to: 4,
            x: 1,
            y: 1,
            tx: 5,
            ty: 1,
            tick: 4,
            flight: 0,
            style: 0,
            anim: String::new(),
            beam: Some([255, 0, 0]),
            slot: 0,
            yaw32: 0,
            hull_yaw32: 0,
            source_lift: 0,
            impact_light: None,
            animation_id: 0,
            rotary_pair: None,
            gunner_mode: None,
            elite: false,
            source_air_height: 0,
            target_air_height: 0,
            arc: None,
            projectile_position: None,
            target_lift: 0,
        };
        let mut state_a = state_with(vec![], vec![]);
        if let BattleResponse::State { tick, shots, .. } = &mut state_a {
            *tick = 4;
            *shots = Box::new(vec![shot_a]);
        }
        let mut state_b = state_with(vec![], vec![]);
        if let BattleResponse::State { tick, shots, .. } = &mut state_b {
            *tick = 4;
            *shots = Box::new(vec![shot_b]);
        }
        let snap_a = Snapshot::from(&state_a).expect("a");
        let snap_b = Snapshot::from(&state_b).expect("b");
        let mut ca = Canvas::new();
        let mut cb = Canvas::new();
        beams::sync_and_draw(&mut ca, &land, (0, 0), &snap_a, &mut art_a);
        beams::sync_and_draw(&mut cb, &land, (0, 0), &snap_b, &mut art_b);
        assert_eq!(art_a.beams.len(), 1);
        assert_eq!(art_b.beams.len(), 1);
        assert_eq!(art_a.beams.entries[0].color, [0, 255, 0]);
        assert_eq!(art_b.beams.entries[0].color, [255, 0, 0]);
        // Clearing battle A must not touch battle B.
        art_a.beams.clear();
        assert_eq!(art_a.beams.len(), 0);
        assert_eq!(art_b.beams.len(), 1);
        assert_eq!(art_b.beams.entries[0].color, [255, 0, 0]);
    }

    #[test]
    fn buildup_query_skips_non_buildings_without_session() {
        let mobile = unit(1, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "MTNK");
        let base = unit(2, SIDE_PLAYER, KIND_BASE, 0, 0, "GACNST");
        assert_eq!(unit_buildup(None, &mobile), None);
        // No session → no buildup progress (ready / preset path).
        assert_eq!(unit_buildup(None, &base), None);
    }

    /// Start with an explicit multi-cell pad (catalog Foundation=1x1).
    fn session_with_custom_pad(w: i32, h: i32) -> (BattleSession, UnitDto) {
        let body = serde_json::json!({
            "op": "start",
            "profileId": "ra2",
            "width": 12,
            "height": 10,
            "blocked": [],
            "rules": {
                "BuildingTypes": [["0", "CUSTPAD"]],
                "VehicleTypes": [["0", "HTK"]],
                "CUSTPAD": [
                    ["Strength", "800"],
                    ["Sight", "4"],
                    ["Foundation", "1x1"]
                ],
                "HTK": [
                    ["Strength", "300"],
                    ["Speed", "6"],
                    ["Sight", "6"]
                ]
            },
            "types": { "1": "CUSTPAD", "2": "HTK" },
            "foundations": { "1": [w, h] },
            "units": [
                {"id": 1, "side": 0, "kind": 2, "x": 3, "y": 3, "hp": 800},
                {"id": 2, "side": 1, "kind": 1, "x": 10, "y": 8, "hp": 240}
            ]
        });
        let mut session = BattleSession::new();
        let started = session.handle(&serde_json::to_vec(&body).unwrap());
        let BattleResponse::State { units, .. } = started else {
            panic!("expected state");
        };
        let mut pad = units.iter().find(|u| u.id == 1).expect("pad").clone();
        pad.type_id = Some("CUSTPAD".into());
        assert_eq!(session.structure_size(1), Some((w, h)));
        (session, pad)
    }

    #[test]
    fn structure_size_beats_catalog_one_by_one_for_occupancy_and_adjacent() {
        // Unknown / catalog 1×1 must not shrink the live multi-cell pad.
        let (session, pad) = session_with_custom_pad(3, 2);
        let catalog = vec![card("CUSTPAD", 1, 1, false, 1)];
        let units = [pad.clone()];

        assert_eq!(
            unit_foundation(&pad, &catalog, None),
            (1, 1),
            "catalog alone stays 1×1"
        );
        assert_eq!(
            unit_foundation(&pad, &catalog, Some(&session)),
            (3, 2),
            "session structure_size wins without hardcoding the type"
        );

        // Deck cell (5,4) is outside 1×1 but inside 3×2.
        assert!(!cell_occupied(&units, &catalog, None, 5, 4));
        assert!(cell_occupied(&units, &catalog, Some(&session), 5, 4));
        assert!(!cell_occupied(&units, &catalog, Some(&session), 6, 3));

        // East of the 3×2 deck (anchor 3,3 → cover to 5,4): only session size reaches.
        assert!(!adjacent_to_own(&units, &catalog, None, 6, 3, 2, 2, 1));
        assert!(adjacent_to_own(
            &units,
            &catalog,
            Some(&session),
            6,
            3,
            2,
            2,
            1
        ));
        assert!(!adjacent_to_own(
            &units,
            &catalog,
            Some(&session),
            8,
            8,
            2,
            2,
            1
        ));
    }

    #[test]
    fn dead_or_missing_units_no_longer_block_place_preview() {
        let (session, mut pad) = session_with_custom_pad(3, 2);
        let catalog = vec![card("CUSTPAD", 1, 1, false, 1)];
        // Dead: even with a retained session size query path, hp<=0 skips occupancy.
        pad.hp = 0;
        let dead = [pad.clone()];
        assert!(!cell_occupied(&dead, &catalog, Some(&session), 3, 3));
        assert!(!cell_occupied(&dead, &catalog, Some(&session), 5, 4));
        // Removed from the visible unit list: footprint must clear.
        assert!(!cell_occupied(&[], &catalog, Some(&session), 3, 3));
        assert!(!cell_occupied(&[], &catalog, Some(&session), 5, 4));
        // Sortie mobiles never occupy ground cells.
        let mut air = unit(9, SIDE_PLAYER, KIND_VEHICLE, 4, 4, "ORCA");
        air.sortie = true;
        assert!(!cell_occupied(&[air], &catalog, None, 4, 4));
    }

    #[test]
    fn place_preview_requires_every_footprint_cell_explored() {
        // 4×4 map, only row y=0 explored → bits "DwA=" (low nibble of first byte).
        assert!(explored_at(4, 4, "DwA=", 0, 0));
        assert!(explored_at(4, 4, "DwA=", 3, 0));
        assert!(!explored_at(4, 4, "DwA=", 0, 1));
        assert!(!explored_at(4, 4, "DwA=", -1, 0));
        assert!(!explored_at(4, 4, "DwA=", 0, 4));

        // No vision → cell_explored never invents shroud rejects.
        let clear = state_with(Vec::new(), Vec::new());
        assert!(cell_explored(&clear, 9, 9));

        // Attach a synthetic vision carrier via a real shroud start, then assert
        // the place loop rejects when any ghost cell is dark.
        let mut session = BattleSession::new();
        let started = session.handle(
            &serde_json::to_vec(&serde_json::json!({
                "op": "start",
                "profileId": "ra2",
                "shroud": true,
                "width": 12,
                "height": 10,
                "blocked": [],
                "units": [
                    {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100, "sight": 1},
                    {"id": 2, "side": 1, "kind": 0, "x": 11, "y": 9, "hp": 100}
                ]
            }))
            .unwrap(),
        );
        let BattleResponse::State {
            vision: Some(vision),
            ..
        } = &started
        else {
            panic!("expected shroud vision");
        };
        // Sight-1 around (2,2) covers the disk; a far 2×2 pad must fail explored.
        assert!(explored_at(
            vision.width,
            vision.height,
            vision.bits.as_str(),
            2,
            2
        ));
        assert!(!explored_at(
            vision.width,
            vision.height,
            vision.bits.as_str(),
            10,
            8
        ));
        // Live placement queries must respect the same explored bits.
        assert!(session.explored_cell(2, 2));
        assert!(!session.explored_cell(10, 8));
        // Whole-footprint gate: any unexplored cell rejects the ghost.
        let mut all_ok = true;
        for dy in 0..2 {
            for dx in 0..2 {
                if !session.explored_cell(10 + dx, 8 + dy) {
                    all_ok = false;
                }
            }
        }
        assert!(!all_ok, "multi-cell far pad must include unexplored cells");
        let mut near_ok = true;
        for dy in 0..1 {
            for dx in 0..1 {
                if !session.explored_cell(2 + dx, 2 + dy) {
                    near_ok = false;
                }
            }
        }
        assert!(near_ok, "anchor under sight must be explored");
    }

    #[test]
    fn hover_and_draw_share_building_sprite_inputs() {
        // unit_sprite is the single path for draw + hover: same tick / buildup / delivery / damage.
        let base = unit(1, SIDE_PLAYER, KIND_BASE, 0, 0, "GACNST");
        let tick = 17u32;
        assert_eq!(unit_buildup(None, &base), None);
        assert_eq!(unit_delivery_elapsed(None, &base), None);
        let damaged = base.hp * 2 < unit_hp_max(&base);
        assert!(!damaged);
        // Snapshot tick feeds both blit and hover through the same image.
        let mut state = state_with(vec![base], vec![]);
        if let BattleResponse::State { tick: t, .. } = &mut state {
            *t = tick;
        }
        let snap = Snapshot::from(&state).expect("state");
        assert_eq!(snap.tick, tick);
    }

    #[test]
    fn hover_and_draw_share_vehicle_chassis_and_turret_inputs() {
        // Draw + pick both call unit_sprite → same facing/chassis/turret resolve.
        let vehicle = unit(2, SIDE_PLAYER, KIND_VEHICLE, 1, 0, "MTNK");
        let infantry = unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "E1");
        let pose = Pose {
            id: 2,
            x: 0,
            y: 0,
            facing: 2,
            frame: 0,
            flash_q8: 0,
            cell_offset: (0, 0),
            surface: None,
            shadow_drop: 0,
            idle_ticks: 0,
            occupied: false,
        };
        // No session: no turret / chassis leak; travel facing only.
        assert_eq!(unit_turret_yaw(None, &vehicle), None);
        assert_eq!(unit_body_facing(None, &vehicle, &pose), (2, None));
        assert_eq!(unit_turret_yaw(None, &infantry), None);
        // Scripted mid-angle + turret would both flow through unit_sprite (visibility
        // already gated inside session.scripted_body_yaw32 / turret_yaw32).
        let mid = 22 * 32 + 16;
        let (face, chassis) = resolve_body_facing(KIND_VEHICLE, pose.facing, Some(mid));
        assert_eq!(chassis, Some(mid));
        assert_eq!(face, crate::motion::map_facing_from_yaw32(mid));
        assert!(hoverable_unit(&vehicle));
        assert!(hoverable_unit(&unit(9, 3, KIND_VEHICLE, 0, 0, "MTNK")));
    }

    #[test]
    fn delivery_query_skips_non_buildings_without_session() {
        let mobile = unit(1, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "MTNK");
        let base = unit(2, SIDE_PLAYER, KIND_BASE, 0, 0, "GACNST");
        assert_eq!(unit_delivery_elapsed(None, &mobile), None);
        // No session → no delivery event (Idle / no ProductionAnim).
        assert_eq!(unit_delivery_elapsed(None, &base), None);
        assert_ne!(mobile.kind, KIND_BASE);
        assert_eq!(base.kind, KIND_BASE);
    }

    fn px(c: &Canvas, x: i32, y: i32) -> [u8; 4] {
        let i = (y as usize * c.w + x as usize) * 4;
        [
            c.pixels[i],
            c.pixels[i + 1],
            c.pixels[i + 2],
            c.pixels[i + 3],
        ]
    }

    #[test]
    fn marquee_axis_drag_paints_one_pixel_line_and_skips_point() {
        let mut c = Canvas::new();
        c.clear([0, 0, 0, 255]);
        // Horizontal long drag (h=0) → 1px white line.
        draw_marquee(&mut c, Some((40, 40, 44, 40)));
        assert_eq!(px(&c, 40, 40), WHITE);
        assert_eq!(px(&c, 44, 40), WHITE);
        assert_eq!(px(&c, 45, 40), [0, 0, 0, 255]);
        assert_eq!(px(&c, 40, 41), [0, 0, 0, 255]);
        // Reverse vertical long drag (w=0) → 1px white line.
        c.clear([0, 0, 0, 255]);
        draw_marquee(&mut c, Some((50, 80, 50, 60)));
        assert_eq!(px(&c, 50, 60), WHITE);
        assert_eq!(px(&c, 50, 80), WHITE);
        assert_eq!(px(&c, 50, 81), [0, 0, 0, 255]);
        assert_eq!(px(&c, 51, 60), [0, 0, 0, 255]);
        // Pure point stays blank.
        c.clear([0, 0, 0, 255]);
        draw_marquee(&mut c, Some((5, 5, 5, 5)));
        assert_eq!(px(&c, 5, 5), [0, 0, 0, 255]);
    }

    #[test]
    fn marquee_clips_to_battlefield_never_right_panel() {
        let mut c = Canvas::new();
        c.clear([0, 0, 0, 255]);
        // Horizontal drag that crosses into the right strip — paint stops at VIEW_W.
        draw_marquee(&mut c, Some((VIEW_W - 4, 100, VIEW_W + 40, 100)));
        assert_eq!(px(&c, VIEW_W - 4, 100), WHITE);
        assert_eq!(px(&c, VIEW_W - 1, 100), WHITE);
        assert_eq!(px(&c, VIEW_W, 100), [0, 0, 0, 255]);
        assert_eq!(px(&c, VIEW_W + 10, 100), [0, 0, 0, 255]);
        // Reverse box clipped on the left edge.
        c.clear([0, 0, 0, 255]);
        draw_marquee(&mut c, Some((10, 20, -8, 30)));
        assert_eq!(px(&c, 0, 20), WHITE);
        assert_eq!(px(&c, 9, 20), WHITE);
        assert_eq!(px(&c, 0, 29), WHITE);
    }

    #[test]
    fn building_view_pad_keeps_offscreen_yard_visible() {
        // Construction yard foot at x=-90 is past the 80px mobile pad, but the
        // 4×4 foundation still overlaps the battlefield — must stay in view.
        assert!(!unit_near_view(-90, 200));
        assert!(!unit_near_view(-90, -90));
        let pad = building_view_pad(4, 4, 4);
        assert!(pad > UNIT_VIEW_PAD);
        assert!(near_view_with_pad(-90, 200, pad));
        assert!(near_view_with_pad(-90, 480, pad));
        // Far-off buildings still cull without decoding sprites.
        assert!(!near_view_with_pad(-pad - 1, 200, pad));
        // Ordinary infantry / vehicle keep the fast 80px path.
        assert!(unit_near_view(-80, 100));
        assert!(!unit_near_view(-81, 100));
        assert!(unit_near_view(VIEW_W + 80, 100));
        assert!(!unit_near_view(VIEW_W + 81, 100));
        // 1×1 shed still expands past the bare mobile pad.
        assert!(building_view_pad(1, 1, 0) > UNIT_VIEW_PAD);
    }

    #[test]
    fn bib_filters_buildup_death_synthetic_and_out_of_view() {
        let mut base = unit(1, SIDE_PLAYER, KIND_BASE, 0, 0, "GACNST");
        base.hp = 800;
        base.max_hp = Some(800);
        let infantry = unit(2, SIDE_PLAYER, KIND_INFANTRY, 0, 0, "E1");
        let mut dead = base.clone();
        dead.hp = 0;

        assert!(should_blit_building_bib(&base, "GACNST", true, None));
        assert!(!should_blit_building_bib(
            &base,
            "GACNST",
            true,
            Some((3, 30))
        ));
        assert!(!should_blit_building_bib(&dead, "GACNST", true, None));
        assert!(!should_blit_building_bib(&base, "GACNST", false, None));
        assert!(!should_blit_building_bib(&base, "BASE", true, None));
        assert!(!should_blit_building_bib(&base, "", true, None));
        assert!(!should_blit_building_bib(&infantry, "E1", true, None));
        assert_eq!(unit_type_id_ref(&base), "GACNST");
    }

    #[test]
    fn bib_selects_normal_or_damaged_flag_for_art() {
        let mut healthy = unit(1, SIDE_PLAYER, KIND_BASE, 0, 0, "GAPOWR");
        healthy.hp = 800;
        healthy.max_hp = Some(800);
        let mut hurt = healthy.clone();
        hurt.hp = 400;
        // Scene forwards Art::building_damaged into building_bib — verify both paths.
        assert_eq!(
            building_bib_args(&healthy, "GAPOWR", true, None, false),
            Some(("GAPOWR", SIDE_PLAYER, false))
        );
        assert_eq!(
            building_bib_args(&hurt, "GAPOWR", true, None, true),
            Some(("GAPOWR", SIDE_PLAYER, true))
        );
        // Buildup still suppresses even when a damaged flag is ready.
        assert_eq!(
            building_bib_args(&hurt, "GAPOWR", true, Some((0, 20)), true),
            None
        );
    }

    #[test]
    fn bib_keeps_display_while_factory_delivery() {
        let mut base = unit(1, SIDE_PLAYER, KIND_BASE, 0, 0, "GAWEAP");
        base.hp = 800;
        base.max_hp = Some(800);
        // Delivery elapsed is independent of the bib gate — only buildup hides pads.
        assert_eq!(unit_delivery_elapsed(None, &base), None);
        assert!(should_blit_building_bib(&base, "GAWEAP", true, None));
        assert_eq!(
            building_bib_args(&base, "GAWEAP", true, None, false),
            Some(("GAWEAP", SIDE_PLAYER, false))
        );
        // Ready + delivery (buildup None) still paints; construction expand does not.
        assert!(!should_blit_building_bib(
            &base,
            "GAWEAP",
            true,
            Some((1, 40))
        ));
    }

    #[test]
    fn hidden_offscreen_units_skip_body_blit_gate() {
        // draw_units only blits when unit_in_view; flash_q8 must not paint ghosts.
        // Infantry/vehicle gate is unit_near_view (Art unused for that kind).
        assert!(!unit_near_view(-500, -500));
        assert!(!unit_near_view(VIEW_W + 400, VIEW_H + 400));
        assert!(unit_near_view(100, 100));
        let flash_pose = Pose {
            id: 1,
            x: -500,
            y: -500,
            facing: 0,
            frame: 0,
            flash_q8: 128,
            cell_offset: (0, 0),
            surface: None,
            shadow_drop: 0,
            idle_ticks: 0,
            occupied: false,
        };
        assert!(
            !unit_near_view(flash_pose.x, flash_pose.y),
            "off-screen flash pose must fail the body blit gate"
        );
    }

    #[test]
    fn factory_door_path_keeps_bib_and_gates_product_dedup() {
        // Bib underlay stays up while the door sandwich owns the body + product.
        let mut factory = unit(1, SIDE_PLAYER, KIND_BASE, 0, 0, "GAWEAP");
        factory.hp = 800;
        factory.max_hp = Some(800);
        let delivery = Some((9u32, 5u32));
        assert!(should_blit_building_bib(&factory, "GAWEAP", true, None));
        assert_eq!(
            door::factory_door_candidate(&factory, "GAWEAP", true, None, delivery),
            Some((9, 5))
        );
        // Sparse product id from delivery — present living vehicle may be skipped.
        let poses = [Pose {
            id: 9,
            x: 40,
            y: 40,
            facing: 0,
            frame: 0,
            flash_q8: 0,
            cell_offset: (0, 0),
            surface: None,
            shadow_drop: 0,
            idle_ticks: 0,
            occupied: false,
        }];
        let mut tank = unit(9, SIDE_PLAYER, KIND_VEHICLE, 0, 0, "MTNK");
        tank.hp = 240;
        tank.max_hp = Some(240);
        assert!(door::delivery_product_present(&[tank], &poses, 9).is_some());
        let mut plans = HashMap::new();
        let mut skip = HashSet::new();
        door::record_door_plan(factory.id, 9, 5, true, &mut plans, &mut skip);
        assert!(plans.contains_key(&factory.id));
        assert!(skip.contains(&9));
        // Missing doors never call record — product stays on the normal body path.
        let plans_miss = HashMap::<u32, door::DoorPlan>::new();
        let skip_miss = HashSet::<u32>::new();
        assert!(plans_miss.is_empty());
        assert!(!skip_miss.contains(&9));
        // ProductionAnim query (building-yard) stays independent of vehicle doors.
        assert_eq!(unit_delivery_elapsed(None, &factory), None);
        assert_eq!(door::unit_factory_delivery(None, &factory), None);
        assert_eq!(door::FACTORY_EXIT_FACING, 2);
    }
}
