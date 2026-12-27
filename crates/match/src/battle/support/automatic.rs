//! House decisions for charged support powers, in rules-list order.
use super::{
    Battle, GRANT_KEY_CAP, HashMap, KIND_BASE, PowerKind, PowerOwner, Rules, Support, UnitMeta,
    entry_value, lookup_type, parse_bool, parse_i32_floor, powers,
};
use crate::battle::live::LiveBattle;
use crate::battle::{SkirmishSeat, opponent::difficulty_row};
use crate::mission::Mission;
use rera21_sim::battle::{KIND_INFANTRY, MOBILITY_LAND};

type Cell = (i32, i32);
type Index<'a> = HashMap<String, &'a [(String, String)]>;
type Ranks = [i32; 3];

/// Mission actions address a named house. Read its orders directly rather
/// than letting the last house on the same side decide everyone's target.
#[derive(Clone, Copy)]
struct Aim {
    owner: PowerOwner,
    preferred: Option<Cell>,
    quarry: i32,
    enemy: Option<u8>,
    enemy_house: Option<u32>,
    rally: Option<Cell>,
}

impl Aim {
    fn seat(b: &Battle, side: u8, enemy: Option<u8>, rally: Option<Cell>) -> Self {
        Self {
            owner: side.into(),
            preferred: b.preferred_target_cell(side),
            quarry: b.preferred_target(side),
            enemy,
            enemy_house: None,
            rally,
        }
    }
}

struct TargetValue {
    scores: Ranks,
    quarries: u32,
}

#[derive(Default)]
pub(super) struct Strategy {
    values: HashMap<String, TargetValue>,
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
                let mut mask = 0u32;
                let mut admit = |category, enabled: bool| {
                    if enabled {
                        mask |= 1u32 << category;
                    }
                };
                match group {
                    "buildingtypes" => {
                        admit(2, true);
                        admit(6, !field("Factory").is_empty());
                        admit(7, yes("IsBaseDefense"));
                        admit(9, positive("Power"));
                        admit(10, positive("MaxNumberOccupants"));
                    }
                    "vehicletypes" => {
                        admit(3, yes("Harvester"));
                        admit(5, true);
                    }
                    "infantrytypes" => {
                        admit(4, true);
                        admit(11, yes("Engineer"));
                    }
                    _ => {}
                }
                result.values.insert(
                    id,
                    TargetValue {
                        scores: score,
                        quarries: mask,
                    },
                );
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
        aim: Aim,
        level: usize,
    ) -> Option<Cell> {
        let side = aim.owner.side;
        let enemy = aim.enemy?;
        if let Some(cell) = aim.preferred {
            return Some(cell);
        }
        if aim.owner.house.is_none() && aim.quarry != 1 {
            return b.support_quarry(side, b.base_center_cell(side)?);
        }
        let mut scratch = [0; GRANT_KEY_CAP];
        let mut best = 0;
        self.candidates.clear();
        let requested = 1u32.checked_shl(aim.quarry as u32).unwrap_or(0);
        for ui in 0..b.units().len() {
            let u = &b.units()[ui];
            let belongs = u.side == enemy
                && aim
                    .enemy_house
                    .is_none_or(|h| b.mission_house(u.id) == Some(h));
            let value = if belongs {
                meta.get(&u.id)
                    .and_then(|m| m.type_id.as_deref())
                    .and_then(|id| lookup_type(&self.values, id, &mut scratch))
            } else {
                None
            };
            let eligible = belongs
                && (matches!(aim.quarry, 0 | 1)
                    || value.is_some_and(|v| v.quarries & requested != 0));
            let at = b.support_location(ui);
            let score = if b.is_cloaked(u.id) {
                b.next_ai_choice(0..=best + 10)
            } else if let Some((x, y)) = at
                && eligible
                && b.cell_playable(x, y)
            {
                value.map_or(1, |v| v.scores[level].max(0) as u32)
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
        aim: Aim,
        mutate: bool,
    ) -> Option<Cell> {
        let owner = aim.owner;
        let side = owner.side;
        if aim.preferred.is_some() {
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
                || match owner.house {
                    Some(slot) => !b.mission_enemy_at(slot, ui),
                    None => u.side == side || b.orders_allied(side, u.side),
                }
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

    fn rally(&mut self, b: &mut Battle, aim: Aim) -> Option<Cell> {
        if let Some(cell) = aim.preferred {
            return Some(cell);
        }
        let (sx, sy) = aim.rally?;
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
        if self.owned.is_empty() || !live.battle.ai_team_active(side) {
            return;
        }
        let enemy = enemy.filter(|&s| {
            s != side
                && live.battle.is_combatant(s)
                && !live.battle.skirmish_eliminated(s)
                && !live.battle.orders_allied(side, s)
        });
        let aim = Aim::seat(live.battle, side, enemy, rally);
        self.fire_ready(live, aim, level, powered);
    }

    pub(in crate::battle) fn fire_campaign_strategy(
        &mut self,
        live: &mut LiveBattle<'_>,
        mission: &Mission,
        side: u8,
        house: u32,
        level: usize,
    ) {
        let owner = PowerOwner::from((side, Some(house)));
        if owner.house.is_none()
            || !self
                .owned
                .range((owner, 0)..=(owner, usize::MAX))
                .any(|(&(_, idx), c)| {
                    c.ready
                        && !c.paused
                        && c.remaining == 0
                        && !matches!(
                            self.catalog[idx].kind,
                            PowerKind::IronCurtain
                                | PowerKind::ChronoSphere
                                | PowerKind::ChronoWarp
                        )
                })
        {
            return;
        }

        // A mission has no skirmish base record. Use the chosen enemy's
        // first surviving base as a landing seed, or a mobile contact.
        let b = &*live.battle;
        let name = mission.recruit_house_for_slot(house).unwrap_or_default();
        let designated = mission.designated_enemy(name);
        let target = b
            .units()
            .iter()
            .enumerate()
            .filter_map(|(i, u)| {
                if u.hp <= 0 || !b.mission_enemy_at(house, i) {
                    return None;
                }
                let cell = b.support_location(i)?;
                let target_house = b.mission_house(u.id)?;
                let rank = (
                    Some(target_house) != designated,
                    u.side != rera21_sim::battle::SIDE_PLAYER,
                    u.kind != KIND_BASE,
                );
                Some((rank, u.side, target_house, cell))
            })
            .min_by_key(|t| t.0);
        let Some((_, enemy, target_house, seed)) = target else {
            return;
        };
        let aim = Aim {
            owner,
            preferred: mission
                .preferred_target_cell(name)
                .map(Mission::preferred_cell_xy),
            quarry: mission.preferred_target_type(name),
            enemy: Some(enemy),
            enemy_house: Some(target_house),
            rally: Some(seed),
        };
        self.fire_ready(live, aim, level, true);
    }

    fn fire_ready(&mut self, live: &mut LiveBattle<'_>, aim: Aim, level: usize, powered: bool) {
        use PowerKind::*;
        let owner = aim.owner;
        let rules = live.rules;
        let side = owner.side;
        for idx in 0..self.catalog.len() {
            let Some(c) = self.owned.get(&(owner, idx)) else {
                continue;
            };
            if !c.ready || c.paused || c.remaining != 0 {
                continue;
            }
            let def = &self.catalog[idx];
            let kind = def.kind;
            let gift = self.gifts.get(&(owner, idx));
            if (!powered && def.requires_power(gift == Some(&true)))
                || matches!(kind, IronCurtain | ChronoSphere | ChronoWarp)
                || (gift.is_none()
                    && super::grant_host(live.battle, live.meta, &self.building_grants, idx, owner)
                        .is_none())
            {
                continue;
            }
            let cell = match kind {
                LightningStorm if self.powers.storm_owner().is_some() => None,
                MultiMissile | LightningStorm => {
                    self.strategy.strike(live.battle, live.meta, aim, level)
                }
                ParaDrop | AmerParaDrop | SpyPlane | PsychicReveal => {
                    self.strategy.rally(live.battle, aim)
                }
                PsychicDominator if aim.enemy.is_none() || self.powers.dominator_busy() => None,
                GeneticConverter | PsychicDominator => self.strategy.crowded(
                    live.battle,
                    rules,
                    live.meta,
                    &self.powers,
                    aim,
                    kind == GeneticConverter,
                ),
                ForceShield => self.strategy.protection(side, live.battle.tick_count()),
                IronCurtain | ChronoSphere | ChronoWarp => None,
            };
            if let Some((x, y)) = cell
                && (x, y) != (0, 0)
                && live.battle.power_in_bounds(x, y)
            {
                self.activate_index(owner, idx, x, y, live);
            }
        }
    }
}

#[cfg(test)]
mod tests;
