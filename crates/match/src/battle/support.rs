//! Player paradrop support powers: catalog, ownership sync, charge, and flight drive.

mod flights;

use std::collections::{BTreeMap, HashMap};

use rera21_sim::battle::{Battle, KIND_BASE, SIDE_PLAYER};
use serde::Serialize;

use self::flights::Flights;
use super::UnitMeta;
use crate::rules::{
    Rules, Sections, clamp_name, eq_key, parse_bool, parse_i32_floor, parse_number,
};

/// In-flight paradrop descent markers for the battle snapshot ABI.
pub use flights::DescentView;

/// Cap on indexed paradrop superweapons from `SuperWeaponTypes`.
const MAX_SUPPORT: usize = 64;
/// Expanded infantry payload hard cap (per activation).
const MAX_DROP: usize = 32;
/// `RechargeTime` minutes → ticks (`60 * 15`).
const TICKS_PER_MINUTE: u32 = 900;
/// Upper bound for minutes before tick multiply saturates.
const MAX_RECHARGE_MINUTES: f64 = 4_772_183.0;
/// Scratch cap for allocation-free building-id lookup. Longer ids compare in place.
const GRANT_KEY_CAP: usize = 256;

const _: () = assert!(MAX_SUPPORT <= u64::BITS as usize);

/// One HUD / snapshot entry for an owned paradrop support power.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct SupportView {
    pub key: String,
    pub kind: &'static str,
    pub icon: String,
    pub remaining: u32,
    pub total: u32,
    pub ready: bool,
    pub paused: bool,
}

#[derive(Clone, Debug)]
struct WeaponDef {
    key: String,
    icon: String,
    total: u32,
    is_powered: bool,
    /// `Type=AmerParaDrop` uses Amer squads; otherwise faction Ally/Sov/Yuri.
    amer: bool,
}

#[derive(Clone, Debug)]
struct Charge {
    remaining: u32,
    ready: bool,
    paused: bool,
}

/// Per-session paradrop support. `sync` owns grants; `tick` charges + flights.
#[derive(Default)]
pub(super) struct Support {
    /// `SuperWeaponTypes` order among accepted paradrop weapons.
    catalog: Vec<WeaponDef>,
    /// Lowercased weapon id → catalog index.
    by_id: HashMap<String, usize>,
    /// Lowercased building type → catalog indices from SuperWeapon / SuperWeapon2.
    building_grants: HashMap<String, Vec<usize>>,
    /// Expanded infantry type ids for `Type=ParaDrop` (faction squad).
    squad_faction: Vec<String>,
    /// Expanded infantry type ids for `Type=AmerParaDrop`.
    squad_amer: Vec<String>,
    /// Owned charges keyed by catalog index (BTree → stable view order).
    owned: BTreeMap<usize, Charge>,
    flights: Flights,
}

impl Support {
    /// Parse `SuperWeaponTypes` / building mounts / General paradrop lists once.
    pub(super) fn new(sections: Option<&Sections>, faction: u8) -> Self {
        let mut support = Self::default();
        let Some(sections) = sections else {
            return support;
        };
        let index = section_index(sections);
        support.ingest_weapons(&index);
        support.ingest_buildings(&index);
        support.squad_faction = expand_faction_squad(&index, faction);
        support.squad_amer = expand_named_squad(&index, "AmerParaDropInf", "AmerParaDropNum");
        support
    }

    /// Refresh ownership from living player non-mind-controlled buildings.
    /// Does not advance charge timers; applies power pause/resume only.
    /// Granted indices are a `u64` bitset (catalog cap is 64) so order stays deterministic
    /// and `sync` does not allocate a set or a folded type id.
    pub(super) fn sync(&mut self, battle: &Battle, meta: &HashMap<u32, UnitMeta>, powered: bool) {
        if self.catalog.is_empty() {
            self.owned.clear();
            return;
        }

        let mut granted = 0u64;
        // Scratch outside the building loop: no String per building, no struct Default for [u8;N].
        let mut lower_buf = [0u8; GRANT_KEY_CAP];
        for unit in battle.units() {
            if unit.hp <= 0 || unit.kind != KIND_BASE || unit.side != SIDE_PLAYER {
                continue;
            }
            if battle.is_controlled(unit.id) {
                continue;
            }
            let Some(type_id) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
                continue;
            };
            let Some(indices) = lookup_grants(&self.building_grants, type_id, &mut lower_buf)
            else {
                continue;
            };
            for &idx in indices {
                if idx < MAX_SUPPORT {
                    granted |= 1u64 << idx;
                }
            }
        }

        self.owned
            .retain(|idx, _| *idx < MAX_SUPPORT && (granted & (1u64 << *idx)) != 0);
        let mut bits = granted;
        while bits != 0 {
            let idx = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            if idx >= self.catalog.len() {
                continue;
            }
            let is_powered = self.catalog[idx].is_powered;
            let total = self.catalog[idx].total;
            match self.owned.get_mut(&idx) {
                Some(charge) => apply_power(charge, is_powered, powered),
                None => {
                    let mut charge = Charge {
                        remaining: total,
                        ready: false,
                        paused: false,
                    };
                    apply_power(&mut charge, is_powered, powered);
                    self.owned.insert(idx, charge);
                }
            }
        }
    }

    /// Advance charge on non-paused owned powers, then drive active flights.
    pub(super) fn tick(
        &mut self,
        battle: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) {
        for charge in self.owned.values_mut() {
            if charge.paused {
                continue;
            }
            if charge.remaining > 0 {
                charge.remaining -= 1;
            }
            if !charge.ready && charge.remaining == 0 {
                charge.ready = true;
            }
        }
        self.flights.tick(battle, rules, meta, next_id);
    }

    /// Fire a ready owned paradrop at `(x, y)`. Resets only after a successful launch.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn activate(
        &mut self,
        key: &str,
        x: i32,
        y: i32,
        battle: &mut Battle,
        rules: &Rules,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) -> bool {
        let Some(&idx) = self.by_id.get(&key.to_ascii_lowercase()) else {
            return false;
        };
        let Some(charge) = self.owned.get(&idx) else {
            return false;
        };
        if charge.paused || !charge.ready || charge.remaining != 0 {
            return false;
        }

        let amer = self.catalog[idx].amer;
        let total = self.catalog[idx].total;
        let infantry = {
            let raw = if amer {
                self.squad_amer.as_slice()
            } else {
                self.squad_faction.as_slice()
            };
            legal_infantry(raw, rules)
        };
        if infantry.is_empty() {
            return false;
        }

        let Some(host) = grant_host(battle, meta, &self.building_grants, idx) else {
            return false;
        };

        if !self
            .flights
            .launch(host, (x, y), &infantry, battle, rules, meta, next_id)
        {
            return false;
        }

        if let Some(charge) = self.owned.get_mut(&idx) {
            charge.remaining = total;
            charge.ready = false;
        }
        true
    }

    /// Stable owned views; `None` when empty (caller omits JSON field).
    pub(super) fn view(&self) -> Option<Box<[SupportView]>> {
        if self.owned.is_empty() {
            return None;
        }
        let mut out = Vec::with_capacity(self.owned.len());
        for (&idx, charge) in &self.owned {
            let def = &self.catalog[idx];
            out.push(SupportView {
                key: def.key.clone(),
                kind: "paradrop",
                icon: def.icon.clone(),
                remaining: charge.remaining,
                total: def.total,
                ready: charge.ready && !charge.paused,
                paused: charge.paused,
            });
        }
        Some(out.into_boxed_slice())
    }

    /// Active player descents; `None` when empty (caller omits JSON field).
    pub(super) fn descents(&self) -> Option<Box<[DescentView]>> {
        self.flights.descents()
    }

    fn ingest_weapons(&mut self, index: &HashMap<String, &[(String, String)]>) {
        let Some(list) = index.get("superweapontypes") else {
            return;
        };
        for (_k, name) in *list {
            if self.catalog.len() >= MAX_SUPPORT {
                break;
            }
            let id = name.trim();
            if id.is_empty() {
                continue;
            }
            let lower = id.to_ascii_lowercase();
            if self.by_id.contains_key(&lower) {
                continue;
            }
            let Some(entries) = index.get(lower.as_str()) else {
                continue;
            };
            let type_raw = entry_value(entries, "Type").unwrap_or("");
            let amer = if eq_key(type_raw, "AmerParaDrop") {
                true
            } else if eq_key(type_raw, "ParaDrop") {
                false
            } else {
                continue;
            };
            let total = entry_value(entries, "RechargeTime")
                .and_then(minutes_to_ticks)
                .unwrap_or(0);
            let icon = entry_value(entries, "SidebarImage")
                .map(|v| clamp_name(v.trim()))
                .unwrap_or_default();
            let is_powered = entry_value(entries, "IsPowered")
                .map(|v| parse_bool(v, true))
                .unwrap_or(true);
            let idx = self.catalog.len();
            self.catalog.push(WeaponDef {
                key: clamp_name(id),
                icon,
                total,
                is_powered,
                amer,
            });
            self.by_id.insert(lower, idx);
        }
    }

    fn ingest_buildings(&mut self, index: &HashMap<String, &[(String, String)]>) {
        if self.catalog.is_empty() {
            return;
        }
        let Some(list) = index.get("buildingtypes") else {
            return;
        };
        for (_k, name) in *list {
            let id = name.trim();
            if id.is_empty() {
                continue;
            }
            let lower = id.to_ascii_lowercase();
            let Some(entries) = index.get(lower.as_str()) else {
                continue;
            };
            let mut granted = Vec::new();
            for field in ["SuperWeapon", "SuperWeapon2"] {
                let Some(raw) = entry_value(entries, field) else {
                    continue;
                };
                let Some(idx) = weapon_name_index(&self.by_id, raw) else {
                    continue;
                };
                if !granted.contains(&idx) {
                    granted.push(idx);
                }
            }
            if !granted.is_empty() {
                self.building_grants.insert(lower, granted);
            }
        }
    }
}

/// Case-insensitive grant lookup. Keys are stored lowercased; the scratch buffer
/// avoids `to_ascii_lowercase` when the live type id is not already that key.
fn lookup_grants<'a>(
    grants: &'a HashMap<String, Vec<usize>>,
    type_id: &str,
    lower: &mut [u8; GRANT_KEY_CAP],
) -> Option<&'a [usize]> {
    if type_id.is_empty() {
        return None;
    }
    if let Some(found) = grants.get(type_id) {
        return Some(found.as_slice());
    }
    let bytes = type_id.as_bytes();
    if bytes.len() > GRANT_KEY_CAP {
        return grants
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(type_id))
            .map(|(_, indices)| indices.as_slice());
    }
    if !bytes.iter().any(|b| b.is_ascii_uppercase()) {
        return None;
    }
    for (i, &b) in bytes.iter().enumerate() {
        lower[i] = b.to_ascii_lowercase();
    }
    let key = std::str::from_utf8(&lower[..bytes.len()]).ok()?;
    grants.get(key).map(|indices| indices.as_slice())
}

fn apply_power(charge: &mut Charge, is_powered: bool, powered: bool) {
    if is_powered && !powered {
        charge.paused = true;
    } else {
        // Resume only clears the hold; `tick` marks ready when remaining hits 0.
        charge.paused = false;
    }
}

fn grant_host(
    battle: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    building_grants: &HashMap<String, Vec<usize>>,
    idx: usize,
) -> Option<u32> {
    let mut best = None;
    let mut lower = [0u8; GRANT_KEY_CAP];
    for unit in battle.units() {
        if unit.hp <= 0 || unit.kind != KIND_BASE || unit.side != SIDE_PLAYER {
            continue;
        }
        if battle.is_controlled(unit.id) {
            continue;
        }
        let Some(type_id) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        let Some(indices) = lookup_grants(building_grants, type_id, &mut lower) else {
            continue;
        };
        if !indices.contains(&idx) {
            continue;
        }
        best = Some(match best {
            Some(id) if id < unit.id => id,
            _ => unit.id,
        });
    }
    best
}

fn legal_infantry(raw: &[String], rules: &Rules) -> Vec<String> {
    let mut out = Vec::new();
    for id in raw {
        if out.len() >= MAX_DROP {
            break;
        }
        if rules.get(id).is_some_and(|t| t.kind == 0) {
            out.push(id.clone());
        }
    }
    out
}

fn weapon_name_index(by_id: &HashMap<String, usize>, raw: &str) -> Option<usize> {
    let name = raw.trim();
    if name.is_empty() || eq_key(name, "none") {
        return None;
    }
    by_id.get(&name.to_ascii_lowercase()).copied()
}

fn minutes_to_ticks(raw: &str) -> Option<u32> {
    let n = parse_number(raw)?;
    if !n.is_finite() || n < 0.0 {
        return None;
    }
    let minutes = n.min(MAX_RECHARGE_MINUTES);
    let ticks = (minutes * f64::from(TICKS_PER_MINUTE)).floor();
    if ticks <= 0.0 {
        Some(0)
    } else if ticks >= f64::from(u32::MAX) {
        Some(u32::MAX)
    } else {
        Some(ticks as u32)
    }
}

fn section_index(sections: &Sections) -> HashMap<String, &[(String, String)]> {
    let mut index = HashMap::with_capacity(sections.len());
    for (name, entries) in sections {
        index.insert(name.to_ascii_lowercase(), entries.as_slice());
    }
    index
}

fn entry_value<'a>(entries: &'a [(String, String)], key: &str) -> Option<&'a str> {
    entries
        .iter()
        .rev()
        .find(|(k, _)| eq_key(k, key))
        .map(|(_, v)| v.as_str())
}

fn expand_faction_squad(index: &HashMap<String, &[(String, String)]>, faction: u8) -> Vec<String> {
    match faction {
        0 => expand_named_squad(index, "AllyParaDropInf", "AllyParaDropNum"),
        1 => expand_named_squad(index, "SovParaDropInf", "SovParaDropNum"),
        2 => expand_named_squad(index, "YuriParaDropInf", "YuriParaDropNum"),
        _ => Vec::new(),
    }
}

fn expand_named_squad(
    index: &HashMap<String, &[(String, String)]>,
    inf_key: &str,
    num_key: &str,
) -> Vec<String> {
    let Some(general) = index.get("general") else {
        return Vec::new();
    };
    let infs = split_csv(entry_value(general, inf_key).unwrap_or(""));
    let nums = split_csv(entry_value(general, num_key).unwrap_or(""));
    let mut out = Vec::new();
    for (inf, num_raw) in infs.iter().zip(nums.iter()) {
        if out.len() >= MAX_DROP {
            break;
        }
        let n = match parse_i32_floor(num_raw) {
            Some(v) if v > 0 => v as u32,
            _ => continue,
        };
        let id = clamp_name(inf);
        if id.is_empty() {
            continue;
        }
        for _ in 0..n {
            if out.len() >= MAX_DROP {
                break;
            }
            out.push(id.clone());
        }
    }
    out
}

fn split_csv(raw: &str) -> Vec<String> {
    let trimmed = raw.trim().trim_end_matches(',');
    let mut out = Vec::new();
    for part in trimmed.split(',') {
        let p = part.trim();
        if !p.is_empty() {
            out.push(p.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rera21_sim::battle::{SIDE_ENEMY, Unit};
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

    fn para_sections(recharge: &str, is_powered: &str) -> Sections {
        let mut sections: Sections = BTreeMap::new();
        sections.insert(
            "SuperWeaponTypes".into(),
            vec![("0".into(), "ParaDrop".into())],
        );
        sections.insert(
            "ParaDrop".into(),
            vec![
                ("Type".into(), "ParaDrop".into()),
                ("RechargeTime".into(), recharge.into()),
                ("SidebarImage".into(), "PARAICON".into()),
                ("IsPowered".into(), is_powered.into()),
            ],
        );
        sections.insert(
            "BuildingTypes".into(),
            vec![("0".into(), "GAPAD".into()), ("1".into(), "NAPAD".into())],
        );
        sections.insert(
            "GAPAD".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("SuperWeapon".into(), "ParaDrop".into()),
            ],
        );
        sections.insert(
            "NAPAD".into(),
            vec![
                ("Strength".into(), "1000".into()),
                ("SuperWeapon2".into(), "ParaDrop".into()),
            ],
        );
        sections.insert("InfantryTypes".into(), vec![("0".into(), "E1".into())]);
        sections.insert("E1".into(), vec![("Strength".into(), "125".into())]);
        sections.insert(
            "General".into(),
            vec![
                ("AllyParaDropInf".into(), "E1".into()),
                ("AllyParaDropNum".into(), "2".into()),
                ("SovParaDropInf".into(), "E1".into()),
                ("SovParaDropNum".into(), "1".into()),
                ("YuriParaDropInf".into(), "E1".into()),
                ("YuriParaDropNum".into(), "1".into()),
                ("AmerParaDropInf".into(), "E1".into()),
                ("AmerParaDropNum".into(), "3".into()),
            ],
        );
        sections
    }

    fn player_pad(id: u32) -> Unit {
        Unit {
            id,
            side: SIDE_PLAYER,
            x: 1,
            y: 1,
            hp: 800,
            kind: KIND_BASE,
        }
    }

    fn foe(id: u32) -> Unit {
        Unit {
            id,
            side: SIDE_ENEMY,
            x: 10,
            y: 10,
            hp: 100,
            kind: 0,
        }
    }

    #[test]
    fn loss_removes_owned_support() {
        let sections = para_sections("1", "no");
        let units = vec![player_pad(1), foe(2)];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        let mut support = Support::new(Some(&sections), 0);
        support.sync(&b, &meta, true);
        let view = support.view().expect("granted");
        assert_eq!(view.len(), 1);
        assert_eq!(view[0].key, "ParaDrop");
        assert_eq!(view[0].total, 900);
        assert!(!view[0].ready);

        b.scenario_destroy(&[1]);
        support.sync(&b, &meta, true);
        assert!(support.view().is_none(), "destroyed pad withdraws power");
    }

    #[test]
    fn regrant_after_loss_restarts_full_charge() {
        let sections = para_sections("2", "no");
        let units = vec![player_pad(1), foe(9)];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        let mut support = Support::new(Some(&sections), 0);
        support.sync(&b, &meta, true);
        let mut next_id = 10;
        let rules = Rules::new(&sections);
        // Burn a few charge ticks so remaining is below total.
        for _ in 0..3 {
            support.tick(&mut b, &rules, &mut meta, &mut next_id);
        }
        let mid = support.view().unwrap()[0].remaining;
        assert!(mid < 1800 && mid > 0);

        b.scenario_destroy(&[1]);
        support.sync(&b, &meta, true);
        assert!(support.view().is_none());

        // reinforce requires id > max living (foe=9); id3 is rejected.
        assert!(b.reinforce(Unit {
            id: 10,
            side: SIDE_PLAYER,
            x: 2,
            y: 2,
            hp: 800,
            kind: KIND_BASE,
        }));
        insert_meta(&mut meta, 10, "NAPAD");
        support.sync(&b, &meta, true);
        let view = support.view().expect("re-granted");
        assert_eq!(view.len(), 1);
        assert_eq!(view[0].remaining, 1800, "fresh grant resets full charge");
        assert!(!view[0].ready);
        assert!(!view[0].paused);
    }

    #[test]
    fn power_outage_pauses_and_restore_resumes() {
        let sections = para_sections("1", "yes");
        let units = vec![player_pad(1), foe(2)];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        let mut support = Support::new(Some(&sections), 0);
        support.sync(&b, &meta, true);
        let rules = Rules::new(&sections);
        let mut next_id = 10;
        support.tick(&mut b, &rules, &mut meta, &mut next_id);
        let before = support.view().unwrap()[0].remaining;
        assert_eq!(before, 899);

        support.sync(&b, &meta, false);
        let paused = support.view().unwrap();
        assert!(paused[0].paused);
        assert!(!paused[0].ready);
        assert_eq!(paused[0].remaining, 899);

        support.tick(&mut b, &rules, &mut meta, &mut next_id);
        assert_eq!(
            support.view().unwrap()[0].remaining,
            899,
            "paused charge must not advance"
        );

        support.sync(&b, &meta, true);
        let resumed = support.view().unwrap();
        assert!(!resumed[0].paused);
        assert_eq!(resumed[0].remaining, 899);

        support.tick(&mut b, &rules, &mut meta, &mut next_id);
        assert_eq!(support.view().unwrap()[0].remaining, 898);
    }

    #[test]
    fn duplicate_buildings_merge_same_key() {
        let sections = para_sections("1", "no");
        let units = vec![
            player_pad(1),
            Unit {
                id: 2,
                side: SIDE_PLAYER,
                x: 3,
                y: 3,
                hp: 800,
                kind: KIND_BASE,
            },
            foe(9),
        ];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        insert_meta(&mut meta, 2, "NAPAD");
        let mut support = Support::new(Some(&sections), 0);
        support.sync(&b, &meta, true);
        assert_eq!(support.view().unwrap().len(), 1);

        b.scenario_destroy(&[1]);
        support.sync(&b, &meta, true);
        assert_eq!(
            support.view().unwrap().len(),
            1,
            "second grant keeps ownership"
        );
    }

    #[test]
    fn zero_recharge_ready_after_one_tick() {
        let sections = para_sections("0", "no");
        let units = vec![player_pad(1), foe(2)];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        let mut support = Support::new(Some(&sections), 0);
        support.sync(&b, &meta, true);
        assert!(!support.view().unwrap()[0].ready);
        let rules = Rules::new(&sections);
        let mut next_id = 10;
        support.tick(&mut b, &rules, &mut meta, &mut next_id);
        let view = support.view().unwrap();
        assert!(view[0].ready);
        assert_eq!(view[0].remaining, 0);
        assert_eq!(view[0].icon, "PARAICON");
    }

    #[test]
    fn activate_rejects_unready_without_reset() {
        let sections = para_sections("1", "no");
        let units = vec![player_pad(1), foe(2)];
        let mut b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        let mut support = Support::new(Some(&sections), 0);
        support.sync(&b, &meta, true);
        let rules = Rules::new(&sections);
        let mut next_id = 10;
        assert!(!support.activate("ParaDrop", 4, 4, &mut b, &rules, &mut meta, &mut next_id));
        assert_eq!(support.view().unwrap()[0].remaining, 900);
    }

    #[test]
    fn no_hardcoded_grant_without_building_field() {
        let mut sections = para_sections("1", "no");
        // Strip SuperWeapon from GAPAD — ownership must not appear.
        sections.insert("GAPAD".into(), vec![("Strength".into(), "1000".into())]);
        let units = vec![player_pad(1), foe(2)];
        let b = open_battle(units);
        let mut meta = HashMap::new();
        insert_meta(&mut meta, 1, "GAPAD");
        let mut support = Support::new(Some(&sections), 0);
        support.sync(&b, &meta, true);
        assert!(support.view().is_none());
    }
}
