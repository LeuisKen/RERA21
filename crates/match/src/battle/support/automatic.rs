//! House decisions for charged support powers, in rules-list order.
use super::{
    Battle, GRANT_KEY_CAP, HashMap, KIND_BASE, PowerKind, Rules, Support, UnitMeta, entry_value,
    lookup_type, parse_bool, parse_i32_floor, powers,
};
use crate::battle::live::LiveBattle;
use crate::battle::{SkirmishSeat, opponent::difficulty_row};
use rera21_sim::battle::{KIND_INFANTRY, MOBILITY_LAND};

type Cell = (i32, i32);
type Index<'a> = HashMap<String, &'a [(String, String)]>;
type Ranks = [i32; 3];

#[derive(Default)]
pub(super) struct Strategy {
    scores: HashMap<String, Ranks>,
    yards: std::collections::HashSet<String>,
    chance: Ranks,
    lifetime: u32,
    distance_sq: i64,
    defenders: Vec<Defender>,
    candidates: Vec<Cell>,
    counts: HashMap<(Cell, bool), usize>,
}

struct Defender {
    side: u8,
    chance: i32,
    alert: Option<(Cell, u32)>,
}

fn row(raw: Option<&str>) -> Ranks {
    let mut parts = raw
        .unwrap_or("")
        .split(',')
        .filter_map(|v| parse_i32_floor(v.trim()));
    let first = parts.next().unwrap_or_default();
    let second = parts.next().unwrap_or(first);
    [first, second, parts.next().unwrap_or(second)]
}

impl Strategy {
    pub(super) fn load(index: &Index<'_>) -> Self {
        let general = index.get("general").copied().unwrap_or_default();
        let get = |key| entry_value(general, key);
        let distance = i64::from(
            get("AISuperDefenseDistance")
                .and_then(parse_i32_floor)
                .unwrap_or_default()
                .clamp(0, u16::MAX.into()),
        ) * 256;
        let mut result = Self {
            chance: row(get("AISuperDefenseProbability")),
            lifetime: get("AISuperDefenseFrames")
                .and_then(parse_i32_floor)
                .unwrap_or_default()
                .max(0) as u32,
            distance_sq: distance * distance,
            ..Self::default()
        };
        let values = |key| row(get(key));
        let yard = values("AIIonCannonConYardValue");
        let factory = values("AIIonCannonWarFactoryValue");
        let power = values("AIIonCannonPowerValue");
        let defense = values("AIIonCannonBaseDefenseValue");
        let tech = values("AIIonCannonTechCenterValue");
        let engineer = values("AIIonCannonEngineerValue");
        let thief = values("AIIonCannonThiefValue");
        let miner = values("AIIonCannonHarvesterValue");
        let mcv = values("AIIonCannonMCVValue");
        let apc = values("AIIonCannonAPCValue");
        let techs = index
            .get("ai")
            .and_then(|s| entry_value(s, "BuildTech"))
            .unwrap_or("");
        for group in [
            "buildingtypes",
            "vehicletypes",
            "infantrytypes",
            "aircrafttypes",
        ] {
            for (_, name) in index.get(group).copied().unwrap_or_default() {
                let id = name.trim().to_ascii_lowercase();
                let Some(entries) = index.get(&id) else {
                    continue;
                };
                let field = |k| entry_value(entries, k).unwrap_or("").trim();
                let yes = |k| parse_bool(field(k), false);
                let positive = |k| parse_i32_floor(field(k)).is_some_and(|n| n > 0);
                let score = match group {
                    "buildingtypes" => {
                        if yes("ConstructionYard")
                            || field("Factory").eq_ignore_ascii_case("BuildingType")
                        {
                            result.yards.insert(id.clone());
                        }
                        if field("Factory").eq_ignore_ascii_case("BuildingType") {
                            yard
                        } else if field("Factory").eq_ignore_ascii_case("UnitType") && !yes("Naval")
                        {
                            factory
                        } else if positive("Power") {
                            power
                        } else if yes("IsBaseDefense") {
                            defense
                        } else if yes("IsPlug") {
                            values("AIIonCannonPlugValue")
                        } else if yes("IsTemple") {
                            values("AIIonCannonTempleValue")
                        } else if yes("HoverPad") {
                            values("AIIonCannonHelipadValue")
                        } else if techs.split(',').any(|s| s.trim().eq_ignore_ascii_case(&id)) {
                            tech
                        } else {
                            [4; 3]
                        }
                    }
                    "vehicletypes" if yes("Harvester") => miner,
                    "vehicletypes"
                        if result
                            .yards
                            .contains(&field("DeploysInto").to_ascii_lowercase()) =>
                    {
                        mcv
                    }
                    "vehicletypes" if positive("Passengers") => apc,
                    "infantrytypes" if yes("Engineer") => engineer,
                    "infantrytypes" if yes("VehicleThief") => thief,
                    "aircrafttypes" => [1; 3],
                    _ => [2; 3],
                };
                result.scores.insert(id, score);
            }
        }
        result
    }

    pub(super) fn alert(&mut self, b: &mut Battle, meta: &HashMap<u32, UnitMeta>, at: Cell) {
        if self.lifetime == 0 {
            return;
        }
        for defender in self.defenders.iter_mut().rev() {
            let side = defender.side;
            if !b.ai_team_active(side) {
                continue;
            }
            let mut first = None;
            let mut yard = None;
            for (ui, u) in b.units().iter().enumerate() {
                if u.side != side || u.kind != KIND_BASE || u.hp <= 0 {
                    continue;
                }
                let Some(center) = b.support_location(ui) else {
                    continue;
                };
                first.get_or_insert(center);
                if meta
                    .get(&u.id)
                    .and_then(|m| m.type_id.as_deref())
                    .is_some_and(|id| self.yards.iter().any(|y| y.eq_ignore_ascii_case(id)))
                {
                    yard = Some(center);
                    break;
                }
            }
            let Some(base) = b.base_center_cell(side).or(yard).or(first) else {
                continue;
            };
            if b.support_ground_distance_sq(base, at) <= self.distance_sq
                && b.next_ai_choice(0..=99) as i32 <= defender.chance
            {
                defender.alert = Some((yard.unwrap_or(base), b.tick_count()));
            }
        }
    }

    fn protection(&self, side: u8, now: u32) -> Option<Cell> {
        let (cell, tick) = self.defenders.iter().find(|d| d.side == side)?.alert?;
        (now.wrapping_sub(tick) < self.lifetime).then_some(cell)
    }

    fn strike(
        &mut self,
        b: &mut Battle,
        meta: &HashMap<u32, UnitMeta>,
        side: u8,
        enemy: u8,
        level: usize,
    ) -> Option<Cell> {
        if let Some(cell) = b.preferred_target_cell(side) {
            return Some(cell);
        }
        if b.preferred_target(side) != 1 {
            return b.support_quarry(side, b.base_center_cell(side)?);
        }
        let mut scratch = [0; GRANT_KEY_CAP];
        let mut best = 0;
        self.candidates.clear();
        for ui in 0..b.units().len() {
            let u = &b.units()[ui];
            let eligible = u.side == enemy;
            let at = b.support_location(ui);
            let score = if b.is_cloaked(u.id) {
                b.next_ai_choice(0..=best + 10)
            } else if let Some((x, y)) = at
                && eligible
                && b.cell_playable(x, y)
            {
                meta.get(&u.id)
                    .and_then(|m| m.type_id.as_deref())
                    .and_then(|id| lookup_type(&self.scores, id, &mut scratch))
                    .map_or(1, |r| r[level].max(0) as u32)
            } else {
                0
            };
            if !eligible || score < best {
                continue;
            }
            let Some(at) = at else { continue };
            if score > best {
                self.candidates.clear();
                best = score;
            }
            self.candidates.push(at);
        }
        let last = self.candidates.len().checked_sub(1)?;
        Some(self.candidates[b.next_ai_choice(0..=last as u32) as usize])
    }

    fn crowded(
        &mut self,
        b: &Battle,
        rules: &Rules,
        meta: &HashMap<u32, UnitMeta>,
        effects: &powers::Powers,
        side: u8,
        mutate: bool,
    ) -> Option<Cell> {
        if b.preferred_target_cell(side).is_some() {
            return None;
        }
        let eligible = |kind| {
            if mutate {
                kind == KIND_INFANTRY
            } else {
                kind != KIND_BASE
            }
        };
        self.counts.clear();
        for (ui, u) in b.units().iter().enumerate() {
            if !eligible(u.kind)
                || u.side == side
                || b.orders_allied(side, u.side)
                || b.support_location(ui).is_none()
            {
                continue;
            }
            let deck = b.unit_on_bridge(u.id);
            if !mutate && (deck || !super::strikes::controllable(b, rules, meta, effects, u.id)) {
                continue;
            }
            *self.counts.entry(((u.x, u.y), deck)).or_default() += 1;
        }
        if self.counts.is_empty() {
            return None;
        }
        let band = if mutate { 1 } else { 3 };
        let offsets = &powers::NATIVE_SPREAD[..powers::CAPTURE_BAND_COUNTS[band]];
        let mut best = 0;
        let mut cell = None;
        // Only the roster determines tie order. Hash buckets never select a target.
        for u in b.units().iter().rev() {
            if u.hp <= 0 || !eligible(u.kind) || u.in_parasite_limbo() {
                continue;
            }
            let deck = mutate && b.unit_on_bridge(u.id);
            let count = offsets
                .iter()
                .map(|&(dx, dy)| {
                    self.counts
                        .get(&((u.x + dx, u.y + dy), deck))
                        .copied()
                        .unwrap_or(0)
                })
                .sum::<usize>();
            if count > best {
                best = count;
                cell = Some((u.x, u.y));
            }
        }
        cell.filter(|&(x, y)| b.cell_playable(x, y))
    }

    fn rally(&mut self, b: &mut Battle, side: u8, seed: Option<Cell>) -> Option<Cell> {
        if let Some(cell) = b.preferred_target_cell(side) {
            return Some(cell);
        }
        let (sx, sy) = seed?;
        let width = b.map_width();
        let height = b.map_height();
        if !(0..width).contains(&sx) || !(0..height).contains(&sy) {
            return None;
        }
        b.spawn_cell_open(sx, sy, MOBILITY_LAND);
        self.candidates.clear();
        for r in 0..width.max(height) {
            let rows = (-r..=r).flat_map(|i| [(sx + i, sy - r), (sx + i, sy + r)]);
            let cols = (1 - r..r).flat_map(|i| [(sx - r, sy + i), (sx + r, sy + i)]);
            for (x, y) in rows.chain(cols) {
                if x < 0 || y < 0 || x + 5 > width || y + 5 > height {
                    continue;
                }
                if (y..y + 5).all(|j| {
                    (x..x + 5).all(|i| {
                        b.cell_playable(i, j) && b.spawn_cell_open_ready(i, j, MOBILITY_LAND)
                    })
                }) {
                    self.candidates.push((x + 2, y + 2));
                    // The landing search uses a frame-indexed pool of 24 legal patches.
                    if self.candidates.len() == 24 {
                        break;
                    }
                }
            }
            if !self.candidates.is_empty() {
                return Some(self.candidates[b.tick_count() as usize % self.candidates.len()]);
            }
        }
        None
    }
}

impl Support {
    pub(in crate::battle) fn bind_defenders(&mut self, seats: &[SkirmishSeat]) {
        self.strategy.defenders.clear();
        for seat in seats.iter().filter(|s| s.cpu > 0) {
            self.strategy.defenders.push(Defender {
                side: seat.side,
                chance: self.strategy.chance[difficulty_row(seat.cpu)],
                alert: None,
            });
        }
    }

    pub(in crate::battle) fn fire_strategy(
        &mut self,
        live: &mut LiveBattle<'_>,
        side: u8,
        level: usize,
        enemy: Option<u8>,
        rally: Option<Cell>,
        powered: bool,
    ) {
        let rules = live.rules;
        use PowerKind::*;
        if self.owned.is_empty() || !live.battle.ai_team_active(side) {
            return;
        }
        let enemy = enemy.filter(|&s| {
            s != side
                && live.battle.is_combatant(s)
                && !live.battle.skirmish_eliminated(s)
                && !live.battle.orders_allied(side, s)
        });
        for idx in 0..self.catalog.len() {
            let Some(c) = self.owned.get(&(side, idx)) else {
                continue;
            };
            if !c.ready || c.paused || c.remaining != 0 {
                continue;
            }
            let def = &self.catalog[idx];
            let kind = def.kind;
            if (def.is_powered && !powered)
                || matches!(kind, IronCurtain | ChronoSphere | ChronoWarp)
                || (!self.gifts.contains_key(&(side, idx))
                    && super::grant_host(live.battle, live.meta, &self.building_grants, idx, side)
                        .is_none())
            {
                continue;
            }
            let cell = match kind {
                LightningStorm if self.powers.storm_owner().is_some() => None,
                MultiMissile | LightningStorm => {
                    enemy.and_then(|e| self.strategy.strike(live.battle, live.meta, side, e, level))
                }
                ParaDrop | AmerParaDrop | SpyPlane | PsychicReveal => {
                    self.strategy.rally(live.battle, side, rally)
                }
                PsychicDominator if enemy.is_none() || self.powers.dominator_busy() => None,
                GeneticConverter | PsychicDominator => self.strategy.crowded(
                    live.battle,
                    rules,
                    live.meta,
                    &self.powers,
                    side,
                    kind == GeneticConverter,
                ),
                ForceShield => self.strategy.protection(side, live.battle.tick_count()),
                IronCurtain | ChronoSphere | ChronoWarp => None,
            };
            if let Some((x, y)) = cell
                && (x, y) != (0, 0)
                && live.battle.power_in_bounds(x, y)
            {
                self.activate_index(side, idx, x, y, live);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{PowerCue, Sections};
    use super::*;
    use rera21_sim::battle::{KIND_TANK, Unit};

    fn catalog() -> Sections {
        let mut map = Sections::new();
        let mut section = |id: &str, fields: &[(&str, &str)]| {
            map.insert(
                id.into(),
                fields.iter().map(|&(k, v)| (k.into(), v.into())).collect(),
            );
        };
        section(
            "SuperWeaponTypes",
            &[
                ("1", "Skip"),
                ("2", "Iron"),
                ("3", "Weather"),
                ("4", "Shield"),
                ("5", "Eye"),
            ],
        );
        section("Skip", &[("Type", "Unknown")]);
        section(
            "Weather",
            &[
                ("Type", "LightningStorm"),
                ("RechargeTime", "0"),
                ("IsPowered", "yes"),
                ("AIDefendAgainst", "yes"),
            ],
        );
        section("Iron", &[("Type", "IronCurtain")]);
        section("Shield", &[("Type", "ForceShield")]);
        section("Eye", &[("Type", "PsychicReveal")]);
        section(
            "BuildingTypes",
            &[("0", "Grid"), ("1", "Office"), ("2", "Pad")],
        );
        section("Grid", &[("Power", "500"), ("SuperWeapon", "Weather")]);
        section(
            "Office",
            &[("Factory", "BuildingType"), ("SuperWeapon2", "Iron")],
        );
        section("Pad", &[("SuperWeapon", "Shield")]);
        section(
            "General",
            &[
                ("AIIonCannonConYardValue", "90,70,50"),
                ("AIIonCannonPowerValue", "60,80,100"),
                ("AISuperDefenseProbability", "100,50,0"),
                ("AISuperDefenseFrames", "5"),
                ("AISuperDefenseDistance", "4"),
            ],
        );
        map
    }
    fn fixture() -> (Battle, HashMap<u32, UnitMeta>) {
        let actors = [
            (0, "Grid", 3, 4),
            (0, "Office", 6, 7),
            (1, "Office", 22, 19),
            (1, "Grid", 21, 19),
            (4, "Grid", 14, 14),
        ];
        let mut meta = HashMap::new();
        let units = actors
            .iter()
            .enumerate()
            .map(|(i, &(side, name, x, y))| {
                let id = i as u32 + 1;
                meta.insert(
                    id,
                    UnitMeta {
                        type_id: Some(name.into()),
                        max_hp: None,
                        sight: None,
                    },
                );
                Unit {
                    id,
                    side,
                    x,
                    y,
                    kind: KIND_BASE,
                    hp: 900,
                }
            })
            .collect();
        let mut b = Battle::new(32, 32, units, vec![false; 1024]);
        assert!(b.set_skirmish_seats([(0, 1, false), (1, 0, true), (4, 1, false)]));
        b.seed_scenario(7);
        (b, meta)
    }
    #[test]
    fn readiness_and_host_detection_are_distinct_edges() {
        let (mut b, mut meta) = fixture();
        let sections = catalog();
        let rules = Rules::new(&sections);
        let mut sw = Support::new(Some(&sections), 0);
        assert!(b.begin_buildup_for(4, 2));
        assert!(b.begin_buildup_for(5, 2));
        sw.sync_grid(&b, &meta, |s| s != 0);
        sw.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8));
        assert!(sw.cues.is_empty());
        b.tick();
        sw.sync_grid(&b, &meta, |_| true);
        sw.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8));
        assert_eq!(
            sw.cues,
            [
                PowerCue::Ready(PowerKind::IronCurtain),
                PowerCue::Ready(PowerKind::LightningStorm)
            ]
        );
        sw.cues.clear();
        b.tick();
        for _ in 0..3 {
            sw.sync_grid(&b, &meta, |_| true);
            sw.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8));
        }
        assert_eq!(sw.cues, [PowerCue::Detected { list_index: 2 }]);
        sw.cues.clear();
        sw.sync_grid(&b, &meta, |_| false);
        sw.sync_grid(&b, &meta, |_| true);
        sw.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8));
        assert!(sw.cues.is_empty());
    }
    #[test]
    fn weapon_choice_uses_difficulty_and_honors_live_authority_and_charge() {
        let (mut b, mut meta) = fixture();
        let sections = catalog();
        let rules = Rules::new(&sections);
        let mut sw = Support::new(Some(&sections), 0);
        assert_eq!(sw.strategy.strike(&mut b, &meta, 1, 0, 0), Some((6, 7)));
        assert_eq!(sw.strategy.strike(&mut b, &meta, 1, 0, 1), Some((3, 4)));
        sw.sync_grid(&b, &meta, |s| s != 1);
        sw.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8));
        sw.fire_strategy(
            &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8),
            1,
            0,
            Some(0),
            None,
            true,
        );
        assert_eq!(sw.powers.storm_owner(), None);
        sw.sync_grid(&b, &meta, |_| true);
        sw.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8));
        for (s, e) in [(4, Some(1)), (1, None), (1, Some(1))] {
            sw.fire_strategy(
                &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8),
                s,
                0,
                e,
                None,
                true,
            );
            assert_eq!(sw.powers.storm_owner(), None);
        }
        assert!(sw.gift_by_index(1, 1, true));
        sw.fire_strategy(
            &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8),
            1,
            0,
            Some(0),
            None,
            true,
        );
        assert_eq!(sw.powers.storm_owner(), Some(1));
        assert!(sw.team_super_gate(1, true).ready);
        assert!(!sw.owned[&(1, sw.by_rule[&2])].ready);
        assert!(sw.owned[&(0, sw.by_rule[&2])].ready);
    }
    #[test]
    fn incoming_launch_arms_only_a_local_and_unexpired_defense() {
        let (mut b, mut meta) = fixture();
        let sections = catalog();
        let rules = Rules::new(&sections);
        let mut sw = Support::new(Some(&sections), 0);
        sw.bind_defenders(&[SkirmishSeat {
            side: 1,
            cpu: 3,
            team: 0,
        }]);
        sw.strategy.alert(&mut b, &meta, (3, 4));
        assert_eq!(sw.strategy.protection(1, 0), None);
        sw.sync_grid(&b, &meta, |_| true);
        sw.tick(&mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8));
        assert!(sw.activate(
            "Weather",
            23,
            19,
            &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8)
        ));
        assert_eq!(sw.strategy.protection(1, 4), Some((22, 19)));
        assert_eq!(sw.strategy.protection(1, 5), None);
        b.tick();
        assert!(sw.gift_by_index(1, 3, true));
        sw.fire_strategy(
            &mut LiveBattle::new(&mut b, &rules, &mut meta, &mut 8),
            1,
            0,
            Some(0),
            None,
            true,
        );
        assert!(!sw.owned.contains_key(&(1, sw.by_rule[&3])));
    }
    #[test]
    fn cluster_counts_share_cells_and_ignore_allied_and_wrong_kinds() {
        let mut units = Vec::new();
        for (i, (side, kind, x, y)) in [
            (0, KIND_INFANTRY, 5, 5),
            (0, KIND_INFANTRY, 6, 6),
            (1, KIND_INFANTRY, 8, 8),
            (0, KIND_TANK, 8, 7),
            (0, KIND_INFANTRY, 15, 15),
        ]
        .into_iter()
        .enumerate()
        {
            units.push(Unit {
                id: i as u32 + 1,
                side,
                kind,
                x,
                y,
                hp: 50,
            });
        }
        let mut b = Battle::new(24, 24, units, vec![false; 576]);
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
        let rules = Rules::new(&catalog());
        let mut strategy = Strategy::default();
        let powers = powers::Powers::default();
        assert_eq!(
            strategy.crowded(&b, &rules, &HashMap::new(), &powers, 1, true),
            Some((6, 6))
        );
        assert_eq!(strategy.rally(&mut b, 1, Some((11, 3))), Some((13, 5)));
        b.set_preferred_target_cell(1, Some((4, 4)));
        assert_eq!(strategy.rally(&mut b, 1, None), Some((4, 4)));
        assert_eq!(
            strategy.crowded(&b, &rules, &HashMap::new(), &powers, 1, true),
            None
        );
    }
}
