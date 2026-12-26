//! Match-side rule assembly and parallel-module bind / tick glue.
//!
//! Translates once-parsed [`Rules`] into sim subsystem binds (warheads, sensors,
//! status, abilities, field) and drives their open + per-tick order from the
//! session. Combat / stance / lift / turret stay on [`super::configure_techno`];
//! this module owns the C1 parallel rows those helpers do not cover.
//!
//! Baseline: `GameObjectFactory` techno bind + `Game.update` trait order
//! (objects → traits / gas / mutations → triggers).
//!
//! [`Battle::tick`] already advances field / abilities / order queues
//! once. Match only prepares centers before the sim tick, then drains
//! side-effects once afterward — never a second `tick_field` / `tick_abilities`
//! / `tick_order_queues`.

use std::collections::HashMap;

use rera21_sim::battle::{
    Battle, CrateGrant, GasParticleView, KIND_BASE, KIND_INFANTRY, KIND_TANK, MOBILITY_FLY,
    MOBILITY_WATER, PowerupKind, SensorBind, StatusBind, WarheadEffects,
};
use rera21_sim::map::terrain::Grid as TerrainGrid;

use super::abilities::SessionAbilities;
use super::field::{FieldHost, FieldSink};
use super::vision::VisionBank;
use super::{Rules, Techno, UnitMeta};
use crate::rules::{AbilityProfile, WarheadProfile};

/// Humans / crates / seed captured at open for field rebinds.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FieldOpen {
    pub humans: u8,
    pub crates_appear: bool,
    pub seed: u32,
}

/// Player / seat context for ability crew tables and VisionBank layers.
#[derive(Clone, Debug, Default)]
pub struct BindContext {
    /// 0 Allied / 1 Soviet / 2 Yuri.
    pub faction: u8,
    /// Optional `[Countries]` id for side 0.
    pub country: Option<String>,
    /// Combatant sides that own a fog layer (skirmish seats / campaign 0+1).
    pub vision_sides: Vec<u8>,
    /// Map width / height for VisionBank (0 = skip bank).
    pub map_w: i32,
    pub map_h: i32,
    /// House power grid online at open.
    pub grid_powered: bool,
}

/// Session binder: abilities + field hosts and reusable scratch.
#[derive(Default)]
pub struct SessionBindings {
    pub abilities: SessionAbilities,
    pub field: FieldHost,
    /// Multi-faction fog layers (crate reveal / darkness by picker side).
    vision_bank: Option<VisionBank>,
    open: FieldOpen,
    ctx: BindContext,
    /// True after a successful [`Self::open`].
    live: bool,
    /// Building id → (wall, insignificant); stamped at bind (no per-tick rules string lookup).
    building_marks: HashMap<u32, (bool, bool)>,
    /// Reused crate-grant drain buffer (Battle::tick already ran `tick_field`).
    pub(super) grant_scratch: Vec<CrateGrant>,
    /// Reused gas-event drain (clears sim buffer; presentation optional).
    gas_scratch: Vec<GasParticleView>,
    /// ICBM crate sides pending Support gift (drained once per tick).
    icbm_pending: Vec<u8>,
}

impl SessionBindings {
    /// Open abilities + field for a prepared battle (start / restart).
    ///
    /// Order: ability globals + roster binds → field rules → unit rad flags.
    /// Overlays / smudges / bridges are optional and applied via [`Self::seed_field`].
    pub fn open(
        &mut self,
        battle: &mut Battle,
        rules: Option<&Rules>,
        meta: &HashMap<u32, UnitMeta>,
        open: FieldOpen,
    ) {
        let ctx = BindContext::default();
        let abilities =
            SessionAbilities::from_rules(rules, battle, ctx.faction, None, ctx.grid_powered);
        self.open_with_context(battle, rules, meta, open, ctx, abilities);
    }

    /// Open with faction / country / vision-bank / power-grid context.
    pub fn open_with_context(
        &mut self,
        battle: &mut Battle,
        rules: Option<&Rules>,
        meta: &HashMap<u32, UnitMeta>,
        open: FieldOpen,
        ctx: BindContext,
        abilities: SessionAbilities,
    ) {
        self.open = open;
        self.ctx = ctx;
        self.abilities = abilities;
        self.abilities.rebind_roster(battle, meta, rules);
        battle.detection_set_power(super::SIDE_PLAYER, self.ctx.grid_powered);
        self.field = FieldHost::bind(
            battle,
            rules,
            open.humans.max(1),
            open.crates_appear,
            open.seed,
        );
        self.field.bind_unit_flags(battle, meta, rules);
        self.vision_bank = if self.ctx.map_w > 0 && self.ctx.map_h > 0 {
            let mut bank = VisionBank::new(self.ctx.map_w, self.ctx.map_h);
            if self.ctx.vision_sides.is_empty() {
                let _ = bank.ensure(0);
            } else {
                for &side in &self.ctx.vision_sides {
                    let _ = bank.ensure(side);
                }
            }
            Some(bank)
        } else {
            None
        };
        self.live = true;
        let _ = battle.detection_set_power(0, self.ctx.grid_powered);
        if self.ctx.grid_powered {
            battle.detection_refresh_power(0);
        }
        // Prefer Rules MakeInfantry duration over the abilities stand-in when set.
        self.bind_mutation_duration(battle, rules);
    }

    /// Override mutation animation duration from [`Rules::mutation_duration`].
    /// No-op when rules omit a duration or the mutant type is unbound.
    pub fn bind_mutation_duration(&mut self, battle: &mut Battle, rules: Option<&Rules>) {
        if !self.live {
            return;
        }
        let Some(rules) = rules else {
            return;
        };
        let duration = self.field.mutation_duration(Some(rules));
        if duration == 0 {
            return;
        }
        let (packed, _) = self.abilities.mutation_bind();
        if packed == 0 {
            return;
        }
        battle.set_mutation_animation(packed, duration);
    }

    /// Bind imported theater surface into the sim terrain grid (opening path).
    ///
    /// `terrain` / `levels` are row-major `width × height`. Builds a fresh
    /// [`TerrainGrid`] and calls [`Battle::bind_terrain`]. Bridge / wall decks
    /// are applied afterward via [`Self::seed_field`].
    pub fn bind_terrain(
        &self,
        battle: &mut Battle,
        width: u16,
        height: u16,
        terrain: &[u8],
        levels: &[u8],
    ) -> bool {
        if !self.live {
            return false;
        }
        let Some(grid) = TerrainGrid::from_surface(width, height, terrain, levels) else {
            return false;
        };
        battle.bind_terrain(grid)
    }

    /// Authored map overlays / smudges / bridges after [`Self::open`].
    ///
    /// When `terrain` + `levels` match the battle cell count and no grid is
    /// bound yet, binds the imported surface first so bridge / wall overlays
    /// can stamp decks onto real land. Otherwise only seeds field pieces.
    pub fn seed_field(
        &self,
        battle: &mut Battle,
        width: u16,
        height: u16,
        terrain: &[u8],
        levels: &[u8],
        overlays: &[(i32, i32, u16, u8)],
        smudges: &[(i32, i32, u16, u8, u8, bool, bool)],
        bridges: &[(i32, i32, u16, u16)],
    ) {
        if !self.live {
            return;
        }
        if battle.terrain_grid().is_none() {
            let _ = self.bind_terrain(battle, width, height, terrain, levels);
        }
        self.field.seed_map(battle, overlays, smudges, bridges);
    }

    /// Bind one living unit after spawn / reinforce / capture.
    ///
    /// Assumes [`super::configure_techno`] (or equivalent combat bind) already ran.
    /// Applies warheads → sensors / gap / radar / psychic → ability row → rad flag.
    pub fn bind_unit(
        &mut self,
        battle: &mut Battle,
        rules: Option<&Rules>,
        meta: &HashMap<u32, UnitMeta>,
        id: u32,
    ) -> bool {
        if !self.live {
            return false;
        }
        let Some(unit) = super::unit_by_sorted_id(battle.units(), id)
            .filter(|u| u.hp > 0)
            .copied()
        else {
            self.building_marks.remove(&id);
            return false;
        };
        let side = unit.side;
        if let Some(rules) = rules {
            if let Some(techno) = meta
                .get(&id)
                .and_then(|m| m.type_id.as_deref())
                .and_then(|tid| rules.get(tid))
            {
                bind_warheads(battle, rules, techno, id);
                bind_sensors(battle, rules, techno, id, unit.kind);
                bind_status(battle, rules, techno, id);
                if let Some(spec) = rules.rad_deploy(techno) {
                    let _ = battle.configure_rad_deploy_256(
                        id,
                        spec.level,
                        spec.radius_256,
                        spec.fire_once,
                        spec.undeploy_delay,
                    );
                }
                if unit.kind == KIND_BASE {
                    self.building_marks
                        .insert(id, (techno.wall, techno.insignificant));
                } else {
                    self.building_marks.remove(&id);
                }
            } else if unit.kind == KIND_BASE {
                self.building_marks.insert(id, (false, false));
            } else {
                self.building_marks.remove(&id);
            }
        } else if unit.kind == KIND_BASE {
            self.building_marks.insert(id, (false, false));
        } else {
            self.building_marks.remove(&id);
        }
        self.abilities.bind_unit(battle, meta, rules, id, side)
    }

    /// Cached (wall, insignificant) for a building id; `(false, false)` when unknown.
    pub fn building_mark(&self, id: u32) -> (bool, bool) {
        self.building_marks
            .get(&id)
            .copied()
            .unwrap_or((false, false))
    }

    /// Return cached building marks, stamping once from rules when missing.
    /// Avoids per-tick string→rules lookups after the first observation.
    pub fn ensure_building_mark(
        &mut self,
        id: u32,
        kind: u8,
        meta: &HashMap<u32, UnitMeta>,
        rules: Option<&Rules>,
    ) -> (bool, bool) {
        if let Some(&flags) = self.building_marks.get(&id) {
            return flags;
        }
        if kind != KIND_BASE {
            return (false, false);
        }
        let flags = meta
            .get(&id)
            .and_then(|m| m.type_id.as_deref())
            .and_then(|tid| rules.and_then(|r| r.get(tid)))
            .map(|t| (t.wall, t.insignificant))
            .unwrap_or((false, false));
        self.building_marks.insert(id, flags);
        flags
    }

    /// Rebind the living roster (after mass spawn / tech rewrite).
    pub fn rebind_roster(
        &mut self,
        battle: &mut Battle,
        rules: Option<&Rules>,
        meta: &HashMap<u32, UnitMeta>,
    ) {
        if !self.live {
            return;
        }
        let ids: Vec<u32> = battle
            .units()
            .iter()
            .enumerate()
            .filter(|&(i, u)| u.hp > 0 && !battle.rocket_aircraft_at(i))
            .map(|(_, u)| u.id)
            .collect();
        for id in ids {
            let _ = self.bind_unit(battle, rules, meta, id);
        }
        self.field.bind_unit_flags(battle, meta, rules);
    }

    /// Before [`Battle::tick`]: refresh PowersUnit centers for the upcoming
    /// ability pass. Does not advance field / ability / order clocks.
    pub fn prepare_tick(
        &mut self,
        battle: &mut Battle,
        rules: Option<&Rules>,
        meta: &HashMap<u32, UnitMeta>,
        grid_powered: bool,
    ) {
        if !self.live {
            return;
        }
        let power_flipped = self.ctx.grid_powered != grid_powered;
        self.ctx.grid_powered = grid_powered;
        self.abilities
            .prepare_tick(battle, meta, rules, grid_powered);
        if power_flipped {
            battle.detection_refresh_power(0);
        }
    }

    /// After [`Battle::tick`]: drain field grants / gas once and capture ability
    /// pulses. Never re-enters `tick_field` / `tick_abilities` / order queues.
    pub fn settle_after_sim(
        &mut self,
        battle: &mut Battle,
        rules: Option<&Rules>,
        meta: &HashMap<u32, UnitMeta>,
        sink: &mut FieldSink<'_>,
        grid_powered: bool,
    ) {
        if !self.live {
            return;
        }
        self.ctx.grid_powered = grid_powered;
        self.drain_field_side_effects(battle, sink);
        self.abilities
            .settle_after_sim(battle, meta, rules, grid_powered);
    }

    /// Legacy alias for [`Self::settle_after_sim`] (no second field/ability tick).
    pub fn tick(
        &mut self,
        battle: &mut Battle,
        rules: Option<&Rules>,
        meta: &HashMap<u32, UnitMeta>,
        sink: &mut FieldSink<'_>,
    ) {
        self.settle_after_sim(battle, rules, meta, sink, self.ctx.grid_powered);
    }

    /// Same as [`Self::settle_after_sim`].
    pub fn tick_with_power(
        &mut self,
        battle: &mut Battle,
        rules: Option<&Rules>,
        meta: &HashMap<u32, UnitMeta>,
        sink: &mut FieldSink<'_>,
        grid_powered: bool,
    ) {
        self.settle_after_sim(battle, rules, meta, sink, grid_powered);
    }

    /// Drain ICBM crate sides queued during the last settle (plus any leftover
    /// FieldHost buffer from older paths).
    pub fn drain_icbm_gifts(&mut self) -> Vec<u8> {
        let mut out = core::mem::take(&mut self.icbm_pending);
        for side in self.field.drain_icbm_gifts() {
            if !out.contains(&side) {
                out.push(side);
            }
        }
        out
    }

    fn drain_field_side_effects(&mut self, battle: &mut Battle, sink: &mut FieldSink<'_>) {
        // Grants were produced by the single `tick_field` inside Battle::tick.
        self.grant_scratch.clear();
        battle.field_drain_crate_grants(&mut self.grant_scratch);
        for &g in &self.grant_scratch {
            apply_crate_grant(sink, &mut self.icbm_pending, g);
        }
        // Clear gas pulses so the sim buffer cannot grow unbounded.
        self.gas_scratch.clear();
        battle.field_drain_gas_events(&mut self.gas_scratch);
        self.gas_scratch.clear();
    }

    /// Forward CreateCrate mission / trigger.
    pub fn on_create_crate(&self, battle: &mut Battle, crate_type: u32, x: i32, y: i32) -> bool {
        self.field.on_create_crate(battle, crate_type, x, y)
    }

    /// Forward ClearAllSmudges.
    pub fn on_clear_smudges(&self, battle: &mut Battle) {
        self.field.on_clear_smudges(battle);
    }

    pub fn abilities(&self) -> &SessionAbilities {
        &self.abilities
    }

    pub fn abilities_mut(&mut self) -> &mut SessionAbilities {
        &mut self.abilities
    }

    pub fn field(&self) -> &FieldHost {
        &self.field
    }

    pub fn field_mut(&mut self) -> &mut FieldHost {
        &mut self.field
    }

    pub fn vision_bank(&self) -> Option<&VisionBank> {
        self.vision_bank.as_ref()
    }

    pub fn vision_bank_mut(&mut self) -> Option<&mut VisionBank> {
        self.vision_bank.as_mut()
    }

    /// Apply Reveal / Darkness to the picker side's fog layer (and return whether
    /// the local player layer was touched so the session DTO can refresh).
    pub fn apply_side_sight(&mut self, side: u8, reveal: bool) -> bool {
        let Some(bank) = self.vision_bank.as_mut() else {
            return side == 0;
        };
        let layer = bank.ensure(side);
        if reveal {
            layer.apply_effect(crate::mission::SightEffect::RevealAll);
        } else {
            layer.apply_effect(crate::mission::SightEffect::Reset);
        }
        side == 0
    }

    /// Alliance-form shared-vision merge (never a per-frame full copy).
    /// Call from the session only on alliance form / open seed — not every tick.
    pub fn sync_shared_vision(&mut self, viewer: u8, peers: &[u8]) -> bool {
        self.vision_bank
            .as_mut()
            .is_some_and(|bank| bank.sync_shared(viewer, peers))
    }

    pub fn player_faction(&self) -> u8 {
        self.ctx.faction
    }

    pub fn is_live(&self) -> bool {
        self.live
    }

    /// Drop hosts on session clear / failed restart keep-prior path is external.
    pub fn clear(&mut self) {
        self.abilities.clear();
        *self = Self::default();
    }
}

/// Apply one crate grant to the session sink (picker side only).
fn apply_crate_grant(sink: &mut FieldSink<'_>, icbm: &mut Vec<u8>, g: CrateGrant) {
    match g.kind {
        PowerupKind::Money => {
            (sink.add_credits)(g.side, g.data.max(0));
        }
        PowerupKind::Reveal => {
            (sink.reveal_map)(g.side);
        }
        PowerupKind::Darkness => {
            (sink.reset_shroud)(g.side);
        }
        PowerupKind::Tiberium => {
            let mut placed = 0u8;
            for dy in -2..=2 {
                for dx in -2..=2 {
                    if placed >= 6 {
                        return;
                    }
                    let x = i32::from(g.x).saturating_add(dx);
                    let y = i32::from(g.y).saturating_add(dy);
                    (sink.place_ore)(x, y, 3);
                    placed = placed.saturating_add(1);
                }
            }
        }
        PowerupKind::Icbm => {
            if !icbm.contains(&g.side) {
                icbm.push(g.side);
            }
        }
        PowerupKind::Unit => {} // Placement follows the field drain, before frame collection.
        PowerupKind::Veteran
        | PowerupKind::Cloak
        | PowerupKind::Invulnerability
        | PowerupKind::HealBase
        | PowerupKind::Armor
        | PowerupKind::Firepower
        | PowerupKind::Speed
        | PowerupKind::Explosion
        | PowerupKind::Napalm
        | PowerupKind::Gas => {
            // Applied inside sim `grant_powerup`.
        }
        _ => {}
    }
}

/// Map a rules warhead into sim special-effect bits.
pub fn warhead_effects(profile: &WarheadProfile) -> WarheadEffects {
    WarheadEffects {
        infantry_death: profile.infantry_death,
        prone_damage_1000: Some(profile.prone_damage_1000),
        mind_control: profile.mind_control,
        temporal: profile.temporal,
        parasite: profile.parasite,
        psychedelic: profile.psychedelic,
        psychic_damage: profile.psychic_damage,
        poison: profile.poison,
        ivan_bomb: profile.ivan_bomb,
        bomb_disarm: profile.bomb_disarm,
        electric_assault: profile.electric_assault,
        is_locomotor: profile.is_locomotor,
        sonic: profile.sonic,
        makes_disguise: profile.makes_disguise,
        causes_delay_kill: profile.causes_delay_kill,
        culling: profile.culling,
        rocker: profile.rocker,
        paralyzes: profile.paralyzes,
        delay_kill_frames: profile.delay_kill_frames,
        delay_kill_at_max_1000: profile.delay_kill_at_max_1000,
    }
}

/// Bind primary / secondary warhead specials for one techno.
pub fn bind_warheads(battle: &mut Battle, rules: &Rules, techno: &Techno, id: u32) {
    if let Some(profile) = rules.abilities(techno.index) {
        let drain = |name: &str| rules.weapon_flags(name).is_some_and(|f| f.drain_weapon);
        battle.configure_drain_weapon(
            id,
            drain(&profile.primary_weapon),
            drain(&profile.secondary_weapon),
        );
        battle.configure_area_deploy(id, profile.area_deploy);
    }
    if let Some(weapon) = techno.primary.as_ref() {
        if let Some(profile) = rules.warhead(&weapon.warhead) {
            let _ = battle.configure_warhead(id, 0, warhead_effects(profile));
        }
    }
    if let Some(weapon) = techno.secondary.as_ref() {
        if let Some(profile) = rules.warhead(&weapon.warhead) {
            let _ = battle.configure_warhead(id, 1, warhead_effects(profile));
        }
    }
}

/// Bind sensors / gap / radar / psychic from the ability profile.
pub fn bind_sensors(battle: &mut Battle, rules: &Rules, techno: &Techno, id: u32, kind: u8) {
    let Some(profile) = rules.abilities(techno.index) else {
        return;
    };
    let (fw, fh) = footprint_for(techno, kind);
    let sensors = profile.sensors || profile.sensor_array;
    let sensor_range = if profile.sensors_sight > 0 {
        profile.sensors_sight
    } else {
        techno.sight
    };
    let _ = battle.configure_sensors(
        id,
        SensorBind {
            sensors,
            sensor_range,
            detect_disguise: profile.detect_disguise,
            detect_disguise_range: profile.detect_disguise_range,
            needs_power: techno.special.powered,
            footprint_w: fw,
            footprint_h: fh,
        },
    );
    if kind == KIND_BASE {
        let _ = battle.configure_spy_sat(id, profile.spy_sat);
    }
    if profile.gap_generator && profile.gap_radius_cells > 0 {
        let _ = battle.configure_gap(id, profile.gap_radius_cells, profile.spy_sat);
    }
    if profile.radar {
        let _ = battle.configure_radar(id, true, false);
    }
    if profile.psychic_detection_radius > 0 {
        let _ = battle.configure_psychic(id, profile.psychic_detection_radius);
    }
}

/// Bind status / immunity profile used by warhead gates.
pub fn bind_status(battle: &mut Battle, rules: &Rules, techno: &Techno, id: u32) {
    let profile = rules
        .abilities(techno.index)
        .cloned()
        .unwrap_or_else(AbilityProfile::default);
    let _ = battle.configure_status(
        id,
        StatusBind {
            size: techno.size,
            parasiteable: profile.parasiteable,
            drainable: profile.drainable,
            warpable: profile.warpable,
            bombable: profile.bombable,
            organic: profile.organic,
            immune_psionics: profile.immune || techno.special.immune,
            immune_poison: profile.immune_to_poison,
        },
    );
    battle.configure_bomb_sight(id, profile.bomb_sight);
    battle.configure_drain_target(id, techno.refinery, techno.power > 0);
    if techno.kind == rera21_sim::battle::KIND_TANK {
        battle.configure_magnetic_motion(id, techno.lift_motion);
    }
    // Radiation immunity is a field row, not status — bind beside status.
    let _ = battle.field_set_rad_immune(id, profile.immune_to_radiation);
}

/// Human seat count for crate density (player + empty → 1).
pub fn human_seat_count(seats: &[(u8, u8)], campaign: bool) -> u8 {
    if campaign {
        return 1;
    }
    let humans = seats.iter().filter(|(_, cpu)| *cpu == 0).count();
    u8::try_from(humans.max(1)).unwrap_or(u8::MAX)
}

/// Ore / vein growth gates at session open.
///
/// Campaign mirrors Mission acts defaults (tiberium on / vein off) so actions
/// 85/86 can rewrite via [`super::harvest::Harvest::set_growth_flags`] each tick.
/// Skirmish uses `[MultiplayerDialogSettings].TiberiumGrows` (veins stay off).
pub fn growth_flags(rules: Option<&Rules>, campaign: bool) -> (bool, bool) {
    if campaign {
        return (true, false);
    }
    let tib = rules.map(|r| r.mp.tiberium_grows).unwrap_or(true);
    (tib, false)
}

/// Mineral growth pulse interval for harvest / field (Riparius.Growth / GrowthRate / 300).
pub fn mineral_growth_interval(rules: Option<&Rules>) -> u32 {
    rules
        .map(Rules::mineral_growth_interval)
        .unwrap_or(300)
        .max(1)
}

/// CratesAppear: campaign maps author crates via triggers; skirmish uses MpDialog
/// when present, otherwise defaults on.
pub fn crates_appear(rules: Option<&Rules>, campaign: bool) -> bool {
    if campaign {
        return false;
    }
    rules.map(|r| r.mp.crates).unwrap_or(true)
}

fn footprint_for(techno: &Techno, kind: u8) -> (i32, i32) {
    if kind == KIND_BASE {
        if let Some((w, h)) = techno.foundation {
            return (w.max(1), h.max(1));
        }
    }
    (1, 1)
}

/// Locomotor hint from mobility + scale.
pub fn loco_kind_for(techno: &Techno, kind: u8, mobility: u8) -> u8 {
    if mobility == MOBILITY_FLY {
        return 5; // Winged
    }
    if let Some(class) = techno.locomotor {
        return class as u8;
    }
    if mobility == MOBILITY_WATER {
        return 1;
    }
    match kind {
        KIND_INFANTRY => 0,
        KIND_TANK => 1,
        KIND_BASE => 0,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::WarheadProfile;

    #[test]
    fn warhead_effects_maps_special_flags() {
        let profile = WarheadProfile {
            mind_control: true,
            temporal: true,
            poison: true,
            paralyzes: 30,
            delay_kill_frames: 15,
            delay_kill_at_max_1000: 500,
            ..WarheadProfile::default()
        };
        let e = warhead_effects(&profile);
        assert!(e.mind_control);
        assert!(e.temporal);
        assert!(e.poison);
        assert_eq!(e.paralyzes, 30);
        assert_eq!(e.delay_kill_frames, 15);
        assert!(e.consumes_detonation());
    }

    #[test]
    fn human_seat_count_defaults() {
        assert_eq!(human_seat_count(&[], false), 1);
        assert_eq!(human_seat_count(&[(0, 0); 30], false), 30);
        assert_eq!(human_seat_count(&[(0, 0), (1, 1)], false), 1);
        assert_eq!(human_seat_count(&[(0, 0), (1, 0)], false), 2);
        assert_eq!(human_seat_count(&[(0, 0)], true), 1);
    }

    #[test]
    fn crates_appear_campaign_off() {
        assert!(!crates_appear(None, true));
        assert!(crates_appear(None, false));
    }

    #[test]
    fn growth_flags_default_tiberium_only() {
        assert_eq!(growth_flags(None, false), (true, false));
        assert_eq!(growth_flags(None, true), (true, false));
    }

    #[test]
    fn mineral_growth_interval_defaults_to_classic_pulse() {
        assert_eq!(mineral_growth_interval(None), 300);
    }
}
