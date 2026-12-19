//! Building cash wells and house self-heal. Bonus fields parse once at start.

use std::collections::{BTreeMap, HashMap};

#[cfg(test)]
use rera21_sim::battle::SIDE_ENEMY;
use rera21_sim::battle::{Battle, KIND_BASE, KIND_INFANTRY, KIND_TANK, SIDE_NEUTRAL, SIDE_PLAYER};

use super::UnitMeta;
use crate::rules::{Sections, eq_key, parse_bool, parse_i32_floor, parse_number};

/// Upper bound for self-heal frame intervals after trunc.
const MAX_FRAMES: u32 = 1_000_000;
/// Upper bound for self-heal HP amount after trunc.
const MAX_HEAL_AMOUNT: i32 = 10_000;
/// Upper bound for per-building heal gain stacks.
const MAX_GAIN: u32 = 255;
/// Upper bound for cash startup / amount / delay after trunc.
const MAX_CASH: u32 = 1_000_000_000;

#[derive(Clone, Copy, Debug)]
struct CashRules {
    startup: u32,
    amount: u32,
    /// Periodic delay; `0` is illegal and must not spam amount.
    delay: u32,
}

#[derive(Clone, Copy, Debug, Default)]
struct TypeBonus {
    cash: Option<CashRules>,
    infantry_gain: u32,
    units_gain: u32,
}

/// Mobile type flags for house self-heal arm selection (parsed once).
/// AircraftTypes never receive house self-heal; Organic vehicles use the infantry arm.
#[derive(Clone, Copy, Debug, Default)]
struct MobileTraits {
    organic: bool,
    aircraft: bool,
}

#[derive(Clone, Copy, Debug)]
struct Well {
    side: u8,
    active: bool,
    cooldown: u32,
    rules: CashRules,
    /// Positive startup waiting to grant after a neutral→owner transition.
    pending_startup: u32,
    /// After neutral capture, skip one periodic pass so amount waits a full delay.
    hold_periodic: bool,
    /// Last `sync_wells` epoch that observed this well (stale → retain drop).
    epoch: u32,
}

/// Copy view returned from cache resolve (storage keeps a separate type key).
#[derive(Clone, Copy, Debug)]
struct ResolvedView {
    bonus: TypeBonus,
    mobile: MobileTraits,
}

#[derive(Clone, Debug)]
struct ResolvedEntry {
    bonus: TypeBonus,
    mobile: MobileTraits,
    /// Last sync/heal epoch that touched this cache row.
    epoch: u32,
    /// Lowercased type id used to build this row (same-id morph invalidates).
    type_key: Option<Box<str>>,
}

#[derive(Clone, Copy, Debug)]
struct HealRules {
    infantry_frames: u32,
    infantry_amount: i32,
    unit_frames: u32,
    unit_amount: i32,
}

impl Default for HealRules {
    fn default() -> Self {
        Self {
            infantry_frames: 1000,
            infantry_amount: 1,
            unit_frames: 1000,
            unit_amount: 1,
        }
    }
}

/// Per-session oil income + house self-heal. Built once at start; `tick` each economy frame.
#[derive(Default)]
pub(super) struct Facilities {
    /// Lowercased type id → building bonus fields (parsed once).
    types: HashMap<String, TypeBonus>,
    /// Lowercased vehicle / aircraft type id → organic / aircraft flags (parsed once).
    mobile: HashMap<String, MobileTraits>,
    /// Living cash wells by unit id (BTree for stable grant order).
    wells: BTreeMap<u32, Well>,
    /// Cached bonus + mobile traits per unit id (avoids per-tick case folding).
    resolved: BTreeMap<u32, ResolvedEntry>,
    /// Reused heal target buffer (cleared after each heal pass).
    heal_targets: Vec<(u32, i32)>,
    heal: HealRules,
    any_cash: bool,
    any_heal: bool,
    /// Bumped on well sync / heal-only prune; stamps wells / resolved for O(n) retain.
    sync_epoch: u32,
}

impl Facilities {
    /// Parse building bonus fields once; seed wells from the opening roster.
    pub(super) fn new(
        sections: Option<&Sections>,
        battle: &Battle,
        meta: &HashMap<u32, UnitMeta>,
    ) -> Self {
        let mut fac = Self::default();
        if let Some(sections) = sections {
            fac.ingest(sections);
        }
        fac.sync_wells(battle, meta);
        fac
    }

    /// One economy step: oil income + stacked self-heal. Returns side-1 oil credits this frame.
    /// Test / legacy adapter over [`Self::tick_by_side`].
    #[cfg(test)]
    pub(super) fn tick(&mut self, battle: &mut Battle, meta: &HashMap<u32, UnitMeta>) -> u32 {
        let mut income = [0u32; 256];
        self.tick_by_side(battle, meta, &mut income);
        income[usize::from(SIDE_ENEMY)]
    }

    /// Multi-side oil + heal. Player grants hit the ledger; other combatants add into `income[side]`.
    pub(super) fn tick_by_side(
        &mut self,
        battle: &mut Battle,
        meta: &HashMap<u32, UnitMeta>,
        income: &mut [u32; 256],
    ) {
        let tick = battle.tick_count();
        let oil = self.any_cash;
        let heal = self.heal_due(tick);
        if !oil && !heal {
            return;
        }

        if oil {
            self.sync_wells(battle, meta);
            self.tick_wells(battle, income);
        }
        if heal {
            self.tick_heal(battle, meta, tick);
        }
    }

    fn ingest(&mut self, sections: &Sections) {
        // One lowercase section index for warmup (avoids per-building linear scans).
        let mut index: HashMap<String, &[(String, String)]> = HashMap::new();
        for (k, v) in sections.iter() {
            let key = k.trim().to_ascii_lowercase();
            index.entry(key).or_insert(v.as_slice());
        }
        self.heal = parse_heal_rules_indexed(&index);
        let mut building_ids: Vec<String> = Vec::new();
        if let Some(list) = index.get("buildingtypes") {
            for (_k, name) in *list {
                let id = name.trim();
                if id.is_empty() {
                    continue;
                }
                building_ids.push(id.to_ascii_lowercase());
            }
        }
        for id in building_ids {
            let bonus = parse_type_bonus_indexed(&index, &id);
            if bonus.cash.is_some() {
                self.any_cash = true;
            }
            if bonus.infantry_gain > 0 || bonus.units_gain > 0 {
                self.any_heal = true;
            }
            if bonus.cash.is_some() || bonus.infantry_gain > 0 || bonus.units_gain > 0 {
                self.types.insert(id, bonus);
            }
        }
        // Vehicle / Aircraft type flags once — house heal arms never re-scan rules.
        ingest_mobile_list(&mut self.mobile, &index, "vehicletypes", false);
        ingest_mobile_list(&mut self.mobile, &index, "aircrafttypes", true);
    }

    fn heal_due(&self, tick: u32) -> bool {
        if !self.any_heal {
            return false;
        }
        let h = &self.heal;
        let inf = h.infantry_frames > 0 && h.infantry_amount > 0 && tick % h.infantry_frames == 0;
        let unt = h.unit_frames > 0 && h.unit_amount > 0 && tick % h.unit_frames == 0;
        inf || unt
    }

    fn lookup_bonus(&self, type_id: &str) -> Option<TypeBonus> {
        if self.types.is_empty() {
            return None;
        }
        if let Some(b) = self.types.get(type_id) {
            return Some(*b);
        }
        let key = type_id.to_ascii_lowercase();
        self.types.get(&key).copied()
    }

    fn lookup_mobile(&self, type_id: &str) -> MobileTraits {
        if self.mobile.is_empty() {
            return MobileTraits::default();
        }
        if let Some(m) = self.mobile.get(type_id) {
            return *m;
        }
        let key = type_id.to_ascii_lowercase();
        self.mobile.get(&key).copied().unwrap_or_default()
    }

    fn resolve(&mut self, id: u32, type_id: Option<&str>) -> ResolvedView {
        let epoch = self.sync_epoch;
        // Same unit id may morph (deploy.rs keeps id, swaps type_id).
        if let Some(entry) = self.resolved.get_mut(&id) {
            if type_keys_equal(entry.type_key.as_deref(), type_id) {
                entry.epoch = epoch;
                return ResolvedView {
                    bonus: entry.bonus,
                    mobile: entry.mobile,
                };
            }
        }
        let bonus = type_id
            .and_then(|tid| self.lookup_bonus(tid))
            .unwrap_or_default();
        let mobile = type_id
            .map(|tid| self.lookup_mobile(tid))
            .unwrap_or_default();
        // Allocate lowercased key only on first insert / type change.
        let type_key = type_id.map(|tid| Box::<str>::from(tid.to_ascii_lowercase()));
        self.resolved.insert(
            id,
            ResolvedEntry {
                bonus,
                mobile,
                epoch,
                type_key,
            },
        );
        ResolvedView { bonus, mobile }
    }

    /// Align well map with living buildings; handle spawn / capture / loss / death.
    fn sync_wells(&mut self, battle: &Battle, meta: &HashMap<u32, UnitMeta>) {
        if !self.any_cash {
            return;
        }
        let epoch = self.sync_epoch.wrapping_add(1);
        self.sync_epoch = epoch;

        // Single roster pass: living buildings resolve + sync wells; non-buildings only
        // bump cache epoch (no type compare / meta lookup) so retain drops the dead.
        for unit in battle.units() {
            if unit.hp <= 0 {
                continue;
            }
            if unit.kind != KIND_BASE {
                if let Some(entry) = self.resolved.get_mut(&unit.id) {
                    entry.epoch = epoch;
                }
                continue;
            }
            let tid = meta.get(&unit.id).and_then(|m| m.type_id.as_deref());
            let bonus = self.resolve(unit.id, tid).bonus;
            let Some(rules) = bonus.cash else {
                continue;
            };
            let side = unit.side;
            let owned = battle.is_combatant(side);
            match self.wells.get_mut(&unit.id) {
                None => {
                    // Spawn / newly observed: owned wells active, first tick may pay amount.
                    self.wells.insert(
                        unit.id,
                        Well {
                            side,
                            active: owned,
                            cooldown: 0,
                            rules,
                            pending_startup: 0,
                            hold_periodic: false,
                            epoch,
                        },
                    );
                }
                Some(well) => {
                    well.epoch = epoch;
                    let prev = well.side;
                    if prev == SIDE_NEUTRAL && owned {
                        // Neutral → combatant: startup + full delay before amount.
                        well.active = true;
                        well.cooldown = rules.delay;
                        well.pending_startup = if rules.startup > 0 { rules.startup } else { 0 };
                        well.hold_periodic = true;
                        well.side = side;
                        well.rules = rules;
                    } else if !owned {
                        // Lost to neutral / ally / other: stop rewards.
                        well.active = false;
                        well.pending_startup = 0;
                        well.hold_periodic = false;
                        well.side = side;
                        well.rules = rules;
                    } else if battle.is_combatant(prev) && prev != side {
                        // Transfer between combatants: keep producing for new owner, no startup.
                        well.active = true;
                        well.side = side;
                        well.rules = rules;
                        well.pending_startup = 0;
                        well.hold_periodic = false;
                    } else {
                        well.side = side;
                        well.rules = rules;
                    }
                }
            }
        }
        self.wells.retain(|_, w| w.epoch == epoch);
        self.resolved.retain(|_, e| e.epoch == epoch);
    }

    fn tick_wells(&mut self, battle: &mut Battle, income: &mut [u32; 256]) {
        // Stable BTree id order; side already synced — no per-well unit find.
        for well in self.wells.values_mut() {
            let side = well.side;
            if !battle.is_combatant(side) {
                well.active = false;
                well.pending_startup = 0;
                well.hold_periodic = false;
                continue;
            }
            if !well.active {
                continue;
            }

            // Startup from neutral capture (positive only).
            if well.pending_startup > 0 {
                let startup = well.pending_startup;
                well.pending_startup = 0;
                credit_side(battle, income, side, startup);
            }
            // Capture frame holds periodic so amount waits a full delay.
            if well.hold_periodic {
                well.hold_periodic = false;
                continue;
            }

            let rules = well.rules;
            // Illegal delay or non-positive amount: never spam periodic income.
            if rules.amount == 0 || rules.delay == 0 {
                continue;
            }
            if well.cooldown > 0 {
                well.cooldown -= 1;
            }
            if well.cooldown == 0 {
                well.cooldown = rules.delay;
                credit_side(battle, income, side, rules.amount);
            }
        }
    }

    fn tick_heal(&mut self, battle: &mut Battle, meta: &HashMap<u32, UnitMeta>, tick: u32) {
        let h = self.heal;
        // Interval 0 / amount 0 pauses that arm (RepairRules trunc defaults still apply at parse).
        let heal_inf =
            h.infantry_frames > 0 && h.infantry_amount > 0 && tick % h.infantry_frames == 0;
        let heal_unt = h.unit_frames > 0 && h.unit_amount > 0 && tick % h.unit_frames == 0;
        if !heal_inf && !heal_unt {
            return;
        }

        // Heal-only sessions never enter sync_wells; prune dead/missing rows on the
        // same roster passes below (no extra collection scan per tick).
        let prune = !self.any_cash;
        if prune {
            self.sync_epoch = self.sync_epoch.wrapping_add(1);
        }
        let epoch = self.sync_epoch;

        // Living, Ready (no buildup), owned combatant buildings only — stack gains per side.
        let mut infantry_gain = [0u32; 256];
        let mut units_gain = [0u32; 256];
        let mut any_gain = false;
        for unit in battle.units() {
            if unit.hp <= 0 || unit.kind != KIND_BASE {
                continue;
            }
            if !battle.is_combatant(unit.side) {
                continue;
            }
            let tid = meta.get(&unit.id).and_then(|m| m.type_id.as_deref());
            // Resolve before Ready gate so heal-only prune keeps living buildup rows.
            let bonus = self.resolve(unit.id, tid).bonus;
            // BuildStatus.Ready ↔ no in-progress buildup window.
            if battle.buildup(unit.id).is_some() {
                continue;
            }
            let si = usize::from(unit.side);
            if bonus.infantry_gain > 0 {
                infantry_gain[si] = infantry_gain[si].saturating_add(bonus.infantry_gain);
                any_gain = true;
            }
            if bonus.units_gain > 0 {
                units_gain[si] = units_gain[si].saturating_add(bonus.units_gain);
                any_gain = true;
            }
        }
        if !any_gain {
            if prune {
                self.resolved.retain(|_, e| e.epoch == epoch);
            }
            return;
        }

        // Collect (id, amount) then apply — heal_mobile mutates; skip full-HP / dead via API.
        self.heal_targets.clear();
        for unit in battle.units() {
            if unit.hp <= 0 {
                continue;
            }
            if !battle.is_combatant(unit.side) {
                continue;
            }
            let si = usize::from(unit.side);
            let amount = match unit.kind {
                KIND_INFANTRY if heal_inf && infantry_gain[si] > 0 => {
                    h.infantry_amount.saturating_mul(infantry_gain[si] as i32)
                }
                KIND_TANK => {
                    let tid = meta.get(&unit.id).and_then(|m| m.type_id.as_deref());
                    let mobile = self.resolve(unit.id, tid).mobile;
                    // Aircraft types never receive house self-heal.
                    if mobile.aircraft {
                        0
                    } else if mobile.organic {
                        // Organic vehicles share the infantry arm / interval / amount.
                        if heal_inf && infantry_gain[si] > 0 {
                            h.infantry_amount.saturating_mul(infantry_gain[si] as i32)
                        } else {
                            0
                        }
                    } else if heal_unt && units_gain[si] > 0 {
                        h.unit_amount.saturating_mul(units_gain[si] as i32)
                    } else {
                        0
                    }
                }
                _ => 0,
            };
            if amount > 0 {
                self.heal_targets.push((unit.id, amount));
            }
        }
        for &(id, amount) in &self.heal_targets {
            // Heal adds absolute hit points, not a percent of max HP.
            // No-op at full HP, dead, or non-mobile.
            let _ = battle.heal_mobile(id, amount);
        }
        self.heal_targets.clear();
        if prune {
            self.resolved.retain(|_, e| e.epoch == epoch);
        }
    }
}

/// Cached key is lowercased; compare to raw type id without allocating.
fn type_keys_equal(cached: Option<&str>, type_id: Option<&str>) -> bool {
    match (cached, type_id) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.len() == b.len()
                && a.bytes()
                    .zip(b.bytes())
                    .all(|(x, y)| x == y.to_ascii_lowercase())
        }
        _ => false,
    }
}

/// Player oil hits the ledger; other combatants accumulate by raw side.
fn credit_side(battle: &mut Battle, income: &mut [u32; 256], side: u8, amount: u32) {
    if amount == 0 {
        return;
    }
    if side == SIDE_PLAYER {
        battle.grant(amount);
        return;
    }
    let i = usize::from(side);
    if i < income.len() {
        income[i] = income[i].saturating_add(amount);
    }
}

fn section_value_indexed<'a>(
    index: &HashMap<String, &'a [(String, String)]>,
    section_lower: &str,
    key: &str,
) -> Option<&'a str> {
    let entries = *index.get(section_lower)?;
    entries
        .iter()
        .rev()
        .find(|(k, _)| eq_key(k, key))
        .map(|(_, v)| v.as_str())
}

fn ingest_mobile_list(
    mobile: &mut HashMap<String, MobileTraits>,
    index: &HashMap<String, &[(String, String)]>,
    list_key: &str,
    aircraft_list: bool,
) {
    let Some(list) = index.get(list_key) else {
        return;
    };
    for (_k, name) in *list {
        let id = name.trim();
        if id.is_empty() {
            continue;
        }
        let key = id.to_ascii_lowercase();
        let organic = section_value_indexed(index, &key, "Organic")
            .map(|v| parse_bool(v, false))
            .unwrap_or(false);
        let entry = mobile.entry(key).or_default();
        if organic {
            entry.organic = true;
        }
        if aircraft_list {
            entry.aircraft = true;
        }
    }
}

fn parse_heal_rules_indexed(index: &HashMap<String, &[(String, String)]>) -> HealRules {
    let mut heal = HealRules::default();
    if let Some(v) = section_value_indexed(index, "general", "SelfHealInfantryFrames") {
        heal.infantry_frames = clamp_u32_trunc(v, 1000, MAX_FRAMES);
    }
    if let Some(v) = section_value_indexed(index, "general", "SelfHealInfantryAmount") {
        heal.infantry_amount = clamp_i32_trunc(v, 1, MAX_HEAL_AMOUNT);
    }
    if let Some(v) = section_value_indexed(index, "general", "SelfHealUnitFrames") {
        heal.unit_frames = clamp_u32_trunc(v, 1000, MAX_FRAMES);
    }
    if let Some(v) = section_value_indexed(index, "general", "SelfHealUnitAmount") {
        heal.unit_amount = clamp_i32_trunc(v, 1, MAX_HEAL_AMOUNT);
    }
    heal
}

fn parse_type_bonus_indexed(
    index: &HashMap<String, &[(String, String)]>,
    type_id_lower: &str,
) -> TypeBonus {
    let Some(entries) = index.get(type_id_lower).copied() else {
        return TypeBonus::default();
    };

    let mut startup = None;
    let mut amount = None;
    let mut delay = None;
    let mut infantry_gain = 0u32;
    let mut units_gain = 0u32;
    let mut saw_cash = false;
    for (k, v) in entries {
        if eq_key(k, "ProduceCashStartup") {
            saw_cash = true;
            startup = Some(clamp_u32_trunc(v, 0, MAX_CASH));
        } else if eq_key(k, "ProduceCashAmount") {
            saw_cash = true;
            amount = Some(clamp_u32_trunc(v, 0, MAX_CASH));
        } else if eq_key(k, "ProduceCashDelay") {
            saw_cash = true;
            delay = Some(clamp_u32_trunc(v, 0, MAX_CASH));
        } else if eq_key(k, "InfantryGainSelfHeal") {
            infantry_gain = clamp_u32_trunc(v, 0, MAX_GAIN);
        } else if eq_key(k, "UnitsGainSelfHeal") {
            units_gain = clamp_u32_trunc(v, 0, MAX_GAIN);
        }
    }

    let cash = if saw_cash {
        Some(CashRules {
            startup: startup.unwrap_or(0),
            amount: amount.unwrap_or(0),
            delay: delay.unwrap_or(0),
        })
    } else {
        None
    };
    TypeBonus {
        cash,
        infantry_gain,
        units_gain,
    }
}

fn clamp_u32_trunc(raw: &str, default: u32, max: u32) -> u32 {
    match parse_number(raw) {
        None => default,
        Some(n) => {
            let v = n.trunc() as i64;
            if v <= 0 {
                0
            } else if v as u64 >= u64::from(max) {
                max
            } else {
                v as u32
            }
        }
    }
}

fn clamp_i32_trunc(raw: &str, default: i32, max: i32) -> i32 {
    match parse_i32_floor(raw) {
        None => default,
        Some(v) => v.clamp(0, max),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rera21_sim::battle::{SIDE_ALLY, Unit, UnitSpec};
    use std::collections::BTreeMap;

    fn meta_entry(id: u32, type_id: &str) -> (u32, UnitMeta) {
        (
            id,
            UnitMeta {
                type_id: Some(type_id.to_string()),
                max_hp: None,
                sight: None,
            },
        )
    }

    fn insert_meta(map: &mut HashMap<u32, UnitMeta>, id: u32, type_id: &str) {
        let (k, v) = meta_entry(id, type_id);
        map.insert(k, v);
    }

    fn open_battle(units: Vec<Unit>) -> Battle {
        let w = 12;
        let h = 12;
        let blocked = vec![false; (w * h) as usize];
        let mut battle = Battle::new(w, h, units, blocked);
        battle.set_campaign(true);
        battle.set_economy(1000);
        battle
    }

    fn open_skirmish(units: Vec<Unit>, seats: &[(u8, u8)]) -> Battle {
        let w = 12;
        let h = 12;
        let blocked = vec![false; (w * h) as usize];
        let mut battle = Battle::new(w, h, units, blocked);
        assert!(battle.set_skirmish_teams(seats));
        battle.set_economy(1000);
        battle
    }

    fn mobile_spec(max_hp: i32) -> UnitSpec {
        UnitSpec {
            max_hp,
            targets: 1,
            range_256: 256,
            damage: 0,
            rof: 1,
            speed: 4,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    /// Hospital / heal building: legal unarmed bind so ownership transfer cannot fire.
    fn hospital_spec() -> UnitSpec {
        UnitSpec {
            max_hp: 800,
            targets: 0,
            range_256: 0,
            damage: 0,
            rof: 0,
            speed: 0,
            armor: 0,
            verses: [0; 11],
            secondary: None,
        }
    }

    /// Heal buildings only — no ProduceCash* — so `any_cash` stays false.
    fn heal_only_sections() -> Sections {
        let mut sections: Sections = BTreeMap::new();
        sections.insert(
            "BuildingTypes".into(),
            vec![("0".into(), "HOSP".into()), ("1".into(), "FIX".into())],
        );
        sections.insert(
            "HOSP".into(),
            vec![
                ("Strength".into(), "800".into()),
                ("InfantryGainSelfHeal".into(), "1".into()),
            ],
        );
        sections.insert(
            "FIX".into(),
            vec![
                ("Strength".into(), "800".into()),
                ("UnitsGainSelfHeal".into(), "1".into()),
            ],
        );
        sections.insert(
            "VehicleTypes".into(),
            vec![("0".into(), "MTNK".into()), ("1".into(), "DOGGIE".into())],
        );
        sections.insert("MTNK".into(), vec![("Strength".into(), "240".into())]);
        sections.insert(
            "DOGGIE".into(),
            vec![
                ("Strength".into(), "240".into()),
                ("Organic".into(), "yes".into()),
            ],
        );
        sections.insert("AircraftTypes".into(), vec![("0".into(), "ORCA".into())]);
        sections.insert("ORCA".into(), vec![("Strength".into(), "240".into())]);
        sections.insert(
            "General".into(),
            vec![
                ("SelfHealInfantryFrames".into(), "2".into()),
                ("SelfHealInfantryAmount".into(), "3".into()),
                ("SelfHealUnitFrames".into(), "2".into()),
                ("SelfHealUnitAmount".into(), "5".into()),
            ],
        );
        sections
    }

    fn cash_sections(delay: &str, amount: &str, startup: &str) -> Sections {
        let mut sections: Sections = BTreeMap::new();
        sections.insert(
            "BuildingTypes".into(),
            vec![
                ("0".into(), "OILX".into()),
                ("1".into(), "HOSP".into()),
                ("2".into(), "FIX".into()),
            ],
        );
        sections.insert(
            "OILX".into(),
            vec![
                ("Strength".into(), "800".into()),
                ("ProduceCashStartup".into(), startup.into()),
                ("ProduceCashAmount".into(), amount.into()),
                ("ProduceCashDelay".into(), delay.into()),
            ],
        );
        sections.insert(
            "HOSP".into(),
            vec![
                ("Strength".into(), "800".into()),
                ("InfantryGainSelfHeal".into(), "1".into()),
            ],
        );
        sections.insert(
            "FIX".into(),
            vec![
                ("Strength".into(), "800".into()),
                ("UnitsGainSelfHeal".into(), "1".into()),
            ],
        );
        sections.insert(
            "VehicleTypes".into(),
            vec![("0".into(), "MTNK".into()), ("1".into(), "DOGGIE".into())],
        );
        sections.insert("MTNK".into(), vec![("Strength".into(), "240".into())]);
        sections.insert(
            "DOGGIE".into(),
            vec![
                ("Strength".into(), "240".into()),
                ("Organic".into(), "yes".into()),
            ],
        );
        sections.insert("AircraftTypes".into(), vec![("0".into(), "ORCA".into())]);
        sections.insert("ORCA".into(), vec![("Strength".into(), "240".into())]);
        sections.insert(
            "General".into(),
            vec![
                ("SelfHealInfantryFrames".into(), "2".into()),
                ("SelfHealInfantryAmount".into(), "3".into()),
                ("SelfHealUnitFrames".into(), "2".into()),
                ("SelfHealUnitAmount".into(), "5".into()),
            ],
        );
        sections
    }

    fn heal_sections(inf_frames: &str, unit_frames: &str) -> Sections {
        let mut sections = cash_sections("99", "0", "0");
        sections.insert(
            "General".into(),
            vec![
                ("SelfHealInfantryFrames".into(), inf_frames.into()),
                ("SelfHealInfantryAmount".into(), "3".into()),
                ("SelfHealUnitFrames".into(), unit_frames.into()),
                ("SelfHealUnitAmount".into(), "5".into()),
            ],
        );
        sections
    }

    fn hp_of(b: &Battle, id: u32) -> i32 {
        b.units().iter().find(|u| u.id == id).unwrap().hp
    }

    #[test]
    fn empty_sections_fast_path_returns_zero() {
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 5,
                y: 5,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let meta = HashMap::new();
        let mut fac = Facilities::new(None, &b, &meta);
        assert_eq!(fac.tick(&mut b, &meta), 0);
        assert_eq!(b.credits(), 1000);
    }

    #[test]
    fn owned_oil_first_tick_pays_amount_without_startup() {
        let sections = cash_sections("5", "75", "1000");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 8,
                y: 8,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "OILX");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        let enemy = fac.tick(&mut b, &meta);
        assert_eq!(enemy, 0);
        assert_eq!(b.credits(), 1075, "first frame periodic only");
    }

    #[test]
    fn enemy_oil_returns_income_without_player_grant() {
        let sections = cash_sections("5", "40", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 2, "OILX");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        let enemy = fac.tick(&mut b, &meta);
        assert_eq!(enemy, 40);
        assert_eq!(b.credits(), 1000);
    }

    #[test]
    fn illegal_delay_does_not_spam_amount() {
        let sections = cash_sections("0", "90", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 8,
                y: 8,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "OILX");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        for _ in 0..4 {
            b.tick();
            let _ = fac.tick(&mut b, &meta);
        }
        assert_eq!(b.credits(), 1000, "delay 0 must not repeat amount");
    }

    #[test]
    fn neutral_capture_pays_startup_then_amount_after_full_delay() {
        let sections = cash_sections("3", "50", "200");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_NEUTRAL,
                x: 2,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 2, "OILX");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        assert_eq!(fac.tick(&mut b, &meta), 0);
        assert_eq!(b.credits(), 1000, "neutral well pays nothing");

        assert!(!b.scenario_transfer(&[2], SIDE_PLAYER).is_empty());
        b.tick();
        assert_eq!(fac.tick(&mut b, &meta), 0);
        assert_eq!(b.credits(), 1200, "startup on capture");

        // Full delay (3) ticks before first amount.
        for step in 0..3 {
            b.tick();
            let _ = fac.tick(&mut b, &meta);
            if step < 2 {
                assert_eq!(b.credits(), 1200, "no amount before full delay");
            } else {
                assert_eq!(b.credits(), 1250, "amount after complete delay");
            }
        }
    }

    #[test]
    fn destroy_stops_oil_income() {
        let sections = cash_sections("1", "30", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 8,
                y: 8,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "OILX");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(b.credits(), 1030);
        b.scenario_destroy(&[1]);
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(b.credits(), 1030, "dead well stops");
    }

    #[test]
    fn transfer_to_ally_stops_rewards() {
        let sections = cash_sections("1", "25", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 1,
                y: 1,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 8,
                y: 8,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "OILX");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        let after_pay = b.credits();
        assert!(after_pay > 1000);
        assert!(!b.scenario_transfer(&[1], SIDE_ALLY).is_empty());
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(b.credits(), after_pay, "ally owner stops oil");
    }

    #[test]
    fn new_building_mid_fight_starts_oil() {
        let sections = cash_sections("4", "15", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        assert_eq!(fac.tick(&mut b, &meta), 0);
        assert_eq!(b.credits(), 1000);

        assert!(b.reinforce(Unit {
            id: 3,
            side: SIDE_PLAYER,
            x: 2,
            y: 2,
            hp: 800,
            kind: KIND_BASE,
        }));
        insert_meta(&mut meta, 3, "OILX");
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(b.credits(), 1015, "new owned well pays first frame");
    }

    #[test]
    fn self_heal_stacks_and_skips_neutral() {
        let sections = cash_sections("99", "0", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 4,
                side: SIDE_NEUTRAL,
                x: 4,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 5,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HOSP");
        insert_meta(&mut meta, 2, "HOSP");
        assert!(b.configure(3, mobile_spec(100)));
        assert!(b.configure(4, mobile_spec(100)));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick(); // tick=1 — not due
        let _ = fac.tick(&mut b, &meta);
        let hp_before = b.units().iter().find(|u| u.id == 3).unwrap().hp;
        b.tick(); // tick=2 — due
        let _ = fac.tick(&mut b, &meta);
        let hp_after = b.units().iter().find(|u| u.id == 3).unwrap().hp;
        assert!(hp_after > hp_before, "stacked infantry heal");
        assert_eq!(hp_after - hp_before, 6, "amount 3 × gain 2");
        let neutral_hp = b.units().iter().find(|u| u.id == 4).unwrap().hp;
        assert_eq!(neutral_hp, 40, "side 3 not healed");
    }

    #[test]
    fn heal_not_due_fast_path_with_only_heal_types() {
        let mut sections = cash_sections("99", "0", "0");
        sections.insert("OILX".into(), vec![("Strength".into(), "800".into())]);
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 8,
                y: 8,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HOSP");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick(); // tick=1, frames=2 → not due
        assert_eq!(fac.tick(&mut b, &meta), 0);
    }

    #[test]
    fn multi_ai_oil_credits_raw_sides_independently() {
        let sections = cash_sections("5", "40", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 3,
                y: 3,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: 4,
                x: 6,
                y: 6,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 4,
                side: 4,
                x: 7,
                y: 6,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_skirmish(units, &[(0, 0), (1, 0), (4, 0)]);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 2, "OILX");
        insert_meta(&mut meta, 3, "OILX");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        let mut income = [0u32; 256];
        b.tick();
        fac.tick_by_side(&mut b, &meta, &mut income);
        assert_eq!(b.credits(), 1000, "AI oil must not grant the player");
        assert_eq!(income[1], 40);
        assert_eq!(income[4], 40);
        assert_eq!(income[0], 0);
    }

    #[test]
    fn multi_ai_heal_stacks_only_own_side() {
        let sections = cash_sections("99", "0", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: 4,
                x: 2,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: 4,
                x: 3,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 4,
                side: SIDE_ENEMY,
                x: 8,
                y: 8,
                hp: 40,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_skirmish(units, &[(0, 0), (1, 0), (4, 0)]);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 2, "HOSP");
        assert!(b.configure(3, mobile_spec(100)));
        assert!(b.configure(4, mobile_spec(100)));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        let mut income = [0u32; 256];
        b.tick(); // tick=1 — not due
        fac.tick_by_side(&mut b, &meta, &mut income);
        let side4_before = b.units().iter().find(|u| u.id == 3).unwrap().hp;
        let side1_before = b.units().iter().find(|u| u.id == 4).unwrap().hp;
        b.tick(); // tick=2 — due
        fac.tick_by_side(&mut b, &meta, &mut income);
        let side4_after = b.units().iter().find(|u| u.id == 3).unwrap().hp;
        let side1_after = b.units().iter().find(|u| u.id == 4).unwrap().hp;
        assert_eq!(
            side4_after - side4_before,
            3,
            "side-4 hospital heals side-4 only"
        );
        assert_eq!(side1_after, side1_before, "side-1 gains no foreign heal");
    }

    #[test]
    fn multi_ai_transfer_keeps_oil_for_new_combatant() {
        // Explicit seats reject campaign scenario_transfer; share one Facilities
        // across two reachable frames that keep oil id=2 with a real new owner.
        let sections = cash_sections("1", "25", "0");
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 2, "OILX");
        let seats = [(0, 0), (1, 0), (4, 0)];

        let units_old = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: 4,
                x: 8,
                y: 8,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b_old = open_skirmish(units_old, &seats);
        let mut fac = Facilities::new(Some(&sections), &b_old, &meta);
        let mut income = [0u32; 256];
        b_old.tick();
        fac.tick_by_side(&mut b_old, &meta, &mut income);
        assert_eq!(income[1], 25);
        assert_eq!(income[4], 0);

        let units_new = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: 4,
                x: 2,
                y: 2,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: 4,
                x: 8,
                y: 8,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 4,
                side: SIDE_ENEMY,
                x: 6,
                y: 6,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b_new = open_skirmish(units_new, &seats);
        income = [0u32; 256];
        b_new.tick();
        fac.tick_by_side(&mut b_new, &meta, &mut income);
        assert_eq!(income[1], 0, "former owner stops receiving");
        assert_eq!(income[4], 25, "transfer keeps producing for side 4");
        assert_eq!(b_new.credits(), 1000);
    }

    #[test]
    fn heal_ignores_buildup_until_ready_then_heals() {
        let sections = cash_sections("99", "0", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 2,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HOSP");
        assert!(b.configure(2, mobile_spec(100)));
        assert!(b.begin_buildup(1, 3));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);

        // Frames=2: due on tick 2 while hospital still expanding → no heal.
        b.tick(); // 1
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // 2
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 2), 40, "buildup hospital must not contribute");
        assert!(b.buildup(1).is_some());

        // Advance past buildup window (start T0 total 3 → ready after tick where elapsed>3).
        b.tick(); // 3, elapsed=3 still waiting
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // 4, elapsed=4 > 3 → Ready; frames=2 due
        let _ = fac.tick(&mut b, &meta);
        assert!(b.buildup(1).is_none(), "hospital ready");
        assert_eq!(
            hp_of(&b, 2),
            43,
            "ready hospital heals on infantry interval"
        );
    }

    #[test]
    fn heal_follows_ownership_transfer_and_skips_foreign() {
        let sections = cash_sections("99", "0", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_ENEMY,
                x: 8,
                y: 8,
                hp: 40,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HOSP");
        assert!(b.configure(1, hospital_spec()), "unarmed hospital bind");
        assert!(b.configure(2, mobile_spec(100)));
        assert!(b.configure(3, mobile_spec(100)));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick(); // 1
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // 2 due
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 2), 43, "own infantry healed");
        assert_eq!(hp_of(&b, 3), 40, "foreign infantry untouched");

        assert!(!b.scenario_transfer(&[1], SIDE_ENEMY).is_empty());
        b.tick(); // 3
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // 4 due
        let _ = fac.tick(&mut b, &meta);
        assert!(b.shots().is_empty(), "unarmed hospital must not fire");
        assert_eq!(hp_of(&b, 2), 43, "after transfer former owner stops");
        assert_eq!(hp_of(&b, 3), 43, "new owner infantry receives heal");
    }

    #[test]
    fn heal_skips_full_hp_and_stops_when_facility_dies() {
        let sections = cash_sections("99", "0", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 4,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HOSP");
        assert!(b.configure(2, mobile_spec(100)));
        assert!(b.configure(3, mobile_spec(100)));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // due
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 2), 100, "full HP is a no-op");
        assert_eq!(hp_of(&b, 3), 43, "damaged still heals");

        b.scenario_destroy(&[1]);
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // would be due
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 3), 43, "dead hospital stops stacking heal");
    }

    #[test]
    fn heal_infantry_and_unit_intervals_independent() {
        let sections = heal_sections("2", "3");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 4,
                side: SIDE_PLAYER,
                x: 3,
                y: 0,
                hp: 40,
                kind: KIND_TANK,
            },
            Unit {
                id: 5,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HOSP");
        insert_meta(&mut meta, 2, "FIX");
        insert_meta(&mut meta, 4, "MTNK");
        assert!(b.configure(3, mobile_spec(100)));
        assert!(b.configure(4, mobile_spec(240)));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);

        // tick 1: neither due
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 3), 40);
        assert_eq!(hp_of(&b, 4), 40);

        // tick 2: infantry due only
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 3), 43, "infantry interval 2");
        assert_eq!(hp_of(&b, 4), 40, "unit interval 3 not due");

        // tick 3: unit due only
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 3), 43, "infantry not due on 3");
        assert_eq!(hp_of(&b, 4), 45, "unit amount 5 × gain 1");
    }

    #[test]
    fn organic_vehicle_uses_infantry_arm_not_units() {
        let sections = heal_sections("2", "99");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 0,
                hp: 40,
                kind: KIND_TANK,
            },
            Unit {
                id: 4,
                side: SIDE_PLAYER,
                x: 3,
                y: 0,
                hp: 40,
                kind: KIND_TANK,
            },
            Unit {
                id: 5,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HOSP");
        insert_meta(&mut meta, 2, "FIX");
        insert_meta(&mut meta, 3, "DOGGIE");
        insert_meta(&mut meta, 4, "MTNK");
        assert!(b.configure(3, mobile_spec(240)));
        assert!(b.configure(4, mobile_spec(240)));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // infantry due; unit frames=99 not due
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 3), 43, "Organic tank uses infantry amount×gain");
        assert_eq!(hp_of(&b, 4), 40, "normal tank waits for unit interval");
    }

    #[test]
    fn aircraft_type_excluded_from_house_heal() {
        let sections = heal_sections("2", "2");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: 40,
                kind: KIND_TANK,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 0,
                hp: 40,
                kind: KIND_TANK,
            },
            Unit {
                id: 4,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "FIX");
        insert_meta(&mut meta, 2, "ORCA");
        insert_meta(&mut meta, 3, "MTNK");
        assert!(b.configure(2, mobile_spec(240)));
        assert!(b.configure(3, mobile_spec(240)));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // both intervals due
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 2), 40, "AircraftTypes never house-heal");
        assert_eq!(hp_of(&b, 3), 45, "ordinary vehicle still healed");
    }

    /// Absolute HP step — same delta under different Strength caps.
    #[test]
    fn heal_applies_absolute_hp_not_percent_of_max() {
        let sections = cash_sections("99", "0", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 0,
                hp: 40,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 4,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HOSP");
        assert!(b.configure(1, hospital_spec()));
        assert!(b.configure(2, mobile_spec(100)));
        assert!(b.configure(3, mobile_spec(200)));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // due: amount 3 × gain 1
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 2), 43, "max 100 gains absolute +3");
        assert_eq!(hp_of(&b, 3), 43, "max 200 gains the same absolute +3");
    }

    /// Same unit id morph must drop stale bonus / mobile traits (deploy keeps id).
    #[test]
    fn resolve_invalidates_cache_when_type_id_morphs() {
        let sections = heal_sections("2", "2");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_PLAYER,
                x: 2,
                y: 0,
                hp: 40,
                kind: KIND_TANK,
            },
            Unit {
                id: 4,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "HOSP");
        insert_meta(&mut meta, 2, "FIX");
        insert_meta(&mut meta, 3, "MTNK");
        assert!(b.configure(1, hospital_spec()));
        assert!(b.configure(2, hospital_spec()));
        assert!(b.configure(3, mobile_spec(240)));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // both arms due
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 3), 45, "MTNK uses units arm (+5)");

        // Same id → Organic vehicle: infantry arm only (+3), not stale units traits.
        insert_meta(&mut meta, 3, "DOGGIE");
        b.tick(); // 3 — neither interval? frames=2 due on even
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // 4 due
        let before = hp_of(&b, 3);
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(
            hp_of(&b, 3) - before,
            3,
            "morphed DOGGIE must use infantry amount, not cached MTNK units arm"
        );
    }

    /// Without oil wells, heal ticks must drop resolved rows for vanished units.
    #[test]
    fn heal_only_clears_resolved_when_unit_disappears() {
        let sections = heal_only_sections();
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 800,
                kind: KIND_BASE,
            },
            Unit {
                id: 3,
                side: SIDE_ENEMY,
                x: 9,
                y: 9,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 4,
                side: SIDE_PLAYER,
                x: 1,
                y: 0,
                hp: 40,
                kind: KIND_TANK,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "FIX");
        insert_meta(&mut meta, 4, "ORCA");
        assert!(b.configure(1, hospital_spec()));
        assert!(b.configure(4, mobile_spec(240)));
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        assert!(!fac.any_cash, "fixture must exercise heal-only prune");
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // due — caches FIX + ORCA rows
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 4), 40, "aircraft excluded");
        assert!(
            fac.resolved.contains_key(&4),
            "tank row cached on heal pass"
        );

        b.scenario_destroy(&[4]);
        meta.remove(&4);
        // tick 3 not due — no prune yet; tick 4 due drops the missing id.
        b.tick();
        let _ = fac.tick(&mut b, &meta);
        assert!(
            fac.resolved.contains_key(&4),
            "stale row waits for heal-due prune"
        );
        b.tick(); // 4 due
        let _ = fac.tick(&mut b, &meta);
        assert!(
            !fac.resolved.contains_key(&4),
            "heal-only due tick must drop vanished unit cache"
        );
        assert!(fac.resolved.contains_key(&1), "living hospital row kept");

        // Reuse max id 4 as ordinary tank; cleared cache must not keep aircraft flag.
        assert!(b.reinforce(Unit {
            id: 4,
            side: SIDE_PLAYER,
            x: 1,
            y: 0,
            hp: 40,
            kind: KIND_TANK,
        }));
        insert_meta(&mut meta, 4, "MTNK");
        assert!(b.configure(4, mobile_spec(240)));
        b.tick(); // 5 not due
        let _ = fac.tick(&mut b, &meta);
        b.tick(); // 6 due
        let _ = fac.tick(&mut b, &meta);
        assert_eq!(hp_of(&b, 4), 45, "reused id heals as MTNK after prune");
    }

    /// Legacy `tick` adapter matches `tick_by_side` side-1 slot (test-only path).
    #[test]
    fn legacy_tick_matches_side1_income_slot() {
        let sections = cash_sections("5", "40", "0");
        let units = vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 2, "OILX");
        let mut fac = Facilities::new(Some(&sections), &b, &meta);
        b.tick();
        let via_legacy = fac.tick(&mut b, &meta);

        let mut b2 = open_battle(vec![
            Unit {
                id: 1,
                side: SIDE_PLAYER,
                x: 0,
                y: 0,
                hp: 100,
                kind: KIND_INFANTRY,
            },
            Unit {
                id: 2,
                side: SIDE_ENEMY,
                x: 4,
                y: 4,
                hp: 800,
                kind: KIND_BASE,
            },
        ]);
        let mut fac2 = Facilities::new(Some(&sections), &b2, &meta);
        let mut income = [0u32; 256];
        b2.tick();
        fac2.tick_by_side(&mut b2, &meta, &mut income);
        assert_eq!(via_legacy, income[usize::from(SIDE_ENEMY)]);
        assert_eq!(via_legacy, 40);
        assert_eq!(b.credits(), 1000);
        assert_eq!(b2.credits(), 1000);
    }
}
