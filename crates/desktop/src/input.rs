//! Native battlefield selection and order issuance for rera21-desktop.
//!
//! Live play uses [`Input::release`] with a read-only [`BattleSession`] and
//! [`Terrain`]: building picks prefer `structure_size`, and select / box / orders
//! gate on playable feet. Left-click selects own units; drag past [`DRAG_PX`]
//! records a hollow marquee (drawn elsewhere). Slight pointer jitter under that
//! threshold stays a click so rapid ground re-orders are not swallowed. With a
//! live selection, a click on an already-selected body prefers the ground /
//! combat order at that pixel (near-body move) instead of re-selecting; Shift,
//! board, garrison, and sole double-select deploy / unload keep their classic
//! paths. Box-select takes own controllable objects (vision-filtered unit list
//! order unchanged): a sole building hit stays selectable; multi-hit drops base
//! buildings. Empty marquee keeps the prior selection (no deselect / no move).
//! Shift marquee appends as a union (no toggle-off). Right-click clears mode or
//! selection without issuing move. KeyA enters [`Mode::AttackMove`] when own
//! mobile troops are selected (ground left-click issues; right-click cancels).
//! Control groups: `Ctrl+Digit0..9` store, `Digit0..9` recall, `Shift+Digit`
//! append+dedupe; `KeyT` selects same `type_id` among controllable friendlies.
//! Ground / enemy orders, MCV double-select deploy, engineer capture, garrison,
//! board, and Ctrl+Shift attack-move follow the classic desktop path.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use crate::motion::Pose;
use crate::terrain::Terrain;
use rera21_match::battle::{BattleResponse, BattleSession, Card, CargoDto, Request, UnitDto};

/// Marquee threshold in screen pixels — above classic 3px so click jitter
/// does not turn rapid destination changes into empty box-selects.
const DRAG_PX: i32 = 6;
/// Vehicle (and non-infantry mobile) foot-centred marquee half-extents.
const BOX_HALF_W: i32 = 18;
const BOX_HALF_H: i32 = 12;
/// Infantry body AABB relative to foot: width 16, from foot−26 to foot+2.
const INF_BOX_HALF_W: i32 = 8;
const INF_BOX_UP: i32 = 26;
const INF_BOX_DOWN: i32 = 2;
/// Screen-radius pick for living infantry / vehicles only — never buildings.
const UNIT_HIT: i32 = 28;
/// Flat isometric cell half-extents (matches terrain / scene diamonds).
const HALF_W: i32 = 30;
const HALF_H: i32 = 15;

const KIND_INFANTRY: u8 = 0;
const KIND_VEHICLE: u8 = 1;
const KIND_BASE: u8 = 2;
const SIDE_PLAYER: u8 = 0;
const SIDE_ENEMY: u8 = 1;
const SIDE_NEUTRAL: u8 = 3;
/// Desktop skirmish seats map to sides 0, 1, 4..=9.
const SKIRMISH_SIDE_SLOTS: usize = 10;

/// Interaction mode for place / repair / sell / attack-move / support targeting.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Normal,
    Repair,
    Sell,
    Place(String),
    /// Independent support targeting; holds `SupportView.key` as-is (set once on arm).
    Support(String),
    AttackMove,
}

/// Once-per-match player-relative seat table (hostile / allied by raw side).
#[derive(Clone, Debug, Default)]
struct SkirmishTable {
    hostile: [bool; SKIRMISH_SIDE_SLOTS],
    allied: [bool; SKIRMISH_SIDE_SLOTS],
}

/// Marquee preview and final intent are separate. A quick small excursion over
/// empty ground can still be a click. A larger excursion commits to selection,
/// even if the pointer subsequently doubles back.
#[derive(Debug)]
struct FieldPress {
    origin: (i32, i32),
    started: Instant,
    peak_sq: i32,
}

const QUICK_PRESS: Duration = Duration::from_millis(180);

impl FieldPress {
    fn distance_sq(&self, x: i32, y: i32) -> i32 {
        let dx = x - self.origin.0;
        let dy = y - self.origin.1;
        dx * dx + dy * dy
    }

    fn quick_click(&self, x: i32, y: i32) -> bool {
        // A projected cell is twice as wide as it is tall. Measure drift
        // along each axis in cell units, without relaxing vertical drags.
        let dx = x - self.origin.0;
        let dy = y - self.origin.1;
        self.peak_sq <= HALF_W * HALF_W
            && dx.abs() <= HALF_W
            && dy.abs() <= HALF_H
            && dx * dx * HALF_H * HALF_H + dy * dy * HALF_W * HALF_W
                <= HALF_W * HALF_W * HALF_H * HALF_H
            && self.started.elapsed() <= QUICK_PRESS
    }
}

/// Pointer / selection state consumed by scene and HUD.
#[derive(Default, Debug)]
pub struct Input {
    pub selected: Vec<u32>,
    /// Ten control-group slots (`Digit0`..`Digit9`); ids pruned on use.
    pub groups: [Vec<u32>; 10],
    /// Active marquee as two screen endpoints once drag exceeds [`DRAG_PX`].
    pub drag: Option<(i32, i32, i32, i32)>,
    pub hover: (i32, i32),
    pub mode: Mode,
    press: Option<FieldPress>,
    /// Last sole-selected id for MCV double-select deploy.
    last_select: Option<u32>,
    /// Skirmish friend/foe by side; `None` keeps legacy enemy=1.
    skirmish: Option<SkirmishTable>,
}

impl Input {
    /// Record per-side friend/foe once at skirmish start from seat rows.
    ///
    /// Active seats: row 0 always, other rows with `cpu > 0`. Same non-zero
    /// team as the player is allied (not selectable / not ordered through);
    /// other combatants are hostile. Absent call keeps legacy enemy side 1.
    pub fn set_skirmish(&mut self, setup: &crate::config::Setup) {
        let mut present = [false; SKIRMISH_SIDE_SLOTS];
        let mut team = [0u8; SKIRMISH_SIDE_SLOTS];
        for (row, seat) in setup.rows.iter().enumerate() {
            if row > 0 && seat.cpu == 0 {
                continue;
            }
            let side = seat_side_for_row(row) as usize;
            if side >= SKIRMISH_SIDE_SLOTS {
                continue;
            }
            present[side] = true;
            team[side] = seat.team;
        }
        let player_team = team[SIDE_PLAYER as usize];
        let mut table = SkirmishTable::default();
        for side in 1..SKIRMISH_SIDE_SLOTS {
            if !present[side] {
                continue;
            }
            let t = team[side];
            if player_team != 0 && t == player_team {
                table.allied[side] = true;
            } else {
                table.hostile[side] = true;
            }
        }
        self.skirmish = Some(table);
    }

    /// Left-button press on the battlefield.
    pub fn down(&mut self, x: i32, y: i32) {
        self.hover = (x, y);
        self.press = Some(FieldPress {
            origin: (x, y),
            started: Instant::now(),
            peak_sq: 0,
        });
        self.drag = None;
    }

    /// Pointer move: updates hover and opens the marquee after [`DRAG_PX`].
    pub fn motion(&mut self, x: i32, y: i32) {
        self.hover = (x, y);
        let Some(press) = self.press.as_mut() else {
            return;
        };
        let dist = press.distance_sq(x, y);
        press.peak_sq = press.peak_sq.max(dist);
        let (x0, y0) = press.origin;
        self.drag = (dist >= DRAG_PX * DRAG_PX).then_some((x0, y0, x, y));
    }

    /// Normal clicks pick the body and its ground cell at the same position.
    /// Armed tools (placement, support, etc.) confirm at the release position.
    pub(crate) fn click_position(&self, x: i32, y: i32) -> (i32, i32) {
        match (&self.mode, &self.press) {
            (Mode::Normal, Some(press)) => press.origin,
            _ => (x, y),
        }
    }

    pub(crate) fn crossed_drag_threshold(&self, x: i32, y: i32) -> bool {
        self.press.as_ref().is_some_and(|p| {
            p.peak_sq.max(p.distance_sq(x, y)) >= DRAG_PX * DRAG_PX
        })
    }

    /// Right-button: exit place/repair/sell/support/attack-move, else clear selection.
    /// Never issues a ground move.
    pub fn cancel(&mut self) {
        self.press = None;
        self.drag = None;
        if self.mode != Mode::Normal {
            self.mode = Mode::Normal;
            return;
        }
        self.selected.clear();
        self.last_select = None;
    }

    /// Battlefield left release with live structure footprints and playable feet.
    ///
    /// Living kind-2 hits prefer [`BattleSession::structure_size`]; unknown sizes
    /// keep the catalog / type-table path. Select, box-select, attack, and capture
    /// gate on the target's map feet via [`Terrain::in_playable`] (roof clicks on
    /// an in-playable foundation still resolve).
    #[allow(clippy::too_many_arguments)] // fixed battlefield release signature
    pub fn release(
        &mut self,
        x: i32,
        y: i32,
        shift: bool,
        ctrl: bool,
        state: &BattleResponse,
        poses: &[Pose],
        cell: Option<(i32, i32)>,
        session: &BattleSession,
        land: &Terrain,
    ) -> Option<Request> {
        self.finish(
            x,
            y,
            shift,
            ctrl,
            state,
            poses,
            cell,
            Some(session),
            Some(land),
            #[cfg(test)]
            None,
        )
    }

    /// Test-only release without session footprints or playable gating.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)] // mirrors historical battlefield signature
    pub fn up(
        &mut self,
        x: i32,
        y: i32,
        shift: bool,
        ctrl: bool,
        state: &BattleResponse,
        poses: &[Pose],
        cell: Option<(i32, i32)>,
    ) -> Option<Request> {
        self.finish(x, y, shift, ctrl, state, poses, cell, None, None, None)
    }

    /// Test helper: optional session size + explicit feet predicate (no Terrain load).
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    fn release_gated(
        &mut self,
        x: i32,
        y: i32,
        shift: bool,
        ctrl: bool,
        state: &BattleResponse,
        poses: &[Pose],
        cell: Option<(i32, i32)>,
        session: Option<&BattleSession>,
        feet_ok: &dyn Fn(i32, i32) -> bool,
    ) -> Option<Request> {
        self.finish(
            x,
            y,
            shift,
            ctrl,
            state,
            poses,
            cell,
            session,
            None,
            Some(feet_ok),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finish(
        &mut self,
        x: i32,
        y: i32,
        shift: bool,
        ctrl: bool,
        state: &BattleResponse,
        poses: &[Pose],
        cell: Option<(i32, i32)>,
        session: Option<&BattleSession>,
        land: Option<&Terrain>,
        #[cfg(test)] feet_gate: Option<&dyn Fn(i32, i32) -> bool>,
    ) -> Option<Request> {
        self.hover = (x, y);
        let press = self.press.take();
        self.drag = None;

        let BattleResponse::State {
            units,
            cargo,
            deployed,
            catalog,
            ..
        } = state
        else {
            return None;
        };
        let world = WorldView {
            units,
            poses,
            cargo: cargo.as_deref(),
            deployed: deployed.as_deref(),
            catalog: catalog.as_slice(),
            session,
            land,
            #[cfg(test)]
            feet_gate,
        };

        // Mode targeting consumes the click (no select / move).
        match &self.mode {
            Mode::Place(type_id) => {
                if let Some(pointer) = cell {
                    let (x, y) = crate::placement::place_spec(state, type_id).origin(pointer);
                    return Some(Request::Place {
                        x,
                        y,
                        type_id: Some(type_id.clone()),
                    });
                }
                return None;
            }
            Mode::Support(key) => {
                // One Support request per confirming playable-cell click; key is the armed value.
                let key = key.clone();
                if let Some((cx, cy)) = cell {
                    return Some(Request::Support { key, x: cx, y: cy });
                }
                return None;
            }
            Mode::Repair => {
                if let Some(u) = hit_unit(x, y, |s| s == SIDE_PLAYER, &world, Some(KIND_BASE)) {
                    return Some(Request::Repair { id: u.id });
                }
                return None;
            }
            Mode::Sell => {
                if let Some(u) = hit_unit(x, y, |s| s == SIDE_PLAYER, &world, Some(KIND_BASE)) {
                    return Some(Request::Sell { id: u.id });
                }
                return None;
            }
            Mode::AttackMove => {
                self.prune_selection(world.units, world.cargo);
                if self.selected.is_empty() {
                    return None;
                }
                let ids = self.selected.clone();
                if let Some(enemy) = hit_unit(x, y, |s| self.is_hostile(s), &world, None) {
                    return Some(Request::AttackMove {
                        ids,
                        x: enemy.x,
                        y: enemy.y,
                    });
                }
                // Allied body must not fall through to ground attack-move.
                if hit_unit(x, y, |s| self.is_skirmish_ally(s), &world, None).is_some() {
                    return None;
                }
                if let Some((cx, cy)) = cell {
                    return Some(Request::AttackMove { ids, x: cx, y: cy });
                }
                return None;
            }
            Mode::Normal => {}
        }

        let (px, py) = press.as_ref().map_or((x, y), |p| p.origin);
        if let Some(press) = press {
            let end_sq = press.distance_sq(x, y);
            if press.peak_sq.max(end_sq) >= DRAG_PX * DRAG_PX {
                // Keep genuine tight selections, including Shift-add. A folded
                // marquee has no area; a wide or slow drag still consumes it.
                let quick_order = !shift && !ctrl && !self.selected.is_empty()
                    && press.quick_click(x, y);
                if end_sq >= DRAG_PX * DRAG_PX
                    && self.box_select((px, py), (x, y), shift, quick_order, &world)
                {
                    return None;
                }
                if !quick_order {
                    return None;
                }
            }
        }

        let intent = self.handle_click(px, py, shift, ctrl, &world, cell);
        if intent.is_some() {
            // An intervening order ends a double-select gesture.
            self.last_select = None;
        }
        intent
    }

    /// Hotkeys: winit `KeyCode` Debug names, plus chord literals
    /// (`"Ctrl+Digit1"`, `"Shift+Digit1"`, `"Digit1"`, `"KeyT"`).
    pub fn key(&mut self, key: &str, state: &BattleResponse) -> Option<Request> {
        let BattleResponse::State {
            units,
            cargo,
            deployed,
            ..
        } = state
        else {
            return None;
        };
        self.prune_selection(units, cargo.as_deref());
        if let Some(slot) = control_group_slot(key) {
            match slot.op {
                GroupOp::Assign => self.assign_group(slot.index),
                GroupOp::Recall => self.recall_group(slot.index, false),
                GroupOp::Append => self.recall_group(slot.index, true),
            }
            return None;
        }
        match key {
            "KeyS" => {
                if self.selected.is_empty() {
                    return None;
                }
                Some(Request::Stop {
                    ids: self.selected.clone(),
                })
            }
            "KeyG" => {
                if self.selected.is_empty() {
                    return None;
                }
                Some(Request::Guard {
                    ids: self.selected.clone(),
                })
            }
            "KeyX" => {
                if self.selected.is_empty() {
                    return None;
                }
                Some(Request::Scatter {
                    ids: self.selected.clone(),
                })
            }
            "KeyD" => self.issue_deploy_or_unload(units, cargo.as_deref(), deployed.as_deref()),
            "KeyA" => {
                // Enter attack-move targeting when own mobile troops are selected.
                if self.selection_has_mobile(units) {
                    self.mode = Mode::AttackMove;
                }
                None
            }
            "KeyT" => {
                self.select_same_type(units, cargo.as_deref());
                None
            }
            "Escape" => {
                if self.mode != Mode::Normal {
                    self.mode = Mode::Normal;
                } else {
                    self.selected.clear();
                    self.last_select = None;
                }
                None
            }
            _ => None,
        }
    }

    fn handle_click(
        &mut self,
        px: i32,
        py: i32,
        shift: bool,
        ctrl: bool,
        world: &WorldView<'_>,
        cell: Option<(i32, i32)>,
    ) -> Option<Request> {
        self.prune_selection(world.units, world.cargo);

        if !shift && !ctrl && !self.selected.is_empty() {
            if let Some(session) = world.session {
                if let Some(target) = hit_unit(px, py, |_| true, world, None) {
                    // An approximate ground hit must not deploy a soldier when
                    // clicking a nearby empty cell. Sprite hits handle that case.
                    if target.kind == KIND_BASE || !self.selected.contains(&target.id) {
                        if let Some(order) = session.contextual_order(&self.selected, target.id) {
                            return Some(order);
                        }
                    }
                }
            }
        }
        if let Some(mine) = hit_unit(px, py, |s| s == SIDE_PLAYER, world, None) {
            // After board: own shelter garrison when session admission passes.
            if !shift && !self.selected.is_empty() {
                if let Some(session) = world.session {
                    if session.can_garrison(&self.selected, mine.id) {
                        return Some(Request::Garrison {
                            ids: self.selected.clone(),
                            target: mine.id,
                        });
                    }
                }
            }
            // Already-selected body: prefer ground / combat order so the large
            // unit pick radius does not swallow near-body destination clicks.
            // Shift toggle and sole double-select deploy / unload stay classic.
            if !shift && self.selected.contains(&mine.id) {
                if let Some(req) =
                    self.try_double_select_special(&mine, world.cargo, world.deployed)
                {
                    return Some(req);
                }
                if let Some(req) = self.issue_command_at(px, py, false, world, cell) {
                    return Some(req);
                }
                // No orderable cell: keep the full selection (do not collapse).
                return None;
            }
            return self.click_select(mine, shift, world.cargo, world.deployed);
        }

        // Skirmish allies are not selectable and must not pass through to move/attack.
        if hit_unit(px, py, |s| self.is_skirmish_ally(s), world, None).is_some() {
            return None;
        }

        // TODO(compat): other-owner single-select inspect not ported — do not open
        // command paths for foreign-only view selection here.
        // TODO(compat): Ctrl force-fire / force-attack not fully ported; keep the
        // existing Ctrl+Shift attack-move chord only.

        if !self.selected.is_empty() {
            let attack_move = ctrl && shift;
            return self.issue_command_at(px, py, attack_move, world, cell);
        }

        self.click_select_empty(shift);
        None
    }

    /// Sole double-select deploy / unload when the same id is clicked again.
    fn try_double_select_special(
        &mut self,
        unit: &UnitDto,
        cargo: Option<&[CargoDto]>,
        deployed: Option<&[u32]>,
    ) -> Option<Request> {
        if self.selected.len() != 1
            || self.selected[0] != unit.id
            || self.last_select != Some(unit.id)
        {
            return None;
        }
        if carrier_has_cargo(cargo, unit.id) {
            self.last_select = None;
            return Some(Request::Unload { id: unit.id });
        }
        if is_mcv(unit) || is_brace_capable(unit, deployed) {
            self.last_select = None;
            return Some(Request::Deploy { id: unit.id });
        }
        None
    }

    fn click_select(
        &mut self,
        unit: UnitDto,
        shift: bool,
        cargo: Option<&[CargoDto]>,
        deployed: Option<&[u32]>,
    ) -> Option<Request> {
        if unit_is_passenger(cargo, unit.id) || unit.sortie || unit.hp <= 0 {
            return None;
        }
        // Double-select sole MCV / deployable → deploy or unload.
        if !shift {
            if let Some(req) = self.try_double_select_special(&unit, cargo, deployed) {
                return Some(req);
            }
        }

        if !shift {
            self.selected.clear();
        }
        if shift && self.selected.contains(&unit.id) {
            self.selected.retain(|id| *id != unit.id);
            self.last_select = None;
        } else if !self.selected.contains(&unit.id) {
            self.selected.push(unit.id);
            self.last_select = Some(unit.id);
        } else {
            self.last_select = Some(unit.id);
        }
        None
    }

    fn click_select_empty(&mut self, shift: bool) {
        if !shift {
            self.selected.clear();
            self.last_select = None;
        }
    }

    fn box_select(
        &mut self,
        (x0, y0): (i32, i32),
        (x1, y1): (i32, i32),
        additive: bool,
        quick_order: bool,
        world: &WorldView<'_>,
    ) -> bool {
        let (min_x, max_x) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
        let (min_y, max_y) = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
        let box_r = Rect {
            x: min_x,
            y: min_y,
            w: max_x - min_x,
            h: max_y - min_y,
        };
        // Own controllable only; `units` already carries fog/vision filtering.
        // Direct UnitDto checks + one passenger set (no per-unit units.iter().any).
        let passengers = passenger_id_set(world.cargo);
        let mut hits: Vec<(u32, u8)> = Vec::new();
        for unit in world.units {
            if !unit_dto_controllable(unit, passengers.as_ref()) {
                continue;
            }
            if !feet_playable(unit, world) {
                continue;
            }
            let Some(pose) = pose_by_id(world.poses, unit.id) else {
                continue;
            };
            let bounds = match unit.kind {
                KIND_INFANTRY | KIND_VEHICLE => mobile_box_bounds(pose, unit.kind),
                KIND_BASE => {
                    let (fw, fh) = foundation_size(unit, world.catalog, world.session);
                    building_box_bounds(pose, fw, fh)
                }
                _ => continue,
            };
            if rects_overlap(box_r, bounds) {
                hits.push((unit.id, unit.kind));
            }
        }
        // Sole candidate may be a building; multi-hit drops base buildings.
        if hits.len() > 1 {
            hits.retain(|(_, kind)| *kind != KIND_BASE);
        }
        // A small flick over the issuing squad should not collapse it to
        // whoever happened to be crossing the destination during mouse-up.
        if hits.is_empty()
            || (quick_order && hits.iter().all(|(id, _)| self.selected.contains(id)))
        {
            return false;
        }
        self.last_select = None;
        if !additive {
            // Replace: collect hit order directly (no Vec.contains).
            self.selected.clear();
            self.selected.extend(hits.into_iter().map(|(id, _)| id));
        } else {
            // Shift marquee: one prior-selected set; append ∪ dedupe in hit order.
            let prior: HashSet<u32> = self.selected.iter().copied().collect();
            for (id, _) in hits {
                if !prior.contains(&id) {
                    self.selected.push(id);
                }
            }
        }
        true
    }

    fn issue_command_at(
        &mut self,
        px: i32,
        py: i32,
        attack_move: bool,
        world: &WorldView<'_>,
        cell: Option<(i32, i32)>,
    ) -> Option<Request> {
        let ids = self.selected.clone();
        if let Some(enemy) = hit_unit(px, py, |s| self.is_hostile(s), world, None) {
            if attack_move {
                return Some(Request::AttackMove {
                    ids,
                    x: enemy.x,
                    y: enemy.y,
                });
            }
            if enemy.kind == KIND_BASE {
                if let Some(eng) = world.session.is_none().then(|| first_selected_engineer(&ids, world.units)).flatten() {
                    return Some(Request::Capture {
                        id: eng,
                        target: enemy.id,
                    });
                }
            }
            return Some(Request::Attack {
                ids,
                target: enemy.id,
            });
        }
        if !attack_move {
            // After friendly board: garrison neutral/own shelters when admission passes.
            // Before engineer capture so shelters are not mis-issued as Capture.
            if let Some(session) = world.session {
                if let Some(shelter) = hit_unit(
                    px,
                    py,
                    |s| s == SIDE_NEUTRAL || s == SIDE_PLAYER,
                    world,
                    Some(KIND_BASE),
                ) {
                    if session.can_garrison(&ids, shelter.id) {
                        return Some(Request::Garrison {
                            ids,
                            target: shelter.id,
                        });
                    }
                }
            }
            // Engineer → neutral capturable site (kind 2, side 3).
            if let Some(eng) = world.session.is_none().then(|| first_selected_engineer(&ids, world.units)).flatten() {
                if let Some(site) = hit_unit(px, py, |s| s == SIDE_NEUTRAL, world, Some(KIND_BASE))
                {
                    return Some(Request::Capture {
                        id: eng,
                        target: site.id,
                    });
                }
            }
        }
        let (cx, cy) = cell?;
        if attack_move {
            Some(Request::AttackMove { ids, x: cx, y: cy })
        } else {
            Some(Request::Move { ids, x: cx, y: cy })
        }
    }

    /// Legacy: only side 1. Skirmish: O(1) seat table.
    pub(crate) fn is_hostile(&self, side: u8) -> bool {
        match &self.skirmish {
            Some(table) => {
                let i = side as usize;
                i < SKIRMISH_SIDE_SLOTS && table.hostile[i]
            }
            None => side == SIDE_ENEMY,
        }
    }

    /// Configured skirmish teammate (other owner). Legacy never blocks.
    fn is_skirmish_ally(&self, side: u8) -> bool {
        match &self.skirmish {
            Some(table) => {
                let i = side as usize;
                i < SKIRMISH_SIDE_SLOTS && table.allied[i]
            }
            None => false,
        }
    }

    fn issue_deploy_or_unload(
        &mut self,
        units: &[UnitDto],
        cargo: Option<&[CargoDto]>,
        deployed: Option<&[u32]>,
    ) -> Option<Request> {
        if self.selected.is_empty() {
            return None;
        }
        // Prefer unload when the sole selection is a loaded carrier.
        if self.selected.len() == 1 {
            let id = self.selected[0];
            if carrier_has_cargo(cargo, id) {
                return Some(Request::Unload { id });
            }
            if let Some(unit) = units.iter().find(|u| u.id == id) {
                if is_mcv(unit) || is_brace_capable(unit, deployed) {
                    return Some(Request::Deploy { id });
                }
            }
            return Some(Request::Deploy { id });
        }
        // Multi-select: one DeploySelected; match filters by live orderable state.
        // Do not guess unit names here — keep stable selection order as-is.
        Some(Request::DeploySelected {
            ids: self.selected.clone(),
        })
    }

    /// After a successful State: drop dead / missing / boarded / uncontrollable
    /// ids from the live selection only. Control groups stay untouched.
    ///
    /// No-op when nothing is selected (no retain / no extra allocation). Only
    /// clears [`Self::last_select`] when the retained set actually changes.
    pub fn sync_live_selection(&mut self, units: &[UnitDto], cargo: Option<&[CargoDto]>) {
        if self.selected.is_empty() {
            return;
        }
        let mut changed = false;
        self.selected.retain(|&id| {
            let keep = unit_is_controllable(units, cargo, id);
            if !keep {
                changed = true;
            }
            keep
        });
        if !changed {
            return;
        }
        if self
            .last_select
            .is_some_and(|id| !self.selected.contains(&id))
        {
            self.last_select = None;
        }
    }

    fn prune_selection(&mut self, units: &[UnitDto], cargo: Option<&[CargoDto]>) {
        self.selected
            .retain(|id| unit_is_controllable(units, cargo, *id));
        for group in &mut self.groups {
            group.retain(|id| unit_is_controllable(units, cargo, *id));
        }
    }

    fn assign_group(&mut self, slot: usize) {
        if let Some(group) = self.groups.get_mut(slot) {
            group.clone_from(&self.selected);
        }
    }

    fn recall_group(&mut self, slot: usize, append: bool) {
        let Some(group) = self.groups.get(slot).cloned() else {
            return;
        };
        if !append {
            self.selected.clear();
            self.last_select = None;
        }
        for id in group {
            if !self.selected.contains(&id) {
                self.selected.push(id);
            }
        }
        self.last_select = self.selected.last().copied();
    }

    /// Replace selection with all controllable friendlies matching selected types.
    fn select_same_type(&mut self, units: &[UnitDto], cargo: Option<&[CargoDto]>) {
        if self.selected.is_empty() {
            return;
        }
        let mut types = Vec::new();
        for &id in &self.selected {
            let Some(unit) = units.iter().find(|u| u.id == id) else {
                continue;
            };
            let tid = unit_type_key(unit);
            if tid.is_empty() || types.contains(&tid) {
                continue;
            }
            types.push(tid);
        }
        if types.is_empty() {
            return;
        }
        self.selected.clear();
        self.last_select = None;
        for unit in units {
            if !unit_is_controllable(units, cargo, unit.id) {
                continue;
            }
            let tid = unit_type_key(unit);
            if tid.is_empty() || !types.contains(&tid) {
                continue;
            }
            self.selected.push(unit.id);
        }
        self.last_select = self.selected.last().copied();
    }

    /// True when selection includes at least one living own infantry / vehicle.
    fn selection_has_mobile(&self, units: &[UnitDto]) -> bool {
        self.selected.iter().any(|&id| {
            units.iter().any(|u| {
                u.id == id
                    && u.side == SIDE_PLAYER
                    && u.hp > 0
                    && (u.kind == KIND_INFANTRY || u.kind == KIND_VEHICLE)
            })
        })
    }
}

#[derive(Clone, Copy)]
struct GroupSlot {
    op: GroupOp,
    index: usize,
}

#[derive(Clone, Copy)]
enum GroupOp {
    Assign,
    Recall,
    Append,
}

fn control_group_slot(key: &str) -> Option<GroupSlot> {
    if let Some(rest) = key.strip_prefix("Ctrl+") {
        return digit_index(rest).map(|index| GroupSlot {
            op: GroupOp::Assign,
            index,
        });
    }
    if let Some(rest) = key.strip_prefix("Shift+") {
        return digit_index(rest).map(|index| GroupSlot {
            op: GroupOp::Append,
            index,
        });
    }
    digit_index(key).map(|index| GroupSlot {
        op: GroupOp::Recall,
        index,
    })
}

fn digit_index(key: &str) -> Option<usize> {
    let n = key.strip_prefix("Digit")?.parse::<usize>().ok()?;
    (n <= 9).then_some(n)
}

fn unit_type_key(unit: &UnitDto) -> String {
    unit.type_id
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase()
}

/// Units are id-ascending; binary search, not a linear scan per selected id.
fn unit_by_sorted_id(units: &[UnitDto], id: u32) -> Option<&UnitDto> {
    let i = units.binary_search_by_key(&id, |u| u.id).ok()?;
    Some(&units[i])
}

fn unit_is_controllable(units: &[UnitDto], cargo: Option<&[CargoDto]>, id: u32) -> bool {
    let Some(u) = unit_by_sorted_id(units, id) else {
        return false;
    };
    u.side == SIDE_PLAYER && u.hp > 0 && !u.sortie && !unit_is_passenger(cargo, id)
}

/// Controllable check on a shared unit row (box-select hot path).
fn unit_dto_controllable(unit: &UnitDto, passengers: Option<&HashSet<u32>>) -> bool {
    unit.side == SIDE_PLAYER
        && unit.hp > 0
        && !unit.sortie
        && !passengers.is_some_and(|set| set.contains(&unit.id))
}

/// One-shot passenger id set when cargo is non-empty; `None` skips membership tests.
fn passenger_id_set(cargo: Option<&[CargoDto]>) -> Option<HashSet<u32>> {
    let entries = cargo?;
    if entries.is_empty() {
        return None;
    }
    let mut set = HashSet::new();
    for entry in entries {
        set.extend(entry.passengers.iter().copied());
    }
    if set.is_empty() { None } else { Some(set) }
}

/// Battle slices shared by selection and order helpers.
struct WorldView<'a> {
    units: &'a [UnitDto],
    poses: &'a [Pose],
    cargo: Option<&'a [CargoDto]>,
    deployed: Option<&'a [u32]>,
    catalog: &'a [Card],
    session: Option<&'a BattleSession>,
    land: Option<&'a Terrain>,
    /// Test-only feet gate; when set, overrides [`Terrain::in_playable`].
    #[cfg(test)]
    feet_gate: Option<&'a dyn Fn(i32, i32) -> bool>,
}

/// Select / box / hostile pick: require map feet inside playable when land is bound.
fn feet_playable(unit: &UnitDto, world: &WorldView<'_>) -> bool {
    #[cfg(test)]
    if let Some(gate) = world.feet_gate {
        return gate(unit.x, unit.y);
    }
    match world.land {
        Some(land) => land.in_playable(unit.x, unit.y),
        None => true,
    }
}

#[derive(Clone, Copy)]
struct Rect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

fn rects_overlap(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.w && a.x + a.w > b.x && a.y < b.y + b.h && a.y + a.h > b.y
}

/// Lookup in id-ascending [`Motion::poses`] (dead ids omitted; sparse ok).
fn pose_by_id(poses: &[Pose], id: u32) -> Option<&Pose> {
    let i = poses.binary_search_by_key(&id, |p| p.id).ok()?;
    Some(&poses[i])
}

/// Marquee AABB for one mobile: infantry uses visible body, vehicles stay foot-centred.
fn mobile_box_bounds(pose: &Pose, kind: u8) -> Rect {
    if kind == KIND_INFANTRY {
        Rect {
            x: pose.x - INF_BOX_HALF_W,
            y: pose.y - INF_BOX_UP,
            w: INF_BOX_HALF_W * 2,
            h: INF_BOX_UP + INF_BOX_DOWN,
        }
    } else {
        Rect {
            x: pose.x - BOX_HALF_W,
            y: pose.y - BOX_HALF_H,
            w: BOX_HALF_W * 2,
            h: BOX_HALF_H * 2,
        }
    }
}

/// Marquee AABB covering the isometric building hit volume (foundation + roof).
fn building_box_bounds(pose: &Pose, fw: i32, fh: i32) -> Rect {
    let fw = fw.max(1);
    let fh = fh.max(1);
    let (cx, cy) = building_art_center(pose, fw, fh);
    let hw = (fw + fh) * HALF_W / 2;
    let hh = (fw + fh) * HALF_H / 2;
    let roof = HALF_H;
    Rect {
        x: cx - hw,
        y: cy - hh - roof,
        w: hw * 2,
        h: hh * 2 + roof,
    }
}

/// Setup row → raw owner side (0, 1, then 4..=9). Matches desktop seat contract.
fn seat_side_for_row(row: usize) -> u8 {
    match row {
        0 => 0,
        1 => 1,
        2..=7 => (row as u8).saturating_add(2),
        _ => 0,
    }
}

/// Pick a living unit under the cursor whose side passes `side_ok` (one scan).
///
/// Mobile troops use a radius-[`UNIT_HIT`] circle. Buildings never use that
/// circle: foundation prefers [`BattleSession::structure_size`], else catalog
/// [`Card::w`]/[`Card::h`] (else type table), then an isometric base diamond
/// extruded upward covers roof + sides. Nearer hits win; any in-range mobile
/// beats a background building. Targets whose map feet fail playable are skipped.
fn hit_unit(
    px: i32,
    py: i32,
    side_ok: impl Fn(u8) -> bool,
    world: &WorldView<'_>,
    kind_filter: Option<u8>,
) -> Option<UnitDto> {
    let allow_mobile = match kind_filter {
        None => true,
        Some(k) => k == KIND_INFANTRY || k == KIND_VEHICLE,
    };
    let allow_building = match kind_filter {
        None => true,
        Some(k) => k == KIND_BASE,
    };

    let mut best_mobile: Option<(i32, usize)> = None;
    if allow_mobile {
        for (idx, unit) in world.units.iter().enumerate() {
            if !side_ok(unit.side) || unit.hp <= 0 || unit.sortie {
                continue;
            }
            if !feet_playable(unit, world) {
                continue;
            }
            if unit.kind != KIND_INFANTRY && unit.kind != KIND_VEHICLE {
                continue;
            }
            if let Some(k) = kind_filter {
                if unit.kind != k {
                    continue;
                }
            }
            let Some(pose) = pose_by_id(world.poses, unit.id) else {
                continue;
            };
            let dx = pose.x - px;
            let dy = pose.y - py;
            // Reject outside the pick radius before squaring (avoids i32 overflow).
            if dx.abs() > UNIT_HIT || dy.abs() > UNIT_HIT {
                continue;
            }
            let dist2 = dx * dx + dy * dy;
            if dist2 > UNIT_HIT * UNIT_HIT {
                continue;
            }
            if best_mobile.as_ref().is_none_or(|(d, _)| dist2 < *d) {
                best_mobile = Some((dist2, idx));
            }
        }
    }
    if let Some((_, idx)) = best_mobile {
        return Some(world.units[idx].clone());
    }

    if !allow_building {
        return None;
    }

    let mut best_building: Option<(i64, usize)> = None;
    for (idx, unit) in world.units.iter().enumerate() {
        if !side_ok(unit.side) || unit.hp <= 0 || unit.sortie {
            continue;
        }
        if unit.kind != KIND_BASE {
            continue;
        }
        if !feet_playable(unit, world) {
            continue;
        }
        let Some(pose) = pose_by_id(world.poses, unit.id) else {
            continue;
        };
        let (fw, fh) = foundation_size(unit, world.catalog, world.session);
        if !building_hit(px, py, pose, fw, fh) {
            continue;
        }
        let (cx, cy) = building_art_center(pose, fw, fh);
        let dx = i64::from(cx) - i64::from(px);
        let dy = i64::from(cy) - i64::from(py);
        let dist2 = dx * dx + dy * dy;
        if best_building.as_ref().is_none_or(|(d, _)| dist2 < *d) {
            best_building = Some((dist2, idx));
        }
    }
    best_building.map(|(_, idx)| world.units[idx].clone())
}

/// Live [`BattleSession::structure_size`] when present; else catalog / type table.
fn foundation_size(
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
        return known_building_foundation(tid);
    }
    (1, 1)
}

fn known_building_foundation(type_id: &str) -> (i32, i32) {
    match type_id.trim().to_ascii_uppercase().as_str() {
        "GACNST" | "NACNST" | "YACNST" => (4, 4),
        "GAPOWR" | "YAPOWR" => (2, 2),
        "NAPOWR" => (3, 2),
        "GAPILE" => (3, 2),
        "NAHAND" => (2, 2),
        "YABRCK" => (2, 3),
        "GAREFN" | "NAREFN" => (4, 3),
        "YAREFN" => (2, 2),
        "GAWEAP" | "NAWEAP" | "YAWEAP" => (5, 3),
        "GAYARD" | "NAYARD" | "YAYARD" => (4, 4),
        "GAAIRC" | "AMRADR" => (3, 2),
        "NARADR" => (2, 2),
        "GATECH" | "YATECH" => (3, 2),
        "NATECH" => (3, 3),
        "GADEPT" | "NADEPT" | "YADEPT" => (3, 3),
        "YAPSYT" => (3, 3),
        "NANRCT" => (4, 4),
        "YAGRND" => (3, 3),
        _ => (1, 1),
    }
}

/// Screen offset from top-left cell footpoint to foundation art centre.
fn building_art_center(pose: &Pose, fw: i32, fh: i32) -> (i32, i32) {
    let dx = fw.saturating_sub(1);
    let dy = fh.saturating_sub(1);
    let ox = (dx - dy) * HALF_W / 2;
    let oy = (dx + dy) * HALF_H / 2;
    (pose.x + ox, pose.y + oy)
}

/// Isometric foundation diamond extruded upward (roof) and out to both sides.
fn building_hit(px: i32, py: i32, pose: &Pose, fw: i32, fh: i32) -> bool {
    let fw = fw.max(1);
    let fh = fh.max(1);
    let (cx, cy) = building_art_center(pose, fw, fh);
    let hw = (fw + fh) * HALF_W / 2;
    let hh = (fw + fh) * HALF_H / 2;
    let roof = HALF_H;
    let dx = (px - cx).abs();
    if dx > hw {
        return false;
    }
    let span = if hw == 0 { 0 } else { hh * (hw - dx) / hw };
    let y_lo = cy - span - roof;
    let y_hi = cy + span;
    py >= y_lo && py <= y_hi
}

fn unit_is_passenger(cargo: Option<&[CargoDto]>, id: u32) -> bool {
    let Some(cargo) = cargo else {
        return false;
    };
    cargo.iter().any(|c| c.passengers.contains(&id))
}

fn carrier_has_cargo(cargo: Option<&[CargoDto]>, id: u32) -> bool {
    cargo.is_some_and(|entries| {
        entries
            .iter()
            .any(|c| c.carrier == id && !c.passengers.is_empty())
    })
}

fn first_selected_engineer(ids: &[u32], units: &[UnitDto]) -> Option<u32> {
    for &id in ids {
        if let Some(unit) = units.iter().find(|u| u.id == id) {
            if unit.side == SIDE_PLAYER && unit.hp > 0 && is_engineer(unit) {
                return Some(id);
            }
        }
    }
    None
}

fn is_engineer(unit: &UnitDto) -> bool {
    let tid = unit
        .type_id
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    tid == "ENG" || tid == "ENGINEER" || tid == "SENGINEER" || tid.contains("ENGINEER")
}

pub(crate) fn is_mcv(unit: &UnitDto) -> bool {
    let tid = unit
        .type_id
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    matches!(tid.as_str(), "MCV" | "AMCV" | "SMCV" | "PCV")
}

fn is_brace_capable(unit: &UnitDto, deployed: Option<&[u32]>) -> bool {
    // DeployFire infantry appear in `deployed` when braced; also allow undeployed
    // GI-style when already listed historically. Without rules, treat infantry that
    // are in / were deployable via type hints lightly: only when already in deployed
    // snapshot or type looks like GI / CONS.
    if unit.kind != KIND_INFANTRY {
        return false;
    }
    if deployed.is_some_and(|d| d.contains(&unit.id)) {
        return true;
    }
    let tid = unit
        .type_id
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    matches!(tid.as_str(), "GI" | "CONSCR" | "CONS" | "GGI" | "INIT")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rera21_match::battle::Power;

    fn unit(id: u32, side: u8, kind: u8, x: i32, y: i32) -> UnitDto {
        UnitDto {
            id,
            side,
            kind,
            x,
            y,
            hp: if kind == KIND_BASE {
                800
            } else if kind == KIND_VEHICLE {
                240
            } else {
                100
            },
            type_id: None,
            max_hp: None,
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            flash_until: 0,
        }
    }

    fn with_type(mut u: UnitDto, tid: &str) -> UnitDto {
        u.type_id = Some(tid.into());
        u
    }

    fn state(units: Vec<UnitDto>) -> BattleResponse {
        state_with_catalog(units, Vec::new())
    }

    fn state_with_catalog(units: Vec<UnitDto>, catalog: Vec<Card>) -> BattleResponse {
        state_with_catalog_cargo(units, catalog, None)
    }

    fn state_with_catalog_cargo(
        units: Vec<UnitDto>,
        catalog: Vec<Card>,
        cargo: Option<Vec<CargoDto>>,
    ) -> BattleResponse {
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
            cargo: cargo.map(Vec::into_boxed_slice),
            controls: None,
            deployed: None,
            support: None,
            descents: None,
        }
    }

    fn card(type_id: &str, w: i32, h: i32) -> Card {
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
            water_bound: false,
            adjacent: 1,
        }
    }

    fn pose(id: u32, x: i32, y: i32) -> Pose {
        Pose {
            id,
            x,
            y,
            facing: 0,
            frame: 0,
            flash_q8: 0,
            idle_ticks: 0,
            occupied: false,
        }
    }

    #[test]
    fn empty_drag_preserves_group_and_subsequent_box_replaces_it() {
        let mut input = Input {
            selected: vec![1],
            ..Default::default()
        };
        let st = state(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_PLAYER, KIND_VEHICLE, 1, 0),
        ]);
        let poses = [pose(1, 100, 100), pose(2, 200, 100)];
        // Real empty marquees (past DRAG_PX) keep selection; no move / no clear.
        for end in [310, 450] {
            input.down(300, 280);
            input.motion(end, 290);
            assert!(input.up(end, 290, false, false, &st, &poses, None).is_none());
            assert_eq!(input.selected, [1]);
        }
        input.down(186, 80);
        input.motion(216, 104);
        input.up(216, 104, false, false, &st, &poses, None);
        assert_eq!(input.selected, [2]);
    }

    #[test]
    fn rapid_empty_jitter_retargets_but_real_marquee_wins() {
        let mut input = Input { selected: vec![1], ..Default::default() };
        let st = state(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
        ]);
        let poses = [pose(1, 100, 100), pose(2, 200, 100)];
        for (peak, end) in [(6, 6), (10, 10), (20, 0), (12, 4), (16, 16), (29, 29)] {
            input.down(40, 40);
            input.motion(40 + peak, 42);
            input.motion(40 + end, 40);
            assert_eq!(input.click_position(40 + end, 40), (40, 40));
            let req = input.up(40 + end, 40, false, false, &st, &poses, Some((5, 6)));
            assert!(matches!(req, Some(Request::Move { x: 5, y: 6, .. })));
            assert_eq!(input.selected, [1]);
            assert!(input.drag.is_none());
        }
        for (peak, end, slow) in [(10, 10, true), (80, 0, false), (80, 80, false)] {
            input.down(40, 40);
            if slow {
                input.press.as_mut().unwrap().started -= QUICK_PRESS + Duration::from_millis(1);
            }
            input.motion(40 + peak, 42);
            assert!(input.up(40 + end, 40, false, false, &st, &poses, Some((5, 6))).is_none());
            assert_eq!(input.selected, [1]);
        }
        for (x, y) in [(40, 56), (71, 40), (65, 50)] {
            input.down(40, 40);
            input.motion(x, y);
            assert!(input.up(x, y, false, false, &st, &poses, Some((5, 6))).is_none());
            assert_eq!(input.selected, [1]);
        }
        input.down(194, 86);
        input.motion(204, 90);
        assert!(input.up(204, 90, false, false, &st, &poses, Some((5, 6))).is_none());
        assert_eq!(input.selected, [2]);
    }

    #[test]
    fn flick_over_own_moving_squad_does_not_reselect_one_member() {
        let mut input = Input { selected: vec![1, 2], ..Default::default() };
        let st = state(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_PLAYER, KIND_VEHICLE, 1, 0),
        ]);
        let poses = [pose(1, 100, 100), pose(2, 200, 100)];
        input.down(96, 98);
        input.motion(106, 100);
        let req = input.up(106, 100, false, false, &st, &poses, Some((7, 5)));
        assert!(matches!(req, Some(Request::Move { ids, x: 7, y: 5 }) if ids == [1, 2]));
        assert_eq!(input.selected, [1, 2]);
        input.down(96, 98);
        input.motion(106, 100);
        input.press.as_mut().unwrap().started -= Duration::from_secs(1);
        assert!(input.up(106, 100, false, false, &st, &poses, Some((7, 5))).is_none());
        assert_eq!(input.selected, [1]);
    }

    #[test]
    fn click_jitter_under_drag_threshold_still_issues_move() {
        let mut input = Input {
            selected: vec![1],
            ..Default::default()
        };
        let st = state(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        let poses = [pose(1, 100, 100)];
        // Rapid re-order with a few px of pointer noise must stay a click.
        input.down(40, 40);
        input.motion(44, 42); // 4px < DRAG_PX
        assert!(input.drag.is_none());
        let r = input.up(44, 42, false, false, &st, &poses, Some((5, 6)));
        assert!(matches!(
            r,
            Some(Request::Move {
                ids,
                x: 5,
                y: 6
            }) if ids == vec![1]
        ));
        assert_eq!(input.selected, vec![1]);

        // Second quick destination change still issues Move.
        input.down(80, 80);
        input.motion(83, 81);
        let r = input.up(83, 81, false, false, &st, &poses, Some((9, 2)));
        assert!(matches!(
            r,
            Some(Request::Move {
                ids,
                x: 9,
                y: 2
            }) if ids == vec![1]
        ));
    }

    #[test]
    fn near_body_click_on_selected_issues_move_not_reselect() {
        let mut input = Input {
            selected: vec![1, 3],
            last_select: Some(1),
            ..Default::default()
        };
        let st = state(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            unit(3, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
        ]);
        // Click inside UNIT_HIT of an already-selected foot → Move, keep multi-select.
        let poses = [pose(1, 200, 200), pose(2, 400, 200), pose(3, 500, 200)];
        input.down(210, 205);
        let r = input.up(210, 205, false, false, &st, &poses, Some((7, 8)));
        assert!(matches!(
            r,
            Some(Request::Move {
                ids,
                x: 7,
                y: 8
            }) if ids == vec![1, 3]
        ));
        assert_eq!(input.selected, vec![1, 3], "near-body must not collapse multi-select");

        // Off-map / no cell on selected body: keep selection, no request.
        input.down(210, 205);
        let r = input.up(210, 205, false, false, &st, &poses, None);
        assert!(r.is_none());
        assert_eq!(input.selected, vec![1, 3]);

        // Unselected own body still replaces selection (no move).
        input.down(400, 200);
        let r = input.up(400, 200, false, false, &st, &poses, Some((3, 3)));
        assert!(r.is_none());
        assert_eq!(input.selected, vec![2]);
    }

    #[test]
    fn box_select_own_mobile_excludes_building_and_enemy() {
        let mut input = Input::default();
        let units = vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_PLAYER, KIND_VEHICLE, 1, 0),
            unit(3, SIDE_PLAYER, KIND_BASE, 2, 0),
            unit(4, SIDE_ENEMY, KIND_INFANTRY, 3, 0),
        ];
        let poses = vec![
            pose(1, 100, 100),
            pose(2, 120, 100),
            pose(3, 140, 100),
            pose(4, 160, 100),
        ];
        let st = state(units);
        input.down(90, 90);
        input.motion(170, 120); // past DRAG_PX
        assert!(input.drag.is_some());
        let req = input.up(170, 120, false, false, &st, &poses, None);
        assert!(req.is_none());
        assert!(input.selected.contains(&1));
        assert!(input.selected.contains(&2));
        assert!(!input.selected.contains(&3), "building excluded");
        assert!(!input.selected.contains(&4), "enemy excluded");
    }

    #[test]
    fn shift_box_appends_union_and_drag_needs_drag_threshold() {
        let mut input = Input {
            selected: vec![1],
            ..Default::default()
        };
        let units = vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
        ];
        let poses = vec![pose(1, 50, 50), pose(2, 80, 50)];
        let st = state(units);

        input.down(40, 40);
        input.motion(44, 40); // 4px — still under DRAG_PX
        assert!(input.drag.is_none());
        input.motion(47, 40); // 7px ≥ DRAG_PX
        assert_eq!(input.drag, Some((40, 40, 47, 40)));

        // Expand box to cover both; Shift appends as union (keeps 1, adds 2).
        input.motion(100, 70);
        let _ = input.up(100, 70, true, false, &st, &poses, None);
        assert!(input.selected.contains(&1), "shift box must not toggle off");
        assert!(input.selected.contains(&2), "shift box appends new hit");
        assert_eq!(input.selected, vec![1, 2]);
    }

    #[test]
    fn box_select_excludes_passengers_and_shift_keeps_stable_order() {
        // Units list order 1,2,3,4; 2 is boarded. Marquee covers all feet.
        let units = vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0),
            unit(3, SIDE_PLAYER, KIND_INFANTRY, 2, 0),
            unit(4, SIDE_PLAYER, KIND_VEHICLE, 3, 0),
        ];
        let poses = vec![
            pose(1, 100, 100),
            pose(2, 120, 100),
            pose(3, 140, 100),
            pose(4, 160, 100),
        ];
        let st = state_with_catalog_cargo(
            units,
            Vec::new(),
            Some(vec![CargoDto {
                carrier: 4,
                passengers: vec![2],
                used: 1,
            }]),
        );

        let mut input = Input::default();
        input.down(90, 90);
        input.motion(180, 120);
        let req = input.up(180, 120, false, false, &st, &poses, None);
        assert!(req.is_none());
        assert_eq!(
            input.selected,
            vec![1, 3, 4],
            "hit order follows units; passenger excluded"
        );
        assert!(
            !input.selected.contains(&2),
            "boarded rider must not enter marquee selection"
        );

        // Prior order [4, 1]; Shift appends new hits in units order without shuffle.
        input.selected = vec![4, 1];
        input.down(90, 90);
        input.motion(180, 120);
        let _ = input.up(180, 120, true, false, &st, &poses, None);
        assert_eq!(
            input.selected,
            vec![4, 1, 3],
            "shift keeps prior order and appends remaining hits stably"
        );
    }

    #[test]
    fn box_select_sole_building_and_shift_union() {
        // Sole building under marquee → allow select.
        let sole_units = vec![with_type(unit(3, SIDE_PLAYER, KIND_BASE, 10, 10), "GACNST")];
        let sole_poses = vec![pose(3, 400, 400)];
        let sole_st = state(sole_units);
        let mut input = Input::default();
        input.down(300, 300);
        input.motion(500, 500);
        let req = input.up(500, 500, false, false, &sole_st, &sole_poses, None);
        assert!(req.is_none());
        assert_eq!(input.selected, vec![3], "sole building stays selectable");

        // Building + mobile under one marquee → drop base building.
        let mixed = vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_PLAYER, KIND_VEHICLE, 1, 0),
            with_type(unit(3, SIDE_PLAYER, KIND_BASE, 2, 0), "GACNST"),
        ];
        let mixed_poses = vec![pose(1, 100, 100), pose(2, 120, 100), pose(3, 140, 100)];
        let mixed_st = state(mixed);
        input.selected.clear();
        input.down(90, 90);
        input.motion(170, 120);
        let _ = input.up(170, 120, false, false, &mixed_st, &mixed_poses, None);
        assert!(input.selected.contains(&1));
        assert!(input.selected.contains(&2));
        assert!(
            !input.selected.contains(&3),
            "multi-hit must drop base building"
        );

        // Shift union keeps prior selection while appending a sole building.
        input.selected = vec![1];
        input.down(300, 300);
        input.motion(500, 500);
        let _ = input.up(500, 500, true, false, &sole_st, &sole_poses, None);
        assert_eq!(input.selected, vec![1, 3], "shift union with sole building");
    }

    #[test]
    fn click_select_and_move_attack_and_cancel() {
        let mut input = Input::default();
        let units = vec![
            with_type(unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0), "E1"),
            unit(9, SIDE_ENEMY, KIND_INFANTRY, 5, 5),
        ];
        let poses = vec![pose(1, 200, 200), pose(9, 400, 400)];
        let st = state(units);

        input.down(200, 200);
        let r = input.up(200, 200, false, false, &st, &poses, None);
        assert!(r.is_none());
        assert_eq!(input.selected, vec![1]);

        input.down(400, 400);
        let r = input.up(400, 400, false, false, &st, &poses, None);
        assert!(matches!(
            r,
            Some(Request::Attack {
                ids,
                target: 9
            }) if ids == vec![1]
        ));

        input.down(10, 10);
        let r = input.up(10, 10, false, false, &st, &poses, Some((3, 4)));
        assert!(matches!(
            r,
            Some(Request::Move {
                ids,
                x: 3,
                y: 4
            }) if ids == vec![1]
        ));

        // Ctrl+Shift attack-move to ground.
        input.down(10, 10);
        let r = input.up(10, 10, true, true, &st, &poses, Some((7, 8)));
        assert!(matches!(
            r,
            Some(Request::AttackMove {
                ids,
                x: 7,
                y: 8
            }) if ids == vec![1]
        ));

        input.cancel();
        assert!(input.selected.is_empty());
    }

    #[test]
    fn engineer_capture_and_mcv_double_select_deploy() {
        let mut input = Input::default();
        let units = vec![
            with_type(unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0), "ENGINEER"),
            with_type(unit(2, SIDE_PLAYER, KIND_VEHICLE, 1, 0), "AMCV"),
            unit(3, SIDE_ENEMY, KIND_BASE, 4, 4),
        ];
        let poses = vec![pose(1, 100, 100), pose(2, 300, 300), pose(3, 500, 500)];
        let st = state(units);

        input.down(100, 100);
        let _ = input.up(100, 100, false, false, &st, &poses, None);
        assert_eq!(input.selected, vec![1]);
        input.down(500, 500);
        let r = input.up(500, 500, false, false, &st, &poses, None);
        assert!(matches!(r, Some(Request::Capture { id: 1, target: 3 })));

        input.selected.clear();
        input.down(300, 300);
        let _ = input.up(300, 300, false, false, &st, &poses, None);
        assert_eq!(input.selected, vec![2]);
        // Second click on same sole MCV → deploy.
        input.down(300, 300);
        let r = input.up(300, 300, false, false, &st, &poses, None);
        assert!(matches!(r, Some(Request::Deploy { id: 2 })));
    }

    #[test]
    fn hotkeys_stop_guard_scatter_and_place_mode() {
        let mut input = Input {
            selected: vec![1, 2],
            ..Default::default()
        };
        let st = state(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_PLAYER, KIND_VEHICLE, 1, 0),
        ]);
        assert!(matches!(
            input.key("KeyS", &st),
            Some(Request::Stop { ids }) if ids == vec![1, 2]
        ));
        assert!(matches!(
            input.key("KeyG", &st),
            Some(Request::Guard { ids }) if ids == vec![1, 2]
        ));
        assert!(matches!(
            input.key("KeyX", &st),
            Some(Request::Scatter { ids }) if ids == vec![1, 2]
        ));

        // The card is no longer in the catalog. A ready footprint still
        // supplies the size to both the pointer preview and place request.
        let mut st = st;
        if let BattleResponse::State { current, .. } = &mut st {
            *current = Some(Box::new(rera21_match::battle::Current {
                type_id: "GAPILE".into(),
                remaining: 0,
                total: 12,
                ready: true,
                w: 4,
                h: 2,
                water_bound: false,
                adjacent: 0,
            }));
        }
        input.mode = Mode::Place("GAPILE".into());
        let poses: Vec<Pose> = Vec::new();
        input.down(0, 0);
        let r = input.up(0, 0, false, false, &st, &poses, Some((2, 3)));
        assert!(matches!(
            r,
            Some(Request::Place {
                x: 1,
                y: 3,
                type_id: Some(ref t)
            }) if t == "GAPILE"
        ));
        input.cancel();
        assert_eq!(input.mode, Mode::Normal);
    }

    #[test]
    fn key_d_multi_deploy_selected_single_unload_and_deploy() {
        // Multi-select: one DeploySelected with stable selection order (no name filter).
        let mut input = Input {
            selected: vec![3, 1, 2],
            ..Default::default()
        };
        let st = state(vec![
            with_type(unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0), "GI"),
            with_type(unit(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0), "E1"),
            with_type(unit(3, SIDE_PLAYER, KIND_VEHICLE, 2, 0), "AMCV"),
        ]);
        assert!(matches!(
            input.key("KeyD", &st),
            Some(Request::DeploySelected { ids }) if ids == vec![3, 1, 2]
        ));

        // Single MCV / brace → Deploy; loaded carrier → Unload.
        input.selected = vec![3];
        assert!(matches!(
            input.key("KeyD", &st),
            Some(Request::Deploy { id: 3 })
        ));
        input.selected = vec![1];
        assert!(matches!(
            input.key("KeyD", &st),
            Some(Request::Deploy { id: 1 })
        ));

        let st_cargo = state_with_catalog_cargo(
            vec![
                with_type(unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0), "GI"),
                with_type(unit(4, SIDE_PLAYER, KIND_VEHICLE, 1, 0), "APC"),
            ],
            Vec::new(),
            Some(vec![CargoDto {
                carrier: 4,
                passengers: vec![1],
                used: 1,
            }]),
        );
        input.selected = vec![4];
        assert!(matches!(
            input.key("KeyD", &st_cargo),
            Some(Request::Unload { id: 4 })
        ));
        // Multi still uses DeploySelected even when one id is a carrier.
        input.selected = vec![4, 3];
        // Prune drops boarded passenger 1 if present; keep carrier+MCV.
        let st_multi = state_with_catalog_cargo(
            vec![
                with_type(unit(3, SIDE_PLAYER, KIND_VEHICLE, 2, 0), "AMCV"),
                with_type(unit(4, SIDE_PLAYER, KIND_VEHICLE, 1, 0), "APC"),
            ],
            Vec::new(),
            Some(vec![CargoDto {
                carrier: 4,
                passengers: vec![9],
                used: 1,
            }]),
        );
        assert!(matches!(
            input.key("KeyD", &st_multi),
            Some(Request::DeploySelected { ids }) if ids == vec![4, 3]
        ));
    }

    #[test]
    fn support_mode_map_click_emits_once_cancel_clears_without_move() {
        let mut input = Input {
            selected: vec![1],
            mode: Mode::Support("ParaDrop".into()),
            ..Default::default()
        };
        let st = state(vec![unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0)]);
        let poses: Vec<Pose> = Vec::new();

        // Off-map / non-playable cell: no request, mode stays armed.
        input.down(10, 10);
        assert!(input.up(10, 10, false, false, &st, &poses, None).is_none());
        assert_eq!(input.mode, Mode::Support("ParaDrop".into()));

        // Playable cell: exactly one Support request with the armed key.
        input.down(20, 20);
        let r = input.up(20, 20, false, false, &st, &poses, Some((7, 8)));
        assert!(matches!(
            r,
            Some(Request::Support {
                ref key,
                x: 7,
                y: 8
            }) if key == "ParaDrop"
        ));
        // Mode exit is the caller's receipt handler; release itself does not clear.
        assert_eq!(input.mode, Mode::Support("ParaDrop".into()));
        assert_eq!(input.selected, vec![1], "support click must not reselect");

        // Right-click cancel: no move request, selection kept, mode cleared.
        input.cancel();
        assert_eq!(input.mode, Mode::Normal);
        assert_eq!(input.selected, vec![1]);

        // Esc clears support targeting the same way.
        input.mode = Mode::Support("AmerParaDrop".into());
        assert!(input.key("Escape", &st).is_none());
        assert_eq!(input.mode, Mode::Normal);
        assert_eq!(input.selected, vec![1]);
    }

    #[test]
    fn key_a_attack_move_mode_ground_cancel_and_ctrl_shift() {
        let mut input = Input::default();
        let units = vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(3, SIDE_PLAYER, KIND_BASE, 2, 0),
        ];
        let poses = vec![pose(1, 100, 100), pose(3, 200, 200)];
        let st = state(units);

        // Building-only selection: KeyA must not enter attack-move.
        input.selected = vec![3];
        assert!(input.key("KeyA", &st).is_none());
        assert_eq!(input.mode, Mode::Normal);

        // Own mobile selected → KeyA enters Mode::AttackMove.
        input.selected = vec![1];
        assert!(input.key("KeyA", &st).is_none());
        assert_eq!(input.mode, Mode::AttackMove);

        // Ground left-click issues AttackMove.
        input.down(10, 10);
        let r = input.up(10, 10, false, false, &st, &poses, Some((4, 5)));
        assert!(matches!(
            r,
            Some(Request::AttackMove {
                ids,
                x: 4,
                y: 5
            }) if ids == vec![1]
        ));

        // Right-click cancels mode (selection kept).
        input.cancel();
        assert_eq!(input.mode, Mode::Normal);
        assert_eq!(input.selected, vec![1]);

        // Classic Ctrl+Shift left-click still attack-moves without KeyA mode.
        input.down(10, 10);
        let r = input.up(10, 10, true, true, &st, &poses, Some((6, 7)));
        assert!(matches!(
            r,
            Some(Request::AttackMove {
                ids,
                x: 6,
                y: 7
            }) if ids == vec![1]
        ));
        assert_eq!(input.mode, Mode::Normal);
    }

    #[test]
    fn xmp29u2_conyard_iso_pick_roof_sides_and_miss_outside() {
        // XMP29U2 construction yard: footpoint (390,480), ~x286..493 y449..584.
        let mut input = Input::default();
        let yard = with_type(unit(1, SIDE_PLAYER, KIND_BASE, 10, 10), "GACNST");
        let poses = vec![pose(1, 390, 480)];
        let st = state_with_catalog(vec![yard], vec![card("GAPOWR", 2, 2)]);

        // Roof / deck and left tower — outside r=28, must still select.
        input.down(441, 505);
        let _ = input.up(441, 505, false, false, &st, &poses, None);
        assert_eq!(input.selected, vec![1], "deck (441,505) selects yard");

        input.selected.clear();
        input.down(334, 516);
        let _ = input.up(334, 516, false, false, &st, &poses, None);
        assert_eq!(input.selected, vec![1], "left tower (334,516) selects yard");

        // Corner-outside empty ground must not hit the r=28-era false positive either.
        input.selected.clear();
        input.down(286, 449);
        let _ = input.up(286, 449, false, false, &st, &poses, None);
        assert!(
            input.selected.is_empty(),
            "outside corner empty ground must miss"
        );
        input.down(200, 480);
        let _ = input.up(200, 480, false, false, &st, &poses, None);
        assert!(input.selected.is_empty(), "far side empty ground must miss");
    }

    #[test]
    fn repair_and_sell_hit_conyard_iso_not_radius() {
        let yard = with_type(unit(1, SIDE_PLAYER, KIND_BASE, 10, 10), "GACNST");
        let poses = vec![pose(1, 390, 480)];
        let st = state(vec![yard]);

        let mut input = Input {
            mode: Mode::Repair,
            ..Default::default()
        };
        input.down(441, 505);
        let r = input.up(441, 505, false, false, &st, &poses, None);
        assert!(matches!(r, Some(Request::Repair { id: 1 })));

        input.mode = Mode::Sell;
        input.down(334, 516);
        let r = input.up(334, 516, false, false, &st, &poses, None);
        assert!(matches!(r, Some(Request::Sell { id: 1 })));

        input.mode = Mode::Repair;
        input.down(286, 449);
        let r = input.up(286, 449, false, false, &st, &poses, None);
        assert!(r.is_none(), "repair must miss outside corner");
    }

    #[test]
    fn mobile_beats_background_building_and_enemy_yard_iso() {
        let mut input = Input::default();
        let units = vec![
            with_type(unit(1, SIDE_PLAYER, KIND_BASE, 10, 10), "GACNST"),
            with_type(unit(2, SIDE_PLAYER, KIND_INFANTRY, 11, 10), "E1"),
            with_type(unit(9, SIDE_ENEMY, KIND_BASE, 20, 20), "NACNST"),
        ];
        // Infantry stands on the yard deck; circle pick must win over the building.
        let poses = vec![pose(1, 390, 480), pose(2, 441, 505), pose(9, 700, 500)];
        let st = state(units);

        input.down(441, 505);
        let _ = input.up(441, 505, false, false, &st, &poses, None);
        assert_eq!(input.selected, vec![2], "mobile preferred over yard");

        // Enemy conyard left tower via type foundation (not in player catalog).
        input.selected = vec![2];
        input.down(644, 536);
        let r = input.up(644, 536, false, false, &st, &poses, None);
        assert!(matches!(
            r,
            Some(Request::Attack {
                ids,
                target: 9
            }) if ids == vec![2]
        ));
    }

    #[test]
    fn catalog_card_size_overrides_type_table_for_pick() {
        let mut input = Input::default();
        // Type table would be 4×4; catalog shrinks to 1×1 so deck click misses.
        let yard = with_type(unit(1, SIDE_PLAYER, KIND_BASE, 10, 10), "GACNST");
        let poses = vec![pose(1, 390, 480)];
        let st = state_with_catalog(vec![yard], vec![card("GACNST", 1, 1)]);

        input.down(441, 505);
        let _ = input.up(441, 505, false, false, &st, &poses, None);
        assert!(
            input.selected.is_empty(),
            "catalog 1×1 must not cover distant deck"
        );

        input.down(390, 480);
        let _ = input.up(390, 480, false, false, &st, &poses, None);
        assert_eq!(input.selected, vec![1], "footpoint still selectable");
    }

    #[test]
    fn sync_live_selection_drops_dead_keeps_groups_and_skips_empty() {
        let mut input = Input {
            selected: vec![1, 2, 3],
            ..Default::default()
        };
        input.groups[2] = vec![1, 2, 3];
        input.last_select = Some(2);

        let mut units = vec![
            unit(1, SIDE_PLAYER, KIND_VEHICLE, 0, 0),
            unit(2, SIDE_PLAYER, KIND_VEHICLE, 1, 0),
            unit(3, SIDE_PLAYER, KIND_VEHICLE, 2, 0),
        ];
        // Mid-fight: one tank destroyed — leave groups alone.
        units[1].hp = 0;
        input.sync_live_selection(&units, None);
        assert_eq!(input.selected, vec![1, 3]);
        assert_eq!(input.groups[2], vec![1, 2, 3], "groups unchanged");
        assert_eq!(input.last_select, None, "stale sole-select cleared");

        // Same selection after cell move — no churn.
        units[0].x = 5;
        units[2].y = 7;
        input.last_select = Some(3);
        input.sync_live_selection(&units, None);
        assert_eq!(input.selected, vec![1, 3]);
        assert_eq!(input.last_select, Some(3));

        // Missing / boarded / flipped / sortie ids leave the selection.
        let mut boarded = unit(4, SIDE_PLAYER, KIND_INFANTRY, 3, 0);
        boarded.hp = 100;
        let mut sortie = unit(5, SIDE_PLAYER, KIND_VEHICLE, 4, 0);
        sortie.sortie = true;
        let live = vec![
            unit(1, SIDE_PLAYER, KIND_VEHICLE, 0, 0),
            unit(3, SIDE_ENEMY, KIND_VEHICLE, 2, 0),
            boarded,
            sortie,
        ];
        input.selected = vec![1, 3, 4, 5, 99];
        input.groups[2] = vec![1, 99];
        input.sync_live_selection(
            &live,
            Some(&[CargoDto {
                carrier: 1,
                passengers: vec![4],
                used: 1,
            }]),
        );
        assert_eq!(
            input.selected,
            vec![1],
            "lost / enemy / cargo / sortie dropped"
        );
        assert_eq!(input.groups[2], vec![1, 99], "groups still untouched");

        // Empty selection: early return, capacity untouched.
        input.selected.clear();
        let cap = input.selected.capacity();
        input.sync_live_selection(&live, None);
        assert!(input.selected.is_empty());
        assert_eq!(input.selected.capacity(), cap);
    }

    #[test]
    fn control_groups_assign_recall_append_and_prune() {
        let mut input = Input {
            selected: vec![1, 2],
            ..Default::default()
        };
        let alive = vec![
            with_type(unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0), "E1"),
            with_type(unit(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0), "E1"),
            with_type(unit(3, SIDE_PLAYER, KIND_VEHICLE, 2, 0), "HTNK"),
            with_type(unit(4, SIDE_PLAYER, KIND_INFANTRY, 3, 0), "E1"),
        ];
        let st = state(alive.clone());

        assert!(input.key("Ctrl+Digit1", &st).is_none());
        assert_eq!(input.groups[1], vec![1, 2]);

        input.selected = vec![3];
        assert!(input.key("Digit1", &st).is_none());
        assert_eq!(input.selected, vec![1, 2]);

        assert!(input.key("Shift+Digit1", &st).is_none());
        assert_eq!(input.selected, vec![1, 2], "append dedupes existing ids");

        input.selected = vec![3];
        assert!(input.key("Shift+Digit1", &st).is_none());
        assert_eq!(input.selected, vec![3, 1, 2]);

        // Dead / flipped / passenger dropped from selection and stored groups.
        let mut dead = alive;
        dead[0].hp = 0;
        dead[1].side = SIDE_ENEMY;
        let st = state_with_catalog_cargo(
            dead,
            Vec::new(),
            Some(vec![CargoDto {
                carrier: 3,
                passengers: vec![4],
                used: 1,
            }]),
        );
        input.selected = vec![1, 2, 3, 4];
        input.groups[1] = vec![1, 2, 3, 4];
        assert!(input.key("Digit1", &st).is_none());
        assert_eq!(input.selected, vec![3]);
        assert_eq!(input.groups[1], vec![3]);
        assert!(input.key("KeyS", &st).is_some(), "prior hotkeys still work");
    }

    #[test]
    fn key_t_selects_controllable_same_type() {
        let mut input = Input {
            selected: vec![1],
            ..Default::default()
        };
        let mut sortie = with_type(unit(5, SIDE_PLAYER, KIND_INFANTRY, 4, 0), "E1");
        sortie.sortie = true;
        let st = state_with_catalog_cargo(
            vec![
                with_type(unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0), "e1"),
                with_type(unit(2, SIDE_PLAYER, KIND_INFANTRY, 1, 0), "E1"),
                with_type(unit(3, SIDE_PLAYER, KIND_VEHICLE, 2, 0), "HTNK"),
                with_type(unit(4, SIDE_ENEMY, KIND_INFANTRY, 3, 0), "E1"),
                sortie,
                with_type(unit(6, SIDE_PLAYER, KIND_INFANTRY, 5, 0), "E1"),
            ],
            Vec::new(),
            Some(vec![CargoDto {
                carrier: 3,
                passengers: vec![6],
                used: 1,
            }]),
        );
        assert!(input.key("KeyT", &st).is_none());
        assert_eq!(input.selected, vec![1, 2], "same type, controllable only");

        input.selected.clear();
        assert!(input.key("KeyT", &st).is_none());
        assert!(input.selected.is_empty(), "empty selection is a no-op");
    }

    #[test]
    fn tight_box_selects_infantry_body_above_foot() {
        // Foot (390,345); body ~y318..345. Marquee (380,315)→(402,332) misses
        // foot-centred ±12 (y333..) but must hit body AABB (foot−26 .. foot+2).
        let mut input = Input::default();
        let units = vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_PLAYER, KIND_VEHICLE, 1, 0),
        ];
        let poses = vec![pose(1, 390, 345), pose(2, 390, 345)];
        let st = state(units);
        input.down(380, 315);
        input.motion(402, 332);
        let _ = input.up(402, 332, false, false, &st, &poses, None);
        assert_eq!(
            input.selected,
            vec![1],
            "tight upper box hits infantry body"
        );
        assert!(
            !input.selected.contains(&2),
            "vehicle keeps foot-centred bounds and misses"
        );

        // Reverse drag and a tall vertical strip still select the GI.
        input.selected.clear();
        input.down(402, 332);
        input.motion(380, 315);
        let _ = input.up(380, 315, false, false, &st, &poses, None);
        assert_eq!(input.selected, vec![1], "reverse marquee still hits body");

        input.selected.clear();
        input.down(388, 300);
        input.motion(392, 350);
        let _ = input.up(392, 350, false, false, &st, &poses, None);
        assert!(input.selected.contains(&1), "vertical strip covers body");
        assert!(
            input.selected.contains(&2),
            "vertical strip also covers vehicle"
        );
    }

    #[test]
    fn sparse_far_and_large_map_click_uses_sorted_poses() {
        // Dead id omitted from poses; living ids sparse and ascending.
        let mut far = unit(9000, SIDE_PLAYER, KIND_INFANTRY, 0, 0);
        far.hp = 0;
        let mut units = Vec::new();
        for id in 1u32..=64 {
            units.push(unit(id, SIDE_PLAYER, KIND_INFANTRY, 0, 0));
        }
        units.push(far);
        units.push(unit(9001, SIDE_PLAYER, KIND_INFANTRY, 0, 0));
        units.push(unit(9002, SIDE_PLAYER, KIND_BASE, 0, 0));

        let mut poses = Vec::new();
        for id in 1u32..=64 {
            // Spread across a huge map; only #37 sits under the cursor.
            let x = if id == 37 {
                100
            } else {
                50_000 + id as i32 * 40
            };
            let y = if id == 37 {
                200
            } else {
                50_000 + id as i32 * 40
            };
            poses.push(pose(id, x, y));
        }
        poses.push(pose(9001, 60_000, 60_000));
        poses.push(pose(9002, 390, 480));

        let st = state_with_catalog(units, vec![card("GACNST", 4, 4)]);
        let mut input = Input::default();
        input.down(100, 200);
        let _ = input.up(100, 200, false, false, &st, &poses, None);
        assert_eq!(
            input.selected,
            vec![37],
            "binary pose lookup still picks the near GI among sparse far units"
        );

        // Far click must miss without overflowing i32 on dx*dx.
        input.selected.clear();
        input.down(0, 0);
        let _ = input.up(0, 0, false, false, &st, &poses, None);
        assert!(
            input.selected.is_empty(),
            "60k-px feet stay outside UNIT_HIT without overflow"
        );

        // Box-select sparse far GI via body bounds.
        input.selected.clear();
        input.down(59_990, 59_970);
        input.motion(60_010, 60_005);
        let _ = input.up(60_010, 60_005, false, false, &st, &poses, None);
        assert_eq!(input.selected, vec![9001], "sparse far infantry box-select");
    }

    fn skirmish_setup_with_side4(ally_seat1: bool) -> crate::config::Setup {
        let mut setup = crate::config::Setup::default();
        // Row 2 → side 4 independent hostile.
        setup.rows[2].cpu = 1;
        setup.rows[2].team = 0;
        if ally_seat1 {
            setup.rows[0].team = 1;
            setup.rows[1].team = 1;
        }
        setup
    }

    #[test]
    fn skirmish_side4_hostile_ally_blocks_and_legacy_unchanged() {
        let units = vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            unit(4, 4, KIND_INFANTRY, 2, 0),
        ];
        let poses = vec![pose(1, 100, 100), pose(2, 200, 200), pose(4, 300, 300)];
        let st = state(units);

        // Legacy (no set_skirmish): side 1 attackable, side 4 is not.
        let mut legacy = Input {
            selected: vec![1],
            ..Default::default()
        };
        legacy.down(200, 200);
        let r = legacy.up(200, 200, false, false, &st, &poses, None);
        assert!(matches!(
            r,
            Some(Request::Attack {
                ids,
                target: 2
            }) if ids == vec![1]
        ));
        legacy.selected = vec![1];
        legacy.down(300, 300);
        let r = legacy.up(300, 300, false, false, &st, &poses, Some((9, 9)));
        assert!(
            matches!(
                r,
                Some(Request::Move {
                    ids,
                    x: 9,
                    y: 9
                }) if ids == vec![1]
            ),
            "legacy must not treat side 4 as hostile"
        );

        // Configured: side 4 is a legal attack target.
        let mut input = Input::default();
        input.set_skirmish(&skirmish_setup_with_side4(false));
        input.selected = vec![1];
        input.down(300, 300);
        let r = input.up(300, 300, false, false, &st, &poses, None);
        assert!(matches!(
            r,
            Some(Request::Attack {
                ids,
                target: 4
            }) if ids == vec![1]
        ));

        // Same-team seat 1 is not selectable and does not issue attack/move.
        let mut allied = Input::default();
        allied.set_skirmish(&skirmish_setup_with_side4(true));
        allied.down(200, 200);
        let r = allied.up(200, 200, false, false, &st, &poses, None);
        assert!(r.is_none());
        assert!(
            allied.selected.is_empty(),
            "allied seat must not be commanded/selected"
        );
        allied.selected = vec![1];
        allied.down(200, 200);
        let r = allied.up(200, 200, false, false, &st, &poses, Some((5, 5)));
        assert!(r.is_none(), "ally body must not penetrate to move/attack");
        assert_eq!(allied.selected, vec![1]);
        // Hostile side 4 still works while seat 1 is allied.
        allied.down(300, 300);
        let r = allied.up(300, 300, false, false, &st, &poses, None);
        assert!(matches!(
            r,
            Some(Request::Attack {
                ids,
                target: 4
            }) if ids == vec![1]
        ));
    }

    /// Start a skirmish with an explicit multi-cell foundation (not in type table).
    fn session_with_custom_pad(w: i32, h: i32) -> (BattleSession, BattleResponse) {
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
        assert!(
            matches!(started, BattleResponse::State { .. }),
            "expected state, got {started:?}"
        );
        assert_eq!(session.structure_size(1), Some((w, h)));
        (session, started)
    }

    #[test]
    fn structure_size_beats_catalog_one_by_one_for_pick_and_box() {
        // Unknown type → catalog/type table would be 1×1; session pad is 3×2.
        let (session, st) = session_with_custom_pad(3, 2);
        let BattleResponse::State { units, .. } = &st else {
            panic!("state");
        };
        let mut dto = units.iter().find(|u| u.id == 1).expect("pad").clone();
        dto.type_id = Some("CUSTPAD".into());
        let st = state_with_catalog(vec![dto.clone()], vec![card("CUSTPAD", 1, 1)]);
        // Foot at (390,480); deck offset needs >1×1 coverage (same as conyard cases).
        let poses = vec![pose(1, 390, 480)];
        let mut input = Input::default();

        // Catalog alone (legacy up): 1×1 misses the deck.
        input.down(441, 505);
        let _ = input.up(441, 505, false, false, &st, &poses, None);
        assert!(
            input.selected.is_empty(),
            "catalog 1×1 must miss deck without session size"
        );

        // Session structure_size(3×2) covers the deck without hardcoding the type name.
        input.selected.clear();
        input.down(441, 505);
        let _ = input.release_gated(
            441,
            505,
            false,
            false,
            &st,
            &poses,
            None,
            Some(&session),
            &|_, _| true,
        );
        assert_eq!(
            input.selected,
            vec![1],
            "session footprint must win over catalog 1×1"
        );

        // Small marquee on the deck: outside 1×1 AABB, inside 3×2 session pad.
        input.selected.clear();
        input.down(430, 490);
        input.motion(450, 520);
        let _ = input.up(450, 520, false, false, &st, &poses, None);
        assert!(
            input.selected.is_empty(),
            "1×1 catalog box must miss deck-only marquee"
        );
        input.down(430, 490);
        input.motion(450, 520);
        let _ = input.release_gated(
            450,
            520,
            false,
            false,
            &st,
            &poses,
            None,
            Some(&session),
            &|_, _| true,
        );
        assert_eq!(input.selected, vec![1], "box uses structure_size bounds");
    }

    #[test]
    fn playable_feet_gate_select_box_keeps_roof_and_orders() {
        let yard = with_type(unit(1, SIDE_PLAYER, KIND_BASE, 10, 10), "GACNST");
        let poses = vec![pose(1, 390, 480)];
        let st = state(vec![yard]);
        let allow = |x: i32, y: i32| (x, y) == (10, 10);
        let deny = |_: i32, _: i32| false;

        // Out-of-playable feet: click on roof must not select.
        let mut input = Input::default();
        input.down(441, 505);
        let _ = input.release_gated(441, 505, false, false, &st, &poses, None, None, &deny);
        assert!(
            input.selected.is_empty(),
            "unplayable feet block select even on roof"
        );

        // In-playable feet: roof still selectable (gate is feet, not click cell).
        input.down(441, 505);
        let _ = input.release_gated(441, 505, false, false, &st, &poses, None, None, &allow);
        assert_eq!(
            input.selected,
            vec![1],
            "playable foundation keeps roof pick"
        );

        // Box-select skips unplayable feet.
        input.selected.clear();
        input.down(350, 450);
        input.motion(500, 550);
        let _ = input.release_gated(500, 550, false, false, &st, &poses, None, None, &deny);
        assert!(
            input.selected.is_empty(),
            "box must not take unplayable building"
        );

        // Capture of an in-playable neutral site stays legal.
        let cap_st = state(vec![
            with_type(unit(2, SIDE_PLAYER, KIND_INFANTRY, 5, 5), "ENGINEER"),
            with_type(unit(8, SIDE_NEUTRAL, KIND_BASE, 15, 15), "CUSTSITE"),
        ]);
        let cap_poses = vec![pose(2, 100, 100), pose(8, 500, 500)];
        let cap_ok = |x: i32, y: i32| matches!((x, y), (5, 5) | (15, 15));
        let mut cap = Input {
            selected: vec![2],
            ..Default::default()
        };
        cap.down(500, 500);
        let r = cap.release_gated(
            500, 500, false, false, &cap_st, &cap_poses, None, None, &cap_ok,
        );
        assert!(matches!(r, Some(Request::Capture { id: 2, target: 8 })));

        // Attack of an in-playable enemy building stays legal.
        let atk_st = state(vec![
            with_type(unit(2, SIDE_PLAYER, KIND_INFANTRY, 5, 5), "E1"),
            with_type(unit(9, SIDE_ENEMY, KIND_BASE, 20, 20), "NACNST"),
        ]);
        let atk_poses = vec![pose(2, 100, 100), pose(9, 500, 500)];
        let atk_ok = |x: i32, y: i32| matches!((x, y), (5, 5) | (20, 20));
        let mut atk = Input {
            selected: vec![2],
            ..Default::default()
        };
        atk.down(500, 500);
        let r = atk.release_gated(
            500, 500, false, false, &atk_st, &atk_poses, None, None, &atk_ok,
        );
        assert!(matches!(
            r,
            Some(Request::Attack {
                ids,
                target: 9
            }) if ids == vec![2]
        ));
    }

    fn session_with_neutral_shelter() -> (BattleSession, BattleResponse) {
        let body = serde_json::json!({
            "op": "start",
            "profileId": "ra2",
            "width": 16,
            "height": 12,
            "blocked": [],
            "credits": 10000,
            "rules": {
                "InfantryTypes": [["0", "GI"], ["1", "ENG"]],
                "VehicleTypes": [["0", "HTK"]],
                "BuildingTypes": [["0", "CIVH"], ["1", "GACNST"]],
                "GI": [
                    ["Strength", "125"],
                    ["Speed", "4"],
                    ["Sight", "5"],
                    ["Occupier", "yes"],
                    ["Primary", "M1Carbine"]
                ],
                "ENG": [
                    ["Strength", "100"],
                    ["Speed", "4"],
                    ["Sight", "5"],
                    ["Engineer", "yes"],
                    ["Primary", "none"]
                ],
                "HTK": [
                    ["Strength", "300"],
                    ["Speed", "6"],
                    ["Sight", "6"],
                    ["Primary", "105mm"]
                ],
                "CIVH": [
                    ["Strength", "400"],
                    ["Sight", "4"],
                    ["CanBeOccupied", "yes"],
                    ["MaxNumberOccupants", "5"],
                    ["TechLevel", "-1"]
                ],
                "GACNST": [
                    ["Strength", "1000"],
                    ["Sight", "4"],
                    ["Primary", "none"]
                ],
                "M1Carbine": [
                    ["Damage", "25"],
                    ["Range", "5"],
                    ["ROF", "20"],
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
            "types": { "1": "GI", "2": "HTK", "3": "CIVH", "4": "ENG" },
            "foundations": { "3": [1, 1] },
            "units": [
                {"id": 1, "side": 0, "kind": 0, "x": 2, "y": 2, "hp": 100},
                {"id": 2, "side": 1, "kind": 1, "x": 10, "y": 8, "hp": 240},
                {"id": 3, "side": 3, "kind": 2, "x": 4, "y": 2, "hp": 400},
                {"id": 4, "side": 0, "kind": 0, "x": 1, "y": 1, "hp": 100}
            ]
        });
        let mut session = BattleSession::new();
        let started = session.handle(&serde_json::to_vec(&body).unwrap());
        assert!(
            matches!(started, BattleResponse::State { .. }),
            "expected state, got {started:?}"
        );
        (session, started)
    }

    #[test]
    fn mixed_move_near_selected_vehicle_does_not_attempt_boarding() {
        let mut input = Input {
            selected: vec![1, 2],
            ..Default::default()
        };
        let st = state(vec![
            unit(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
            unit(2, SIDE_PLAYER, KIND_VEHICLE, 1, 0),
        ]);
        let poses = [pose(1, 220, 200), pose(2, 300, 200)];
        input.down(300, 200);
        let order = input.up(300, 200, false, false, &st, &poses, Some((1, 0)));
        assert!(matches!(order, Some(Request::Move { ids, x: 1, y: 0 }) if ids == [1, 2]));
        assert_eq!(input.selected, [1, 2]);
    }

    #[test]
    fn boarding_click_uses_live_capacity_and_pending_seats() {
        let start = serde_json::json!({
            "op":"start", "profileId":"ra2", "width":16, "height":12, "blocked":[],
            "credits":10000,
            "rules":{
                "InfantryTypes":[["0","GI"]],
                "VehicleTypes":[["0","TRUCK"],["1","TANK"]],
                "GI":[["Strength","125"],["Speed","4"],["Size","1"]],
                "TRUCK":[["Strength","300"],["Speed","6"],["Passengers","1"]],
                "TANK":[["Strength","300"],["Speed","6"]]
            },
            "types":{"1":"GI","2":"TRUCK","3":"TANK","4":"GI","5":"TANK"},
            "units":[
                {"id":1,"side":0,"kind":0,"x":2,"y":2,"hp":100},
                {"id":2,"side":0,"kind":1,"x":6,"y":2,"hp":200},
                {"id":3,"side":0,"kind":1,"x":4,"y":1,"hp":200},
                {"id":4,"side":0,"kind":0,"x":1,"y":1,"hp":100},
                {"id":5,"side":1,"kind":1,"x":12,"y":8,"hp":200}
            ]
        });
        let mut session = BattleSession::new();
        let st = session.handle(&serde_json::to_vec(&start).unwrap());
        assert!(matches!(st, BattleResponse::State { .. }), "{st:?}");
        assert!(session.contextual_order(&[1], 3).is_none());
        assert!(session.contextual_order(&[1, 2], 2).is_none());
        let mut input = Input {
            selected: vec![1, 4],
            ..Default::default()
        };
        let poses = [pose(1, 200, 200), pose(2, 450, 200), pose(3, 350, 100),
                     pose(4, 100, 100), pose(5, 750, 500)];
        input.down(450, 200);
        let order = input.release_gated(
            450, 200, false, false, &st, &poses, Some((6, 2)), Some(&session), &|_, _| true,
        ).unwrap();
        assert!(matches!(&order, Request::Board { ids, target: 2 } if ids == &[1]));
        assert!(matches!(session.dispatch(order), BattleResponse::State { .. }));
        assert!(session.contextual_order(&[4], 2).is_none());
    }

    #[test]
    fn garrison_issues_after_board_before_engineer_keeps_attack() {
        let (session, st) = session_with_neutral_shelter();
        let BattleResponse::State { units, .. } = &st else {
            panic!("state");
        };
        // Map DTO poses: GI at (100,100), shelter at (500,500), eng at (150,150), enemy yard far.
        let mut gi = units.iter().find(|u| u.id == 1).expect("gi").clone();
        gi.type_id = Some("GI".into());
        let mut shelter = units.iter().find(|u| u.id == 3).expect("civh").clone();
        shelter.type_id = Some("CIVH".into());
        let mut eng = units.iter().find(|u| u.id == 4).expect("eng").clone();
        eng.type_id = Some("ENG".into());
        let enemy = with_type(unit(9, SIDE_ENEMY, KIND_BASE, 20, 20), "NACNST");
        let dto = vec![gi, shelter.clone(), eng, enemy];
        let poses = vec![
            pose(1, 100, 100),
            pose(3, 500, 500),
            pose(4, 150, 150),
            pose(9, 700, 500),
        ];
        let st = state(dto);
        let feet = |_: i32, _: i32| true;

        assert!(session.can_garrison(&[1], 3));

        // Occupier + neutral shelter → Garrison (session admission).
        let mut input = Input {
            selected: vec![1],
            ..Default::default()
        };
        input.down(500, 500);
        let r = input.release_gated(
            500,
            500,
            false,
            false,
            &st,
            &poses,
            None,
            Some(&session),
            &feet,
        );
        assert!(matches!(
            r,
            Some(Request::Garrison {
                ids,
                target: 3
            }) if ids == vec![1]
        ));

        // Without session, same click must not invent Garrison.
        let mut bare = Input {
            selected: vec![1],
            ..Default::default()
        };
        bare.down(500, 500);
        let r = bare.release_gated(
            500,
            500,
            false,
            false,
            &st,
            &poses,
            Some((6, 6)),
            None,
            &feet,
        );
        assert!(
            !matches!(r, Some(Request::Garrison { .. })),
            "no session → no Garrison, got {r:?}"
        );

        // GI + hostile building keeps Attack ahead of any garrison path.
        let mut atk = Input {
            selected: vec![1],
            ..Default::default()
        };
        atk.down(700, 500);
        let r = atk.release_gated(
            700,
            500,
            false,
            false,
            &st,
            &poses,
            None,
            Some(&session),
            &feet,
        );
        assert!(matches!(
            r,
            Some(Request::Attack {
                ids,
                target: 9
            }) if ids == vec![1]
        ));
    }
}
