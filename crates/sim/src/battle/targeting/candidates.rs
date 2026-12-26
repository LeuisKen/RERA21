//! Which objects an automatic search may pick. Orders name their target and
//! never ask here.

use super::super::{Battle, KIND_BASE};

/// A search skips a target whose armor lets less than 2 percent of the
/// warhead's damage through. Orders and return fire still engage it.
const SEARCH_MIN_VERSES: i32 = 20;

/// What an automatic search reads from the type of its target.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SearchTraits {
    /// No search picks it (`LegalTarget=no`, walls, hidden and immune structures).
    pub barred: bool,
    /// `Insignificant=yes`: passed over while it belongs to the map.
    pub insignificant: bool,
    /// A building that has no weapon or poses no threat. A person's units
    /// leave it to orders. Computer houses and map owners do attack it.
    pub harmless: bool,
    /// `Sight` in cells. A person's unit answers an attacker beyond it only
    /// within weapon range. Without a value it answers from any distance.
    pub sight: Option<u16>,
}

impl Battle {
    /// Replace the units that a script team leads. `ids` must be sorted.
    pub fn set_script_members(&mut self, ids: &[u32]) {
        self.script_members.clear();
        self.script_members.extend_from_slice(ids);
    }

    /// A person gives this unit its orders, and no script team leads it.
    pub(super) fn commanded_by_person(&self, i: usize) -> bool {
        self.person_controlled(i)
            && self
                .script_members
                .binary_search(&self.units[i].id)
                .is_err()
    }

    /// Mind control makes a civilian matter to every search. So does a
    /// change of owner for a civilian building.
    fn taken_from_the_map(&self, i: usize) -> bool {
        let unit = self.units[i];
        self.is_controlled(unit.id)
            || self.control.permanent.contains_key(&unit.id)
            || (unit.kind == KIND_BASE && !self.passive_owner(i))
    }

    /// Occupants arm a building and give it a threat of its own.
    fn occupied(&self, i: usize) -> bool {
        let id = self.units[i].id;
        self.is_shelter(id) && self.shelter_cargo_count(id) > 0
    }

    fn searchable(&self, target: usize) -> bool {
        let traits = self.agents[target].search;
        !self.units[target].in_parasite_limbo()
            && !traits.barred
            && (!traits.insignificant || self.taken_from_the_map(target))
    }

    /// Targets for a search that acts for a whole side instead of a unit.
    pub(in crate::battle) fn auto_candidate(&self, target: usize) -> bool {
        self.searchable(target) && (!self.agents[target].search.harmless || self.occupied(target))
    }

    /// Type and owner rules for a contact of `attacker`. They also hold for a
    /// contact that is already engaged, so the warhead is not tested here.
    pub(in crate::battle) fn acquisition_candidate(&self, attacker: usize, target: usize) -> bool {
        // Secondary-only land fire is an explicit order capability. A threat
        // search tests the occupied surface before scoring the contact.
        if self.agents[attacker].naval.land == 2 && !self.air_target(target) {
            let u = self.units[target];
            if !self.cell_is_water(u.x, u.y) {
                return false;
            }
        }
        self.searchable(target)
            && (!self.agents[target].search.harmless
                || !self.commanded_by_person(attacker)
                || self.occupied(target))
    }

    /// The warhead that `attacker` would use does enough harm to start a
    /// fight. A target without an eligible weapon is left to the caller.
    pub(in crate::battle) fn worth_firing_at(&self, attacker: usize, target: usize) -> bool {
        let Some(spec) = self.agents[attacker].spec.as_ref() else {
            return true;
        };
        let armor = usize::from(self.agents[target].spec.map_or(0, |s| s.armor).min(10));
        if Self::verses_worthwhile(&spec.verses, armor)
            && spec
                .secondary
                .is_none_or(|s| Self::verses_worthwhile(&s.verses, armor))
        {
            return true;
        }
        self.select_engage_weapon(attacker, target)
            .is_none_or(|(_, weapon)| Self::verses_worthwhile(weapon.verses, armor))
    }

    pub(in crate::battle) fn verses_worthwhile(verses: &[i32; 11], armor: usize) -> bool {
        verses[armor] >= SEARCH_MIN_VERSES
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{
        KIND_INFANTRY, KIND_TANK, Order, Quarters, SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER,
        TARGETS_GROUND, Unit, UnitSpec, WeaponSpec,
    };
    use alloc::vec;

    const HARMLESS: SearchTraits = SearchTraits {
        barred: false,
        insignificant: false,
        harmless: true,
        sight: None,
    };

    fn gun(verses: i32) -> UnitSpec {
        UnitSpec {
            max_hp: 100,
            targets: TARGETS_GROUND,
            range_256: 5 * 256,
            damage: 10,
            rof: 10,
            speed: 4,
            armor: 0,
            verses: [verses; 11],
            secondary: None,
        }
    }

    /// Unit 1 stands next to unit 2. Seats 0 (a person) and 1 (a computer)
    /// share the field with the owner of the map objects.
    fn pair(actor: u8, victim: u8, kind: u8) -> Battle {
        let unit = |id, side, kind, x| Unit {
            id,
            side,
            kind,
            x,
            y: 2,
            hp: 100,
        };
        let mut b = Battle::new(
            24,
            6,
            vec![
                unit(1, actor, KIND_TANK, 2),
                unit(2, victim, kind, 4),
                unit(5, victim, KIND_INFANTRY, 16),
                unit(8, SIDE_PLAYER, KIND_TANK, 22),
                unit(9, SIDE_ENEMY, KIND_TANK, 23),
            ],
            vec![false; 144],
        );
        assert!(b.set_skirmish_teams(&[(SIDE_PLAYER, 0), (SIDE_ENEMY, 0)]));
        assert!(b.configure(1, gun(1000)));
        b
    }

    fn found(b: &mut Battle) -> bool {
        b.prepare_targeting_index();
        b.nearest_hostile_in_weapon_range(0) == Some(2)
    }

    #[test]
    fn only_a_person_leaves_a_harmless_building_alone() {
        for (actor, victim, expected) in [
            (SIDE_PLAYER, SIDE_ENEMY, false),
            (SIDE_ENEMY, SIDE_PLAYER, true),
            (SIDE_NEUTRAL, SIDE_PLAYER, true),
            (SIDE_NEUTRAL, SIDE_ENEMY, true),
        ] {
            let mut b = pair(actor, victim, KIND_BASE);
            assert!(found(&mut b), "a plain building is a target for {actor}");
            assert!(b.configure_search(2, HARMLESS));
            assert_eq!(found(&mut b), expected, "{actor} against {victim}");
            assert!(b.configure_search(
                2,
                SearchTraits {
                    barred: true,
                    ..HARMLESS
                }
            ));
            assert!(!found(&mut b));
        }
    }

    #[test]
    fn a_script_team_of_the_player_picks_harmless_buildings() {
        let mut b = Battle::new(
            8,
            6,
            vec![
                Unit {
                    id: 1,
                    side: SIDE_PLAYER,
                    kind: KIND_TANK,
                    x: 2,
                    y: 2,
                    hp: 100,
                },
                Unit {
                    id: 2,
                    side: SIDE_NEUTRAL,
                    kind: KIND_BASE,
                    x: 4,
                    y: 2,
                    hp: 100,
                },
            ],
            vec![false; 48],
        );
        b.set_campaign(true);
        b.configure_mission_houses(Some(1), []);
        b.assign_mission_house(2, 2);
        assert!(b.configure(1, gun(1000)));
        assert!(b.configure_search(2, HARMLESS));
        assert!(!found(&mut b));
        b.set_script_members(&[1]);
        assert!(found(&mut b));
        b.set_script_members(&[]);
        // Another house of the mission acts like a computer until the player
        // is allowed to command it.
        b.units[0].side = SIDE_ENEMY;
        b.assign_mission_house(1, 7);
        assert!(found(&mut b));
        b.set_mission_controlled_houses([7]);
        assert!(!found(&mut b));
    }

    #[test]
    fn occupants_make_a_harmless_building_a_target() {
        let mut b = pair(SIDE_PLAYER, SIDE_ENEMY, KIND_BASE);
        assert!(b.configure_quarters(
            2,
            Quarters {
                capacity: 5,
                ..Default::default()
            }
        ));
        assert!(b.configure_search(
            2,
            SearchTraits {
                insignificant: true,
                ..HARMLESS
            }
        ));
        assert!(!found(&mut b));
        b.embark_at(2, 1, 2, true);
        assert!(found(&mut b));
    }

    #[test]
    fn mind_control_makes_an_insignificant_civilian_a_target() {
        let insignificant = SearchTraits {
            insignificant: true,
            ..Default::default()
        };
        let mut b = pair(SIDE_ENEMY, SIDE_PLAYER, KIND_INFANTRY);
        assert!(b.configure_search(2, insignificant));
        assert!(!found(&mut b));
        b.control.permanent.insert(2, 0);
        assert!(found(&mut b));
        assert!(b.configure_search(
            2,
            SearchTraits {
                barred: true,
                ..insignificant
            }
        ));
        assert!(!found(&mut b));
    }

    #[test]
    fn a_search_needs_two_percent_and_an_order_needs_any_damage() {
        for (verses, expected) in [(20, true), (19, false), (10, false)] {
            let mut b = pair(SIDE_ENEMY, SIDE_PLAYER, KIND_TANK);
            assert!(b.configure(1, gun(verses)));
            assert_eq!(found(&mut b), expected, "{verses}");
            assert_eq!(b.hunt_nearest_foe(0) == Some(2), expected);
            assert!(b.can_engage_target(0, 1));
            // A contact that is already engaged stays valid.
            b.agents[0].order = Order::Guard { target: 2 };
            assert!(b.maneuver_target_valid(0, 2));
        }
        // The slot that would fire decides, not the strongest warhead.
        let mut b = pair(SIDE_ENEMY, SIDE_PLAYER, KIND_TANK);
        let mut spec = gun(10);
        spec.secondary = Some(WeaponSpec {
            targets: TARGETS_GROUND,
            range_256: 5 * 256,
            damage: 10,
            rof: 10,
            verses: [1000; 11],
        });
        assert!(b.configure(1, spec));
        assert!(!found(&mut b));
        spec.verses = [0; 11];
        assert!(b.configure(1, spec));
        assert!(found(&mut b));
    }
}
