//! Scripted staging depends on the commander's house, even when several
//! different houses share the same tactical side.
use super::{Battle, HashMap};
use crate::rules::Techno;
use rera21_sim::battle::{BaseSite, HomeBase, mean_cell};

type Cell = (i32, i32);

#[derive(Default)]
struct House {
    members: Vec<u32>,
    next: Vec<u32>,
    sites: Vec<BaseSite>,
    base: Option<HomeBase>,
    alternate: Option<Cell>,
    hostilities: Vec<(usize, u32)>,
    rival: Option<usize>,
    reassess: bool,
}

impl House {
    fn refresh<'a>(&mut self, battle: &Battle, lookup: &impl Fn(u32) -> Option<&'a Techno>) {
        if self.next == self.members {
            return;
        }
        // Sample the live roster before appending the last arrival.
        // Soldiers and structures in limbo cannot contribute to the centre.
        let arrival = self
            .next
            .iter()
            .copied()
            .filter(|id| self.members.binary_search(id).is_err())
            .max_by_key(|id| battle.script_site(*id).map(|v| v.0));
        self.sites.clear();
        for &id in &self.next {
            if Some(id) != arrival
                && let Some((_, at)) = battle.script_site(id)
            {
                self.sites.push(BaseSite {
                    at,
                    weight: 1 + lookup(id).map_or(0, |t| t.cost / 1000),
                });
            }
        }
        self.base = mean_cell(&self.sites).and_then(|mean| {
            let centre = battle.open_base_cell(mean, battle.tick_count().saturating_sub(1));
            battle.home_base_at(centre, &self.sites)
        });
        std::mem::swap(&mut self.members, &mut self.next);
    }

    fn centre(&self) -> Option<Cell> {
        self.alternate
            .filter(|&cell| cell != (0, 0))
            .or_else(|| self.base.map(|base| base.centre))
    }

    fn hit(&mut self, from: usize, amount: u32) {
        if amount == 0 {
            return;
        }
        self.reassess = true;
        match self.hostilities.binary_search_by_key(&from, |p| p.0) {
            Ok(i) => self.hostilities[i].1 = self.hostilities[i].1.saturating_add(amount),
            Err(i) => self.hostilities.insert(i, (from, amount)),
        }
    }

    fn enemy(&self, battle: &Battle, owner: usize, order: &[usize]) -> Option<usize> {
        // Passive decay never changes the enemy. A hit or a treaty does.
        if !self.reassess
            && self
                .rival
                .is_none_or(|r| battle.mission_enemy_house(owner as u32, r as u32))
        {
            return self.rival;
        }
        // Population slots can differ from scenario declaration order.
        let mut best = 0;
        let mut enemy = None;
        for &(slot, value) in &self.hostilities {
            if (value > best
                || value == best && enemy.is_some_and(|id| order.get(slot) < order.get(id)))
                && battle.mission_enemy_house(owner as u32, slot as u32)
            {
                enemy = Some(slot);
                best = value;
            }
        }
        enemy
    }
}

#[derive(Default)]
pub(in crate::mission) struct Rallies {
    houses: Vec<House>,
    order: Vec<usize>,
    pub(super) distance: u32,
    pub(super) stray: u32,
    last_visit: Option<u32>,
}

impl Rallies {
    pub(super) fn new() -> Self {
        Self {
            stray: 3 * 256,
            ..Self::default()
        }
    }

    pub(in crate::mission) fn bind_order(
        &mut self,
        rows: &[(String, String)],
        slots: &HashMap<String, usize>,
    ) {
        self.order.resize(slots.len(), usize::MAX);
        for (i, (_, name)) in rows.iter().enumerate() {
            if let Some(&slot) = slots.get(&super::normalize(name)) {
                self.order[slot] = self.order[slot].min(i);
            }
        }
    }

    pub(in crate::mission) fn begin(&mut self, count: usize) {
        self.houses.resize_with(count, House::default);
        for h in &mut self.houses {
            h.next.clear();
        }
    }

    pub(in crate::mission) fn building(&mut self, owner: usize, id: u32) {
        self.houses[owner].next.push(id);
    }

    pub(in crate::mission) fn treaty(&mut self, owner: usize, other: usize, allied: bool) {
        if let Some(house) = self.houses.get_mut(owner) {
            if allied {
                house.reassess = true;
                house.hostilities.retain(|&(slot, _)| slot != other);
            } else {
                house.hit(other, 1);
            }
        }
    }

    pub(in crate::mission) fn observe_base(
        &self,
        slot: usize,
        scored: bool,
        obs: &mut super::super::recruit::HouseObs,
    ) {
        if let Some(house) = self.houses.get(slot) {
            obs.base = house
                .alternate
                .filter(|&at| at != (0, 0))
                .or_else(|| house.base.filter(|_| scored).map(|base| base.centre));
            obs.rival = house.rival;
        }
    }

    pub(in crate::mission) fn alternate(&mut self, owner: usize, cell: Option<Cell>) {
        if let Some(house) = self.houses.get_mut(owner) {
            house.alternate = cell;
        }
    }

    fn observe<'a>(&mut self, battle: &Battle, lookup: impl Fn(u32) -> Option<&'a Techno>) {
        let tick = battle.tick_count();
        if self.last_visit == Some(tick) {
            return;
        }
        self.last_visit = Some(tick);
        for house in &mut self.houses {
            house.refresh(battle, &lookup);
            if tick.is_multiple_of(100) {
                for (_, v) in &mut house.hostilities {
                    if *v > 1 {
                        *v -= 1;
                    }
                }
            }
        }
        for &(victim, to, from, loss) in battle.settled_house_hits() {
            let (to, from) = (to as usize, from as usize);
            let Some(t) = lookup(victim) else {
                continue;
            };
            if t.strength <= 0 || loss <= 0 {
                continue;
            }
            let delta = (u64::from(t.cost) * loss as u64 / t.strength as u64)
                .min(u64::from(u32::MAX)) as u32;
            if let Some(house) = self.houses.get_mut(to) {
                house.hit(from, delta);
            }
        }
        for (owner, house) in self.houses.iter_mut().enumerate() {
            if house.reassess {
                house.rival = house.enemy(battle, owner, &self.order);
                house.reassess = false;
            }
        }
    }
}

impl super::super::Mission {
    pub(crate) fn recruit_base(&self, slot: u32) -> Option<HomeBase> {
        let house = self.scripted.rallies.as_ref()?.houses.get(slot as usize)?;
        let mut base = house.base?;
        if let Some(centre) = house.alternate.filter(|&cell| cell != (0, 0)) {
            base.centre = centre;
        }
        Some(base)
    }

    /// Where helpers return to. A house without a measured base uses the origin of the map.
    pub(in crate::mission) fn relief_base(&self, slot: u32) -> HomeBase {
        self.recruit_base(slot).unwrap_or_else(|| HomeBase {
            centre: self.base_centre(slot),
            ..HomeBase::default()
        })
    }

    /// The enemy of a house: its hits and declarations of war weigh most. A
    /// mission starts without one, even next to a hostile base.
    pub(in crate::mission) fn rival(&self, slot: u32) -> Option<u32> {
        let house = self.scripted.rallies.as_ref()?.houses.get(slot as usize)?;
        u32::try_from(house.rival?).ok()
    }

    /// Centre of the base, or the origin of the map for a house without one.
    pub(in crate::mission) fn base_centre(&self, slot: u32) -> (i32, i32) {
        let houses = self.scripted.rallies.as_ref().map(|book| &book.houses);
        houses
            .and_then(|houses| houses.get(slot as usize))
            .and_then(House::centre)
            .unwrap_or_default()
    }

    pub(crate) fn observe_rallies<'a>(
        &mut self,
        battle: &Battle,
        lookup: impl Fn(u32) -> Option<&'a Techno>,
    ) {
        if let Some(book) = self.scripted.rallies.as_mut() {
            book.observe(battle, lookup);
        }
    }
}

impl super::Teams {
    pub(super) fn rally_cell(
        &self,
        battle: &mut Battle,
        side: u8,
        members: &[u32],
        near_enemy: bool,
    ) -> Option<Cell> {
        let book = self.rallies.as_ref()?;
        let leader = *battle.script_commander(side, members, &self.leadership)?;
        let owner = battle.mission_house(leader.id)? as usize;
        let house = book.houses.get(owner)?;
        let home = house.centre();
        let (x, y) = match house.enemy(battle, owner, &book.order) {
            Some(slot) => {
                let rival = book.houses.get(slot)?;
                let enemy = rival.centre();
                if near_enemy {
                    Battle::project_base_rally(
                        enemy?,
                        home.unwrap_or((leader.x, leader.y)),
                        book.distance,
                    )
                } else {
                    Battle::project_house_direction(home?, enemy, book.distance)
                }
            }
            None if near_enemy => return None,
            None => battle.draw_base_rally(home?, book.distance),
        };
        battle.team_assembly_cell(
            leader.id,
            x.clamp(0, battle.map_width() - 1),
            y.clamp(0, battle.map_height() - 1),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn projection_preserves_partial_cells_and_zero_length() {
        assert_eq!(Battle::project_base_rally((6, 7), (9, 11), 10), (12, 15));
        assert_eq!(Battle::project_base_rally((12, 15), (9, 11), 10), (6, 7));
        assert_eq!(Battle::project_base_rally((6, 7), (6, 7), 10), (6, 7));
        assert_eq!(Battle::project_base_rally((6, 7), (6, 11), 0), (6, 7));
        assert_eq!(Battle::project_base_rally((5, 7), (7, 9), 5), (9, 10));
        assert_eq!(Battle::project_base_rally((0, 0), (39, 15), 30), (28, 10));
        assert_eq!(Battle::project_base_rally((6, 7), (6, 2), 5), (6, 2));
        assert_eq!(Battle::project_base_rally((10, 10), (11, 18), 20), (13, 30));
    }

    #[test]
    fn absent_rival_centre_still_supplies_a_heading_for_home_staging() {
        // A two-axis bearing distinguishes the world origin from cell zero.
        assert_eq!(Battle::project_house_direction((0, 0), None, 10), (-7, -7));
        assert_eq!(
            Battle::project_house_direction((0, 0), Some((0, 0)), 10),
            (0, 0)
        );
        assert_eq!(Battle::project_house_direction((6, 2), None, 0), (6, 2));
    }

    #[test]
    fn equal_rivals_use_stable_order_and_respect_treaties() {
        let mut battle = Battle::new(8, 8, vec![], vec![false; 64]);
        battle.set_campaign(true);
        battle.configure_mission_houses(None, []);
        let mut house = House::default();
        assert_eq!(house.enemy(&battle, 0, &[]), None);
        house.hit(2, 10);
        house.hit(1, 5);
        assert_eq!(house.enemy(&battle, 0, &[]), Some(2));
        house.hit(1, 5);
        assert_eq!(house.enemy(&battle, 0, &[]), Some(1));
        assert_eq!(house.enemy(&battle, 0, &[1, 2, 0]), Some(2));
        battle.set_house_alliance(0, 1, true);
        assert_eq!(house.enemy(&battle, 0, &[]), Some(2));
        battle.set_house_alliance(0, 2, true);
        assert_eq!(house.enemy(&battle, 0, &[]), None);
    }

    #[test]
    fn superweapons_look_home_until_the_house_has_an_enemy() {
        let map = serde_json::from_value(serde_json::json!({
            "Basic": [["Player", "Local"]],
            "Houses": [["0", "Local"], ["1", "Remote"], ["2", "Other"]],
            "Local": [["Credits", "1"]],
            "Remote": [["Credits", "1"]],
            "Other": [["Credits", "1"]]
        }))
        .unwrap();
        let mut mission =
            super::super::super::Mission::with_rules(&map, Some(&Default::default()), "normal");
        let slots = mission.house_pop_index.clone();
        mission.recruits.refresh_house_order(&slots);
        let slot = |name: &str| slots[name] as u32;
        let mut battle = Battle::new(8, 8, vec![], vec![false; 64]);
        battle.set_campaign(true);
        battle.configure_mission_houses(Some(slot("LOCAL")), []);
        let book = mission.scripted.rallies.as_mut().unwrap();
        book.alternate(slots["LOCAL"], Some((6, 1)));
        book.alternate(slots["REMOTE"], Some((1, 6)));
        let mut look = |mission: &mut super::super::super::Mission| {
            battle.tick();
            mission.observe_rallies(&battle, |_| None);
            let target = mission.power_target(slot("REMOTE"));
            (target.enemy, target.rally)
        };
        assert_eq!(look(&mut mission), (None, (1, 6)));
        let remote = slots["REMOTE"];
        let treaty = |mission: &mut super::super::super::Mission, other: &str, allied| {
            let book = mission.scripted.rallies.as_mut().unwrap();
            book.treaty(remote, slots[other], allied);
        };
        treaty(&mut mission, "LOCAL", false);
        let enemy = Some(slot("LOCAL"));
        assert_eq!(look(&mut mission), (enemy, (6, 1)));
        treaty(&mut mission, "LOCAL", true);
        treaty(&mut mission, "OTHER", false);
        // The new enemy has no base.
        let enemy = Some(slot("OTHER"));
        assert_eq!(look(&mut mission), (enemy, (0, 0)));
    }
}
