//! Per-species growth and dispersal. Map overlays carry both a variant
//! and a density. A newly planted patch is immediately available to miners.
mod terrain;

use super::super::mineral_image_range;
use super::super::{BattleSession, MineralSurface, MissionSections, section_entry};
use super::{Battle, Harvest, OreField};
use std::collections::{BTreeMap, BTreeSet};

type Cell = (i32, i32);
const AROUND: [Cell; 8] = [
    (0, -1),
    (1, -1),
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
];
const FULL: i32 = super::ore::MAX_ACTIONS;

fn neighbors((x, y): Cell) -> [Cell; 8] {
    AROUND.map(|(dx, dy)| (x + dx, y + dy))
}

#[derive(Clone, Copy, Debug, Default)]
struct Rate {
    interval: u32,
    fraction: f64,
}
impl Rate {
    fn active(self) -> bool {
        self.fraction >= 0.00001
    }
    fn work(self, b: &mut Battle, len: usize, ceiling: i32) -> i32 {
        if len == 0 || !self.active() {
            return 0;
        }
        let quota = (len as f64 * self.fraction) as i32;
        b.mineral_batch(quota.clamp(5, ceiling))
    }
}
#[derive(Clone, Copy, Debug, Default)]
struct Species {
    base: u8,
    count: u8,
    growth: Rate,
    spread: Rate,
}
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Settings {
    rates: [Species; 4],
    enabled: bool,
    spreads: bool,
}

/// One choice per mineral cell. A native campaign resolves these before
/// scripts run, even though prices and terrain bind after the opening.
pub(super) struct OreTwinkle {
    animation: String,
    chance: i32,
    opening: Option<Vec<Cell>>,
}

impl OreTwinkle {
    fn choose(&self, b: &mut Battle, cells: &[Cell]) -> Vec<Cell> {
        let high = self.chance.wrapping_sub(1);
        let span = high.unsigned_abs();
        // A negative upper endpoint reverses the inclusive interval.
        let hit = if high < 0 { span } else { 0 };
        cells
            .iter()
            .copied()
            .filter(|_| b.mineral_choice(span) == hit)
            .collect()
    }
}

impl Settings {
    fn kind(&self, id: u8) -> Option<usize> {
        self.rates
            .iter()
            .position(|s| id >= s.base && id - s.base < s.count)
    }
}
impl Harvest {
    /// Movement keeps its own costs. Fresh placement reads the live surface,
    /// including stocks supplied by the headless start payload.
    pub(crate) fn bind_land(
        &self,
        b: &mut Battle,
        map: Option<&MissionSections>,
        rules: Option<&MissionSections>,
    ) {
        for (section, land) in crate::rules::LAND_SECTIONS {
            let configured = map
                .and_then(|r| section_entry(r, section, "Buildable"))
                .or_else(|| rules.and_then(|r| section_entry(r, section, "Buildable")));
            if let Some(value) = configured {
                b.set_buildable_land(land, crate::rules::parse_bool(value, false));
            } else if rules.is_some_and(|r| r.keys().any(|s| s.eq_ignore_ascii_case(section))) {
                b.set_buildable_land(land, false);
            }
        }
        for &(x, y) in self.field.ore.keys() {
            b.set_mineral_present(x, y, true);
        }
    }

    pub(crate) fn read_minerals(
        &mut self,
        map: Option<&MissionSections>,
        rules: Option<&MissionSections>,
        campaign: bool,
        twinkle_section: &str,
    ) {
        let get = |sec: &str, key: &str| {
            map.and_then(|m| section_entry(m, sec, key))
                .or_else(|| rules.and_then(|r| section_entry(r, sec, key)))
                .map(str::trim)
        };
        let flag = |sec: &str, key: &str, default| {
            get(sec, key)
                .map(|s| crate::rules::parse_bool(s, default))
                .unwrap_or(default)
        };
        let fast = campaign && flag("SpecialFlags", "TiberiumGrows", false);
        let defaults = ["Riparius", "Cruentus", "Vinifera", "Aboreus"];
        let rates = std::array::from_fn(|index| {
            let name = get("Tiberiums", &index.to_string()).unwrap_or(defaults[index]);
            let rate = |ticks: &str, pct: &str, accelerated: bool| {
                let mut interval = get(name, ticks)
                    .and_then(|v| v.parse::<u32>().ok())
                    .unwrap_or(0);
                if accelerated {
                    // With a chopped product the multiplier is just below
                    // three tenths, including at integral boundaries.
                    interval = (u64::from(interval) * 3).saturating_sub(1).div_euclid(10) as u32;
                }
                let fraction = get(name, pct)
                    .and_then(|s| {
                        s.trim_end_matches('%')
                            .parse::<f32>()
                            .ok()
                            .filter(|v| v.is_finite())
                            .map(|n| if s.ends_with('%') { n / 100.0 } else { n })
                    })
                    .unwrap_or_default();
                Rate {
                    interval: interval.max(1),
                    fraction: f64::from(fraction),
                }
            };
            let image = get(name, "Image")
                .and_then(|v| v.parse::<i32>().ok())
                .unwrap_or(index as i32 + 1);
            let (base, count) = mineral_image_range(image).unwrap_or_default();
            Species {
                base,
                count,
                growth: rate("Growth", "GrowthPercentage", fast),
                spread: rate("Spread", "SpreadPercentage", false),
            }
        });
        let animation = |data| section_entry(data, twinkle_section, "OreTwinkle");
        let chance = |data| {
            section_entry(data, "AudioVisual", "OreTwinkleChance")
                .and_then(|s| s.trim().parse().ok())
        };
        self.ore_twinkle = map
            .and_then(animation)
            .filter(|name| !name.trim().is_empty())
            .or_else(|| rules.and_then(animation))
            .map(str::trim)
            .filter(|name| {
                !name.is_empty()
                    && !name.eq_ignore_ascii_case("none")
                    && !name.eq_ignore_ascii_case("<none>")
            })
            .map(|name| OreTwinkle {
                animation: name.to_owned(),
                chance: map
                    .and_then(chance)
                    .or_else(|| rules.and_then(chance))
                    .unwrap_or(50),
                opening: None,
            });
        self.mineral_rules = Settings {
            rates,
            enabled: flag("Basic", "TiberiumGrowthEnabled", true),
            spreads: !campaign || flag("SpecialFlags", "TiberiumSpreads", true),
        };
    }

    pub(crate) fn seed_ore_twinkles(&mut self, b: &mut Battle, overlays: &[(i32, i32, u16, u8)]) {
        let Some(twinkle) = self.ore_twinkle.as_mut() else {
            return;
        };
        if twinkle.opening.is_some() {
            return;
        }
        let mut cells: Vec<_> = overlays
            .iter()
            .filter_map(|&(x, y, id, _)| {
                if !(0..b.map_width()).contains(&x) || !(0..b.map_height()).contains(&y) {
                    return None;
                }
                self.mineral_rules.kind(u8::try_from(id).ok()?)?;
                Some((x, y))
            })
            .collect();
        if cells.is_empty() {
            return;
        }
        cells.sort_unstable_by_key(|&(x, y)| (x + y, x));
        cells.dedup();
        twinkle.opening = Some(twinkle.choose(b, &cells));
    }

    pub(crate) fn minerals_configured(&self) -> bool {
        self.field.minerals.is_some()
    }

    pub(crate) fn advance_minerals(&mut self, b: &mut Battle) {
        let Some(mut state) = self.field.minerals.take() else {
            return;
        };
        if self.field.tiberium_growth {
            state.advance_growth(b, &mut self.field);
        }
        state.advance_terrain(b, &mut self.field);
        self.field.minerals = Some(state);
    }
}

impl Field {
    fn advance_growth(&mut self, b: &mut Battle, field: &mut OreField) {
        let now = b.tick_count();
        for k in 0..4 {
            let q = &mut self.queues[k];
            if now >= q.grow_at {
                q.grow_at = now.saturating_add(self.settings.rates[k].growth.interval);
                self.grow(b, field, k);
            }
        }
        for k in 0..4 {
            let q = &mut self.queues[k];
            if now >= q.spread_at {
                q.spread_at = now.saturating_add(self.settings.rates[k].spread.interval);
                self.spread(b, field, k);
            }
        }
    }
}

impl BattleSession {
    /// Complete the map resource binding before frame zero. Bad inputs
    /// leave both the map and the scenario random stream untouched.
    pub fn configure_minerals(
        &mut self,
        variants: &[(i32, i32, u8)],
        terrain: Vec<MineralSurface>,
    ) -> bool {
        let Some(b) = self.battle.as_mut() else {
            return false;
        };
        let field = &mut self.harvest.field;
        if b.tick_count() != 0
            || field.minerals.is_some()
            || (self.width as usize).checked_mul(self.height as usize) != Some(terrain.len())
            || field.map_prices.len() != variants.len()
        {
            return false;
        }
        let mut ids = BTreeMap::new();
        for &(x, y, id) in variants {
            let p = (x, y);
            if self.harvest.mineral_rules.kind(id).is_none()
                || !field.map_prices.contains_key(&p)
                || ids.insert(p, id).is_some()
            {
                return false;
            }
        }
        let settings = self.harvest.mineral_rules;
        if self.mission.is_none() {
            field.tiberium_growth = settings.enabled;
        }
        let mut state = Box::new(Field {
            width: self.width,
            terrain,
            ids,
            settings,
            queues: Default::default(),
            twinkles: Vec::new(),
            motions: Vec::new(),
            first_price: None,
        });
        let mut cells: Vec<_> = state.ids.keys().copied().collect();
        // Diamond rows top to bottom, left to right within each row.
        cells.sort_unstable_by_key(|&(x, y)| (x + y, x));
        if let Some(twinkle) = self.harvest.ore_twinkle.as_mut() {
            state.twinkles = twinkle
                .opening
                .take()
                .unwrap_or_else(|| twinkle.choose(b, &cells));
        }
        for p in cells {
            let k = state.kind(p).unwrap();
            if settings.rates[k].base == 27 {
                field.gems.insert(p);
            } else {
                field.gems.remove(&p);
            }
            if field.tiberium_growth
                && state.surface(b, p) != MineralSurface::Blocked
                && field.stock(p) < FULL
                && settings.rates[k].growth.active()
            {
                state.queues[k].growth.push(0, p);
            }
            if state.source(b, field, p).is_some() {
                state.queues[k].spread.push(0, p);
                state.queues[k].registered.insert(p);
            }
        }
        field.minerals = Some(state);
        true
    }

    /// New and changed overlays include the variant at the time of change.
    /// The last component is the density, or None on removal.
    pub fn drain_mineral_updates(
        &mut self,
        mut apply: impl FnMut(i32, i32, Option<u8>, Option<u8>),
    ) {
        for (x, y, id, data) in self.harvest.field.dirty.drain(..) {
            apply(x, y, id, data);
        }
    }

    /// Use the same profile and scenario override for the draw and the clip.
    pub fn ore_twinkle_animation(&self) -> Option<&str> {
        self.harvest
            .ore_twinkle
            .as_ref()
            .map(|twinkle| twinkle.animation.as_str())
    }

    /// One animation request per successful initial sparkle roll.
    pub fn drain_ore_twinkles(&mut self, mut apply: impl FnMut(i32, i32)) {
        if let Some(state) = self.harvest.field.minerals.as_mut() {
            for (x, y) in state.twinkles.drain(..) {
                apply(x, y);
            }
        }
    }
}

// Ties retain their heap slot. Sorting by coordinate or a sequence number
// changes the next source selected after a same-priority root is removed.
#[derive(Default, Clone, Debug)]
struct Work(Vec<(i32, Cell)>);
impl Work {
    fn push(&mut self, priority: i32, p: Cell) {
        let mut i = self.0.len();
        self.0.push((priority, p));
        while i > 0 {
            let parent = (i - 1) / 2;
            if self.0[parent].0 <= priority {
                break;
            }
            self.0.swap(i, parent);
            i = parent;
        }
    }
    fn pop(&mut self) -> Option<Cell> {
        if self.0.is_empty() {
            return None;
        }
        let (_, cell) = self.0.swap_remove(0);
        let mut i = 0;
        while i * 2 + 1 < self.0.len() {
            let mut child = i * 2 + 1;
            if child + 1 < self.0.len() && self.0[child + 1].0 < self.0[child].0 {
                child += 1;
            }
            if self.0[i].0 <= self.0[child].0 {
                break;
            }
            self.0.swap(i, child);
            i = child;
        }
        Some(cell)
    }
}
#[derive(Default, Clone, Debug)]
struct Queues {
    growth: Work,
    spread: Work,
    registered: BTreeSet<Cell>,
    grow_at: u32,
    spread_at: u32,
}
#[derive(Clone, Debug)]
pub(super) struct Field {
    width: i32,
    terrain: Vec<MineralSurface>,
    ids: BTreeMap<Cell, u8>,
    settings: Settings,
    queues: [Queues; 4],
    twinkles: Vec<Cell>,
    motions: Vec<terrain::Motion>,
    first_price: Option<u32>,
}
impl Field {
    fn kind(&self, p: Cell) -> Option<usize> {
        self.settings.kind(*self.ids.get(&p)?)
    }
    fn surface(&self, b: &Battle, (x, y): Cell) -> MineralSurface {
        if x < 0
            || x >= self.width
            || y < 0
            || b.terrain_grid()
                .and_then(|g| g.get(x, y))
                .is_some_and(|tile| tile.terrain_object)
        {
            return MineralSurface::Blocked;
        }
        self.terrain
            .get(y as usize * self.width as usize + x as usize)
            .copied()
            .unwrap_or(MineralSurface::Blocked)
    }
    fn source(&self, b: &Battle, field: &OreField, p: Cell) -> Option<usize> {
        let k = self.kind(p)?;
        (self.settings.spreads
            && self.settings.rates[k].spread.active()
            && field.stock(p) > 1 + (k / 2) as i32
            && self.surface(b, p) != MineralSurface::Blocked
            && b.mineral_occupant(p.0, p.1).is_none())
        .then_some(k)
    }
    fn register(&mut self, b: &mut Battle, field: &OreField, k: usize, p: Cell) {
        // The queue belongs to the patch that opened up space. An adjacent
        // source can be of another species and keeps its own appearance.
        if self.source(b, field, p).is_some() && self.queues[k].registered.insert(p) {
            self.queues[k].spread.push(b.mineral_priority(false), p);
        }
    }
    fn grow(&mut self, b: &mut Battle, field: &mut OreField, k: usize) {
        let attempts = self.settings.rates[k]
            .growth
            .work(b, self.queues[k].growth.0.len(), 50);
        for _ in 0..attempts {
            let Some(p) = self.queues[k].growth.pop() else {
                break;
            };
            if self.kind(p) != Some(k) || !field.map_prices.contains_key(&p) {
                continue;
            }
            let mut stock = field.stock(p);
            if stock < FULL && self.surface(b, p) != MineralSurface::Blocked {
                stock += 1;
                field.ore.insert(p, stock);
                field
                    .dirty
                    .push((p.0, p.1, self.ids.get(&p).copied(), Some((stock - 1) as u8)));
                self.register(b, field, k, p);
            }
            if stock < FULL {
                self.queues[k].growth.push(b.mineral_priority(true), p);
            }
        }
    }
    fn spread(&mut self, b: &mut Battle, field: &mut OreField, k: usize) {
        let mut work = self.settings.rates[k]
            .spread
            .work(b, self.queues[k].spread.0.len(), 25);
        while work > 0 {
            let q = &mut self.queues[k];
            let Some(p) = q.spread.pop() else { break };
            let around = neighbors(p);
            let targets = around.map(|c| self.accepts_seed(b, field, c));
            let count = targets.iter().filter(|&&valid| valid).count();
            if count == 0 {
                self.queues[k].registered.remove(&p);
                continue;
            }
            work -= 1;
            if let Some(source) = self.source(b, field, p) {
                let mut dir = b.mineral_choice(7) as usize;
                while !targets[dir] {
                    dir = (dir + 1) % 8;
                }
                let price = field.map_prices[&p];
                self.plant(b, field, source, price, around[dir]);
            }
            if count > 1 {
                self.queues[k].spread.push(0, p);
            }
        }
    }

    fn accepts_seed(&self, b: &Battle, field: &OreField, p: Cell) -> bool {
        self.surface(b, p) == MineralSurface::Spread
            && !field.ore.contains_key(&p)
            && b.mineral_land_open(p.0, p.1)
            // The map index also retains authored mineral images after
            // harvest. Their current presence is determined by the stock.
            && b.field_overlay_at(p.0, p.1).is_none_or(|row| {
                u8::try_from(row.overlay_id)
                    .ok()
                    .and_then(super::super::mineral_base_for_id)
                    .is_some()
            })
            && b.mineral_occupant(p.0, p.1) != Some(rera21_sim::battle::KIND_BASE)
    }

    fn plant(&mut self, b: &mut Battle, field: &mut OreField, k: usize, price: u32, p: Cell) {
        let rate = self.settings.rates[k];
        let id = rate.base + b.mineral_choice(11) as u8;
        // Germination evaluates the neighbors before committing the spread
        // amount. A hole surrounded by the same species starts outside the
        // growth queue even though the final displayed density is three.
        if !neighbors(p).into_iter().all(|n| self.kind(n) == Some(k)) {
            self.queues[k].growth.push(b.mineral_priority(false), p);
        }
        self.ids.insert(p, id);
        field.ore.insert(p, 4);
        b.set_mineral_present(p.0, p.1, true);
        field.map_prices.insert(p, price);
        field.depleted.remove(&p);
        if rate.base == 27 {
            field.gems.insert(p);
        } else {
            field.gems.remove(&p);
        }
        field.dirty.push((p.0, p.1, Some(id), Some(3)));
    }
}

impl OreField {
    pub(super) fn variant(&self, p: Cell) -> Option<u8> {
        self.minerals.as_ref()?.ids.get(&p).copied()
    }
    pub(super) fn reseed_neighbors(&mut self, b: &mut Battle, p: Cell) {
        let Some(mut state) = self.minerals.take() else {
            return;
        };
        if let Some(k) = state.kind(p) {
            state.ids.remove(&p);
            for q in &mut state.queues {
                q.registered.remove(&p);
            }
            for n in neighbors(p) {
                state.register(b, self, k, n);
            }
        }
        self.minerals = Some(state);
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::mineral_base_for_id;
    use super::*;

    const SIZE: usize = 16;
    fn session(rows: &[[i32; 4]], chance: u32) -> BattleSession {
        let mut s = BattleSession::new();
        s.width = SIZE as i32;
        s.height = SIZE as i32;
        let mut b = Battle::new(s.width, s.height, vec![], vec![false; SIZE * SIZE]);
        b.seed_scenario(3);
        s.battle = Some(b);
        let rules = MissionSections::from([
            (
                "General".into(),
                vec![
                    ("OreTwinkle".into(), "SPARK".into()),
                    ("OreTwinkleChance".into(), "7".into()),
                ],
            ),
            (
                "AudioVisual".into(),
                vec![("OreTwinkleChance".into(), chance.to_string())],
            ),
            (
                "Riparius".into(),
                vec![
                    ("Growth".into(), "2200".into()),
                    ("GrowthPercentage".into(), "0.06".into()),
                    ("Spread".into(), "2200".into()),
                    ("SpreadPercentage".into(), "0.06".into()),
                ],
            ),
            (
                "Cruentus".into(),
                vec![
                    ("GrowthPercentage".into(), "0".into()),
                    ("SpreadPercentage".into(), "0".into()),
                ],
            ),
        ]);
        s.harvest
            .read_minerals(None, Some(&rules), false, "General");
        assert!(s.set_map_resources(rows, &[]));
        s
    }
    fn advance(s: &mut BattleSession) {
        s.harvest.advance_minerals(s.battle.as_mut().unwrap());
    }
    #[test]
    fn image_ranges_have_a_gap_and_distinct_boundaries() {
        assert_eq!(mineral_image_range(0), mineral_image_range(1));
        assert_eq!(mineral_base_for_id(121), Some(102));
        for id in 122..=126 {
            assert_eq!(mineral_base_for_id(id), None);
        }
        assert_eq!(mineral_base_for_id(127), Some(127));
        assert_eq!(mineral_base_for_id(146), Some(127));
        assert_eq!(mineral_base_for_id(147), Some(147));
        assert_eq!(mineral_base_for_id(167), None);
    }
    #[test]
    fn last_portion_releases_the_footprint_and_reseeding_reclaims_it() {
        let mut s = session(&[[5, 9, 1, 25]], 0);
        let b = s.battle.as_mut().unwrap();
        let revision = b.construction_revision();
        assert!(!b.can_build(4, 8, 2, 2));
        assert_eq!(s.harvest.field.take_stock(b, (5, 9), 1), 1);
        assert_eq!(b.construction_revision(), revision);
        assert_eq!(s.harvest.field.take_stock(b, (5, 9), 1), 1);
        assert!(b.can_build(4, 8, 2, 2));
        s.harvest.refresh_map_ore(b, &[[5, 9, 0, 50]]);
        assert!(!b.can_build(4, 8, 2, 2));
        s.harvest.replace_map_ore(b, &[[6, 9, 0, 50]]);
        assert!(b.can_build(4, 8, 2, 2));
        assert!(!b.can_build(5, 8, 2, 2));
        s.harvest.refresh_map_ore(b, &[[6, 9, -1, 50]]);
        assert!(b.can_build(5, 8, 2, 2));
    }

    #[test]
    fn initial_spread_uses_heap_order_and_commits_live_stock_and_variant() {
        let rows = [
            [5, 9, 11, 25],
            [5, 10, 11, 25],
            [6, 10, 11, 25],
            [7, 8, 11, 50],
            [8, 8, 11, 50],
            [8, 7, 11, 50],
        ];
        let mut s = session(&rows, 30);
        let tiles = vec![MineralSurface::Spread; SIZE * SIZE];
        let mut ids = [
            (8, 7, 29),
            (8, 8, 28),
            (5, 10, 103),
            (6, 10, 104),
            (5, 9, 102),
            (7, 8, 27),
        ];
        let valid = ids;
        ids[5].2 = 122;
        assert!(!s.configure_minerals(&ids, tiles.clone()));
        assert!(s.configure_minerals(&valid, tiles.clone()));
        assert!(!s.configure_minerals(&valid, tiles));
        assert_eq!(s.harvest.field.gems.len(), 3);
        advance(&mut s);
        let mut changes = Vec::new();
        s.drain_mineral_updates(|x, y, id, data| changes.push((x, y, id.unwrap(), data.unwrap())));
        assert_eq!(
            changes,
            [
                (4, 10, 108, 3),
                (6, 9, 104, 3),
                (4, 9, 108, 3),
                (7, 9, 108, 3),
                (4, 8, 106, 3)
            ]
        );
        for (x, y, _, _) in changes {
            assert!(!s.battle.as_ref().unwrap().can_build(x, y, 1, 1));
            assert_eq!(s.harvest.field.stock((x, y)), 4);
            assert_eq!(s.harvest.field.map_prices[&(x, y)], 25);
        }
        assert_eq!(s.battle.as_mut().unwrap().mineral_choice(255), 145);
        advance(&mut s);
        assert!(s.harvest.field.dirty.is_empty());
        // A depleted gem can reopen a neighboring gold source, but the
        // receiver's existing registration prevents duplicate scheduling.
        let b = s.battle.as_mut().unwrap();
        for _ in 0..12 {
            s.harvest.field.take_map_action(b, (7, 8)).unwrap();
        }
        let state = s.harvest.field.minerals.as_ref().unwrap();
        assert_eq!(state.queues[1].spread.0.len(), 2);
        assert!(state.queues[1].registered.contains(&(6, 9)));
        assert!(state.queues[1].registered.contains(&(7, 9)));
        assert!(!s.harvest.field.gems.contains(&(7, 8)));
    }
    #[test]
    fn twinkle_name_follows_profile_and_map_but_chance_is_always_audiovisual() {
        use rera21_profiles::classic::{RA2, YURI};
        let mut s = BattleSession::new();
        let rules = MissionSections::from([
            (
                "General".into(),
                vec![
                    ("OreTwinkle".into(), "Y".into()),
                    ("OreTwinkleChance".into(), "99".into()),
                ],
            ),
            (
                "AudioVisual".into(),
                vec![
                    ("OreTwinkle".into(), "R".into()),
                    ("OreTwinkleChance".into(), "30".into()),
                ],
            ),
        ]);
        let mut map = MissionSections::from([(
            "AudioVisual".into(),
            vec![
                ("OreTwinkle".into(), "MAP".into()),
                ("OreTwinkleChance".into(), "3".into()),
            ],
        )]);
        for (module, art) in [(RA2.module, "R"), (YURI.module, "Y")] {
            let section = module.ore_twinkle_section;
            s.harvest.read_minerals(None, Some(&rules), true, section);
            assert_eq!(s.ore_twinkle_animation(), Some(art));
            assert_eq!(s.harvest.ore_twinkle.as_ref().unwrap().chance, 30);
            s.harvest
                .read_minerals(Some(&map), Some(&rules), true, section);
            assert_eq!(
                s.ore_twinkle_animation(),
                Some(if art == "R" { "MAP" } else { "Y" })
            );
            assert_eq!(s.harvest.ore_twinkle.as_ref().unwrap().chance, 3);
        }
        map.get_mut("AudioVisual").unwrap()[0].1 = " ".into();
        s.harvest.read_minerals(
            Some(&map),
            Some(&rules),
            true,
            RA2.module.ore_twinkle_section,
        );
        assert_eq!(s.ore_twinkle_animation(), Some("R"));
        s.harvest
            .read_minerals(Some(&map), None, true, YURI.module.ore_twinkle_section);
        assert_eq!(s.ore_twinkle_animation(), None);
    }

    #[test]
    fn opening_ore_draws_precede_creation_and_do_not_repeat_at_terrain_bind() {
        let rows = [2, 3, 4, 5, 6, 7, 8].map(|x| [x, 10 - x, 10, 25]);
        let mut s = session(&rows, 3);
        let variants = rows.map(|[x, y, _, _]| (x, y, 102));
        let mut overlays: Vec<_> = variants
            .iter()
            .rev()
            .map(|&(x, y, id)| (x, y, u16::from(id), 10))
            .collect();
        overlays.extend([(2, 8, 102, 0), (0, 0, 126, 1), (1, 1, 358, 1)]);
        overlays.extend([(-1, 8, 102, 1), (2, SIZE as i32, 102, 1)]);
        let b = s.battle.as_mut().unwrap();
        // Seed 3, one initial random timer, then seven distinct ore cells.
        // Only the second cell in diamond order rolls zero.
        assert_eq!(b.next_ai_choice(0..=20), 1);
        s.harvest.seed_ore_twinkles(b, &overlays);
        assert_eq!(b.mineral_choice(255), 30);
        assert!(s.configure_minerals(&variants, vec![MineralSurface::Spread; SIZE * SIZE]));
        let mut seen = Vec::new();
        s.drain_ore_twinkles(|x, y| seen.push((x, y)));
        assert_eq!(seen, [(3, 7)]);
        assert_eq!(s.battle.as_mut().unwrap().mineral_choice(255), 46);
    }

    #[test]
    fn sparkles_are_one_shot_in_diamond_order_and_spread_requires_admitted_ground() {
        let mut s = session(&[[4, 6, 11, 25], [6, 4, 11, 25], [7, 4, 11, 50]], 1);
        let mut terrain = vec![MineralSurface::Source; SIZE * SIZE];
        terrain[5 * SIZE + 4] = MineralSurface::Spread;
        terrain[4 * SIZE + 6] = MineralSurface::Blocked;
        assert!(s.configure_minerals(&[(6, 4, 103), (7, 4, 27), (4, 6, 102)], terrain));
        let mut seen = Vec::new();
        s.drain_ore_twinkles(|x, y| seen.push((x, y)));
        assert_eq!(seen, [(4, 6), (6, 4), (7, 4)]);
        advance(&mut s);
        s.drain_ore_twinkles(|_, _| panic!("unexpected repeat"));
        assert_eq!(s.harvest.field.dirty.len(), 1);
        assert_eq!(s.harvest.field.stock((4, 5)), 4);
    }
    #[test]
    fn campaign_growth_rate_and_gates_are_independent() {
        let mut s = session(&[[4, 6, 10, 25], [6, 4, 5, 50]], 1);
        let map = MissionSections::from([
            (
                "SpecialFlags".into(),
                vec![
                    ("TiberiumGrows".into(), "yes".into()),
                    ("TiberiumSpreads".into(), "no".into()),
                ],
            ),
            (
                "Basic".into(),
                vec![("TiberiumGrowthEnabled".into(), "yes".into())],
            ),
            (
                "Riparius".into(),
                vec![
                    ("Growth".into(), "2200".into()),
                    ("GrowthPercentage".into(), "6%".into()),
                    ("Spread".into(), "2200".into()),
                    ("SpreadPercentage".into(), "0.06".into()),
                ],
            ),
        ]);
        s.harvest.read_minerals(Some(&map), None, true, "General");
        assert!(s.configure_minerals(
            &[(4, 6, 102), (6, 4, 27)],
            vec![MineralSurface::Spread; SIZE * SIZE]
        ));
        s.harvest.field.tiberium_growth = false;
        advance(&mut s);
        assert!(s.harvest.field.dirty.is_empty());
        s.harvest.field.tiberium_growth = true;
        advance(&mut s);
        assert_eq!(s.harvest.field.stock((4, 6)), 12);
        assert_eq!(s.harvest.field.stock((6, 4)), 6);
        assert_eq!(
            s.harvest.field.minerals.as_ref().unwrap().queues[0].grow_at,
            659
        );
        let mut changes = Vec::new();
        s.drain_ore_updates(|x, y, data| changes.push((x, y, data)));
        assert_eq!(changes, [(4, 6, Some(11))]);
    }

    fn drill() -> crate::battle::TerrainAnimation {
        crate::battle::TerrainAnimation {
            x: 8,
            y: 8,
            frames: 3,
            rate: 2,
            probability: 1.0,
            spawns_tiberium: true,
        }
    }

    fn bind_drill(s: &mut BattleSession, clip: crate::battle::TerrainAnimation, cells: &[Cell]) {
        let mut tiles = vec![MineralSurface::Blocked; SIZE * SIZE];
        for &(x, y) in cells {
            tiles[y as usize * SIZE + x as usize] = MineralSurface::Spread;
        }
        let prices = {
            let mut prices = [None; 256];
            prices[102] = Some(34);
            prices
        };
        let variants = s
            .harvest
            .field
            .map_prices
            .keys()
            .map(|&(x, y)| (x, y, 27))
            .collect::<Vec<_>>();
        s.harvest.mineral_rules.enabled = false;
        s.harvest.mineral_rules.spreads = false;
        assert!(s.configure_minerals(&variants, tiles));
        assert!(s.configure_terrain_animations(&[clip], &prices));
    }

    #[test]
    fn animation_finishes_before_first_deposit_even_with_growth_and_spread_off() {
        let mut s = session(&[], 0);
        bind_drill(&mut s, drill(), &[(8, 7)]);
        assert_eq!(s.terrain_mineral_image(), Some(102));
        for frame in [0, 0, 1, 1, 2, 2] {
            advance(&mut s);
            assert_eq!(s.terrain_animation_frame(0), Some(frame));
            assert!(s.harvest.field.ore.is_empty());
        }
        advance(&mut s);
        assert_eq!(s.terrain_animation_frame(0), Some(0));
        let p = (8, 7);
        assert_eq!(s.harvest.field.stock(p), 4);
        assert_eq!(s.harvest.field.map_prices[&p], 34);
        assert!(!s.battle.as_ref().unwrap().can_build(8, 7, 1, 1));
        let mut updates = Vec::new();
        s.drain_mineral_updates(|x, y, kind, data| updates.push((x, y, kind, data)));
        assert!(matches!(
            updates.as_slice(),
            [(8, 7, Some(102..=113), Some(3))]
        ));
        for _ in 0..7 {
            advance(&mut s);
        }
        assert_eq!(s.harvest.field.stock(p), 4, "not a growth pulse");
        assert!(s.harvest.field.dirty.is_empty());
        let b = s.battle.as_mut().unwrap();
        for i in (0..4).rev() {
            assert_eq!(s.harvest.field.take_map_action(b, p), Some((i != 0, i)));
        }
        assert!(b.can_build(8, 7, 1, 1));
        assert!(s.harvest.field.depleted.contains(&p));
        for _ in 0..7 {
            advance(&mut s);
        }
        assert_eq!(s.harvest.field.stock(p), 4);
        assert!(!s.harvest.field.depleted.contains(&p));
    }

    #[test]
    fn animation_copies_mineral_type_and_price_from_its_own_cell() {
        let mut s = session(&[[8, 8, 2, 73]], 1);
        bind_drill(&mut s, drill(), &neighbors((8, 8)));
        for _ in 0..7 * 10 {
            advance(&mut s);
        }
        for p in neighbors((8, 8)) {
            assert_eq!(s.harvest.field.stock(p), 4);
            assert_eq!(s.harvest.field.map_prices[&p], 73);
            assert!(s.harvest.field.gems.contains(&p));
            assert!(matches!(s.harvest.field.variant(p), Some(27..=38)));
        }
        assert_eq!(s.harvest.field.stock((8, 8)), 3);
        assert_eq!(s.harvest.field.dirty.len(), 8);
    }

    #[test]
    fn building_and_terrain_block_germination_but_a_ground_vehicle_does_not() {
        use rera21_sim::battle::{KIND_BASE, KIND_TANK, Unit};
        use rera21_sim::map::terrain::{Grid, TerrainObject};
        let mut s = session(&[], 1);
        let unit = |id, x, y, kind| Unit {
            id,
            side: 0,
            x,
            y,
            hp: 100,
            kind,
        };
        let mut b = Battle::new(
            16,
            16,
            vec![unit(1, 7, 7, KIND_TANK), unit(2, 9, 9, KIND_BASE)],
            vec![false; SIZE * SIZE],
        );
        let mut grid = Grid::default();
        grid.resize(16, 16);
        for (x, y) in [(8, 8), (7, 9)] {
            assert!(grid.place_object(TerrainObject {
                x,
                y,
                width: 1,
                height: 1,
                mask: 7,
                hp: -1,
                armor: 0,
                immune: true,
                legal_target: false
            }));
        }
        assert!(b.bind_terrain(grid));
        s.battle = Some(b);
        bind_drill(&mut s, drill(), &[(7, 7), (9, 9), (7, 9)]);
        for _ in 0..14 {
            advance(&mut s);
        }
        assert_eq!(s.harvest.field.ore.len(), 1);
        assert_eq!(s.harvest.field.stock((7, 7)), 4);
    }

    #[test]
    fn drill_rechecks_live_overlays_and_land_after_each_cycle() {
        use rera21_sim::battle::FieldOverlay;
        use rera21_sim::map::terrain::{Grid, LandKind};

        let mut s = session(&[], 0);
        let target = (8, 7);
        bind_drill(&mut s, drill(), &[target]);
        let mut grid = Grid::default();
        grid.resize(16, 16);
        let b = s.battle.as_mut().unwrap();
        assert!(b.bind_terrain(grid));
        let overlay = FieldOverlay {
            x: 8,
            y: 7,
            overlay_id: 1,
            value: 0,
            wall_hp: 0,
        };
        assert!(b.field_add_overlay(overlay));
        let cycle = |s: &mut BattleSession| {
            for _ in 0..7 {
                advance(s);
            }
            s.harvest.field.stock(target)
        };
        assert_eq!(cycle(&mut s), 0);
        let b = s.battle.as_mut().unwrap();
        assert!(b.field_clear_overlay(8, 7));
        b.terrain_grid_mut().unwrap().get_mut(8, 7).unwrap().land = LandKind::Rock;
        assert_eq!(cycle(&mut s), 0);
        let b = s.battle.as_mut().unwrap();
        b.terrain_grid_mut().unwrap().get_mut(8, 7).unwrap().land = LandKind::Clear;
        assert!(b.field_add_overlay(FieldOverlay {
            overlay_id: 102,
            ..overlay
        }));
        // An exhausted authored deposit can be seeded again.
        assert_eq!(cycle(&mut s), 4);
    }

    #[test]
    fn repeated_draw_queries_do_not_shift_terrain_timing_or_random_choices() {
        let mut a = session(&[], 0);
        let mut b = session(&[], 0);
        let mut clip = drill();
        clip.probability = 0.17;
        for s in [&mut a, &mut b] {
            bind_drill(s, clip, &neighbors((8, 8)));
        }
        for _ in 0..150 {
            advance(&mut a);
            for _ in 0..3 {
                let _ = a.terrain_animation_frame(0);
                let _ = a.terrain_animations().count();
            }
            advance(&mut b);
            assert_eq!(a.sync_stamp(), b.sync_stamp());
        }
        assert_eq!(a.harvest.field.dirty.len(), 8);
        assert_eq!(a.harvest.field.dirty, b.harvest.field.dirty);
    }

    #[test]
    fn zero_rate_zero_probability_and_visual_only_clips_cannot_plant() {
        let clip = drill();
        for clip in [
            crate::battle::TerrainAnimation { rate: 0, ..clip },
            crate::battle::TerrainAnimation {
                probability: 0.0,
                ..clip
            },
            crate::battle::TerrainAnimation {
                spawns_tiberium: false,
                ..clip
            },
        ] {
            let mut s = session(&[], 0);
            bind_drill(&mut s, clip, &neighbors((8, 8)));
            for _ in 0..40 {
                advance(&mut s);
            }
            assert!(s.harvest.field.ore.is_empty());
        }
    }
}
