//! Ground war-factory exit lane knobs: ExitCoord cells, Bib apron, DeployTime delay.
//! Side tables keyed by [`Techno::index`]; no fields added to Techno.

use std::collections::{BTreeMap, BTreeSet};

use rera21_sim::battle::BarracksDoor;

use super::{
    SectionIndex, Techno, eq_key, parse_bool, parse_nonneg_minutes_ticks_900, parse_number,
};

/// Relative-cell exit start, Bib apron flag, and deploy wait for a ground weapons factory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FactoryLane {
    /// Relative start cell from ExitCoord; `None` → foundation center `(w/2, h/2)` floor.
    pub(crate) offset: Option<(i32, i32)>,
    /// Subcell displacement while waiting for the door, in leptons.
    pub(crate) rest: [i16; 3],
    /// `Bib=yes`: easternmost foundation column is the passable apron / door end.
    pub(crate) apron: bool,
    /// `floor(DeployTime × 900)` ticks before the vehicle may leave the factory.
    pub(crate) delay: u32,
    /// Producer mission polling interval, in simulation ticks.
    pub(crate) unload_rate: u32,
}

/// Sparse side tables filled once while building [`super::Rules`].
pub(super) struct FactoryTables {
    pub lanes: BTreeMap<u16, FactoryLane>,
    pub roof_levels: BTreeMap<u16, u8>,
    pub refinery_aprons: BTreeSet<u16>,
    pub barracks: BTreeMap<u16, BarracksDoor>,
    pub considered_aircraft: BTreeSet<u16>,
    /// Building `Techno.index` values with `BaseNormal=no` (default is yes).
    pub non_base_normal: BTreeSet<u16>,
}

/// Scan indexed technos: ground factories → lane map; ConsideredAircraft=yes → flag set.
pub(super) fn build_tables(
    lookup: &SectionIndex<'_>,
    by_id: &BTreeMap<String, Techno>,
) -> FactoryTables {
    let mut lanes = BTreeMap::new();
    let mut roof_levels = BTreeMap::new();
    let mut refinery_aprons = BTreeSet::new();
    let mut barracks = BTreeMap::new();
    let mut considered_aircraft = BTreeSet::new();
    let mut non_base_normal = BTreeSet::new();
    for techno in by_id.values() {
        if parse_bool(
            lookup
                .value(techno.id.as_str(), "ConsideredAircraft")
                .unwrap_or(""),
            false,
        ) {
            considered_aircraft.insert(techno.index);
        }
        // Buildings only: BaseNormal defaults yes; explicit no → not a place anchor.
        if techno.kind == 2
            && !parse_bool(
                lookup.value(techno.id.as_str(), "BaseNormal").unwrap_or(""),
                true,
            )
        {
            non_base_normal.insert(techno.index);
        }
        if techno.kind == 2
            && let Some(door) = parse_barracks_door(lookup, &techno.id)
        {
            barracks.insert(techno.index, door);
        }
        if techno.kind == 2
            && techno.refinery
            && parse_bool(lookup.value(&techno.id, "Bib").unwrap_or(""), false)
        {
            refinery_aprons.insert(techno.index);
        }
        if techno.kind == 2
            && let Some(height) = lookup.value(&techno.id, "Height").and_then(parse_number)
        {
            roof_levels.insert(techno.index, height as u8);
        }
        if let Some(lane) = parse_ground_factory_lane(lookup, techno) {
            lanes.insert(techno.index, lane);
        }
    }
    FactoryTables {
        lanes,
        roof_levels,
        refinery_aprons,
        barracks,
        considered_aircraft,
        non_base_normal,
    }
}

/// Each family tag stands for one exit cell fixed by the engine. A cloning
/// facility has a tag without being a factory. `ExitCoord` only places the
/// recruit behind that exit. It does not move the exit itself.
fn parse_barracks_door(lookup: &SectionIndex<'_>, section: &str) -> Option<BarracksDoor> {
    let exit =
        |key, cell| parse_bool(lookup.value(section, key).unwrap_or(""), false).then_some(cell);
    let exits = [
        exit("GDIBarracks", (1, 2)),
        exit("NODBarracks", (2, 2)),
        exit("YuriBarracks", (2, 1)),
    ];
    exits.iter().any(Option::is_some).then(|| BarracksDoor {
        exits,
        stand: parse_exit_coord_cells(lookup.value(section, "ExitCoord").unwrap_or("")).map_or(
            (0, 0),
            |((x, y), [dx, dy, _])| {
                let point =
                    |cell: i32, rest| cell.saturating_mul(256).saturating_add(i32::from(rest));
                let bound = |n: i32| n.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                (bound(point(x, dx)), bound(point(y, dy)))
            },
        ),
    })
}

fn ground_factory(factory: &str, weapons_factory: Option<&str>, naval: bool) -> bool {
    eq_key(factory, "UnitType") && parse_bool(weapons_factory.unwrap_or(""), false) && !naval
}

/// Scenario placement runs before the indexed rules exist. Only a ground
/// weapons producer with a bib can share its outer column with a map unit.
pub fn has_factory_bib(entries: &[(String, String)]) -> bool {
    let field = |key: &str| {
        entries
            .iter()
            .rev()
            .find(|(k, _)| eq_key(k, key))
            .map(|(_, v)| v.as_str())
    };
    parse_bool(field("Bib").unwrap_or(""), false)
        && ground_factory(
            field("Factory").unwrap_or(""),
            field("WeaponsFactory"),
            parse_bool(field("Naval").unwrap_or(""), false),
        )
}

/// Factory=UnitType + WeaponsFactory=yes + Naval not true → ground war-factory lane.
fn parse_ground_factory_lane(lookup: &SectionIndex<'_>, techno: &Techno) -> Option<FactoryLane> {
    if !ground_factory(
        &techno.factory,
        lookup.value(&techno.id, "WeaponsFactory"),
        techno.naval.naval,
    ) {
        return None;
    }
    let section = techno.id.as_str();
    let apron = parse_bool(lookup.value(section, "Bib").unwrap_or(""), false);
    let (offset, rest) = parse_exit_coord_cells(lookup.value(section, "ExitCoord").unwrap_or(""))
        .map_or((None, [0; 3]), |(cell, pose)| (Some(cell), pose));
    let delay = parse_nonneg_minutes_ticks_900(lookup.value(section, "DeployTime").unwrap_or(""))
        .unwrap_or(0);
    Some(FactoryLane {
        offset,
        rest,
        apron,
        delay,
        unload_rate: lookup
            .value("Unload", "Rate")
            .and_then(super::mission_rate_ticks)
            .unwrap_or(0),
    })
}

/// ExitCoord triple → relative cells via `floor((128 + lepton) / 256)`.
/// Missing / wrong arity / non-finite / overflow → `None` (caller uses foundation center).
fn parse_exit_coord_cells(raw: &str) -> Option<((i32, i32), [i16; 3])> {
    let value = raw.trim();
    if value.is_empty() {
        return None;
    }
    let mut parts = value.split(',');
    let x_raw = parts.next()?.trim();
    let y_raw = parts.next()?.trim();
    let z_raw = parts.next()?.trim();
    if parts.next().is_some() {
        return None;
    }
    if x_raw.is_empty() || y_raw.is_empty() || z_raw.is_empty() {
        return None;
    }
    let x = parse_number(x_raw).filter(|n| n.is_finite())?;
    let y = parse_number(y_raw).filter(|n| n.is_finite())?;
    let z = parse_number(z_raw).filter(|n| n.is_finite())?;
    let lx = floor_to_i64(x)?;
    let ly = floor_to_i64(y)?;
    let cx = leptons_to_rel_cell(lx)?;
    let cy = leptons_to_rel_cell(ly)?;
    let dx = lx - i64::from(cx) * 256;
    let dy = ly - i64::from(cy) * 256;
    let height = i16::try_from(floor_to_i64(z)?).ok()?;
    Some(((cx, cy), [dx as i16, dy as i16, height]))
}

/// `floor(n)` into i64; non-finite already filtered; out-of-range → None.
fn floor_to_i64(n: f64) -> Option<i64> {
    let f = n.floor();
    if !f.is_finite() {
        return None;
    }
    // Reject values outside i64 before cast.
    if f < i64::MIN as f64 || f > i64::MAX as f64 {
        return None;
    }
    Some(f as i64)
}

/// Relative cell: `floor((128 + leptons) / 256)` with checked add and Euclidean floor.
fn leptons_to_rel_cell(leptons: i64) -> Option<i32> {
    let sum = leptons.checked_add(128)?;
    let cell = sum.div_euclid(256);
    if cell < i64::from(i32::MIN) || cell > i64::from(i32::MAX) {
        return None;
    }
    Some(cell as i32)
}

#[cfg(test)]
mod tests {
    use super::super::{Rules, Sections};
    use super::{FactoryLane, leptons_to_rel_cell, parse_exit_coord_cells};

    fn sections(entries: &[(&str, &[(&str, &str)])]) -> Sections {
        let mut map = Sections::new();
        for (name, pairs) in entries {
            map.insert(
                (*name).to_string(),
                pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            );
        }
        map
    }

    #[test]
    fn each_family_tag_fixes_one_exit_and_keeps_the_authored_standing_point() {
        let rules = Rules::new(&sections(&[
            (
                "BuildingTypes",
                &[
                    ("0", "PILE"),
                    ("1", "HAND"),
                    ("2", "BRCK"),
                    ("3", "VATS"),
                    ("4", "BARE"),
                ],
            ),
            (
                "PILE",
                &[
                    ("Factory", "InfantryType"),
                    ("GDIBarracks", "yes"),
                    ("ExitCoord", "-64,64,0"),
                ],
            ),
            (
                "HAND",
                &[
                    ("Factory", "InfantryType"),
                    ("NODBarracks", "yes"),
                    ("ExitCoord", "0,0,0"),
                ],
            ),
            (
                "BRCK",
                &[
                    ("Factory", "InfantryType"),
                    ("YuriBarracks", "yes"),
                    ("ExitCoord", "-64,64,0"),
                ],
            ),
            ("VATS", &[("Cloning", "yes"), ("YuriBarracks", "yes")]),
            (
                "BARE",
                &[("Factory", "InfantryType"), ("ExitCoord", "-64,64,0")],
            ),
        ]));
        let door = |id| rules.barracks_door(rules.get(id).unwrap().index);
        let first = |id| door(id).exits.into_iter().flatten().collect::<Vec<_>>();
        assert_eq!(
            (first("PILE"), door("PILE").stand),
            (vec![(1, 2)], (-64, 64))
        );
        assert_eq!((first("HAND"), door("HAND").stand), (vec![(2, 2)], (0, 0)));
        assert_eq!(
            (first("BRCK"), door("BRCK").stand),
            (vec![(2, 1)], (-64, 64))
        );
        assert_eq!((first("VATS"), door("VATS").stand), (vec![(2, 1)], (0, 0)));
        assert_eq!(door("BARE"), Default::default());
    }

    #[test]
    fn real_war_factory_exit_offset_apron_and_delay() {
        // Verified 5x3 ground factory: ExitCoord 512,256,0 → (2,1); Bib door end x=4; .044 → 39.
        let ini = sections(&[
            ("BuildingTypes", &[("0", "GAWEAP")]),
            ("VehicleTypes", &[("0", "MTNK"), ("1", "BEAG")]),
            (
                "GAWEAP",
                &[
                    ("Strength", "1000"),
                    ("Foundation", "5x3"),
                    ("Factory", "UnitType"),
                    ("WeaponsFactory", "yes"),
                    ("Bib", "yes"),
                    ("ExitCoord", "512,256,0"),
                    ("DeployTime", ".044"),
                ],
            ),
            ("MTNK", &[("Strength", "240"), ("Speed", "6")]),
            (
                "BEAG",
                &[
                    ("Strength", "240"),
                    ("Speed", "8"),
                    ("ConsideredAircraft", "yes"),
                ],
            ),
        ]);
        let rules = Rules::new(&ini);
        let fact = rules.get("GAWEAP").unwrap();
        assert_eq!(fact.foundation, Some((5, 3)));
        let lane = rules
            .factory_lane(fact.index)
            .expect("ground weapons factory lane");
        assert_eq!(
            lane,
            FactoryLane {
                offset: Some((2, 1)),
                rest: [0; 3],
                apron: true,
                delay: 39,
                unload_rate: 0,
            }
        );
        // Door parking relative x = w - 1 when apron (Bib).
        let (w, _h) = fact.foundation.unwrap();
        let (sx, sy) = lane.offset.unwrap();
        assert_eq!((w - 1, sy), (4, 1));
        assert_eq!((sx, sy), (2, 1));

        let tank = rules.get("MTNK").unwrap();
        assert!(!rules.considered_aircraft(tank.index));
        let air = rules.get("BEAG").unwrap();
        assert!(rules.considered_aircraft(air.index));
    }

    #[test]
    fn waiting_position_is_independent_of_apron_and_foundation() {
        assert_eq!(
            parse_exit_coord_cells("384,96,15"),
            Some(((2, 0), [-128, 96, 15]))
        );
        assert_eq!(
            parse_exit_coord_cells("400,100,-1"),
            Some(((2, 0), [-112, 100, -1]))
        );
        let offset = |size: &str, bib: &str, exit: &str| {
            let ini = sections(&[
                ("BuildingTypes", &[("0", "WEAP")]),
                (
                    "WEAP",
                    &[
                        ("Strength", "1000"),
                        ("Foundation", size),
                        ("Factory", "UnitType"),
                        ("WeaponsFactory", "yes"),
                        ("Bib", bib),
                        ("ExitCoord", exit),
                    ],
                ),
            ]);
            let rules = Rules::new(&ini);
            let id = rules.get("WEAP").unwrap().index;
            rules.factory_lane(id).unwrap().offset
        };
        assert_eq!(offset("5x3", "yes", "384, 96, 0"), Some((2, 0)));
        assert_eq!(offset("5x3", "no", "384,96,0"), Some((2, 0)));
        assert_eq!(offset("4x3", "yes", "384,96,0"), Some((2, 0)));
        assert_eq!(offset("5x3", "yes", "384,96,1"), Some((2, 0)));
        assert_eq!(offset("5x3", "yes", "384,96.5,0"), Some((2, 0)));
        assert_eq!(offset("5x3", "yes", "512,0,0"), Some((2, 0)));
        assert_eq!(offset("5x3", "yes", "512,256,0"), Some((2, 1)));
        assert_eq!(offset("5x3", "yes", "512,512,0"), Some((2, 2)));
    }

    #[test]
    fn malformed_exit_coord_falls_back_to_none_center() {
        let ini = sections(&[
            (
                "BuildingTypes",
                &[("0", "BAD1"), ("1", "BAD2"), ("2", "BAD3"), ("3", "OK")],
            ),
            (
                "BAD1",
                &[
                    ("Strength", "800"),
                    ("Foundation", "4x3"),
                    ("Factory", "UnitType"),
                    ("WeaponsFactory", "yes"),
                    ("ExitCoord", "512,256"),
                    ("DeployTime", "0"),
                ],
            ),
            (
                "BAD2",
                &[
                    ("Strength", "800"),
                    ("Foundation", "4x3"),
                    ("Factory", "UnitType"),
                    ("WeaponsFactory", "yes"),
                    ("ExitCoord", "abc,1,0"),
                    ("DeployTime", "1"),
                ],
            ),
            (
                "BAD3",
                &[
                    ("Strength", "800"),
                    ("Foundation", "4x3"),
                    ("Factory", "UnitType"),
                    ("WeaponsFactory", "yes"),
                    ("ExitCoord", "1,2,3,4"),
                    ("DeployTime", ".03"),
                ],
            ),
            (
                "OK",
                &[
                    ("Strength", "800"),
                    ("Foundation", "4x3"),
                    ("Factory", "UnitType"),
                    ("WeaponsFactory", "yes"),
                    // Missing ExitCoord → center.
                    ("Bib", "no"),
                    ("DeployTime", "0"),
                ],
            ),
        ]);
        let rules = Rules::new(&ini);
        for id in ["BAD1", "BAD2", "BAD3", "OK"] {
            let t = rules.get(id).unwrap();
            let lane = rules.factory_lane(t.index).unwrap();
            assert_eq!(lane.offset, None, "{id} uses center fallback");
        }
        assert_eq!(
            rules
                .factory_lane(rules.get("BAD3").unwrap().index)
                .unwrap()
                .delay,
            27
        );
        assert!(
            !rules
                .factory_lane(rules.get("OK").unwrap().index)
                .unwrap()
                .apron
        );
    }

    #[test]
    fn naval_and_non_factory_excluded() {
        let ini = sections(&[
            (
                "BuildingTypes",
                &[
                    ("0", "NAVAL"),
                    ("1", "YARD"),
                    ("2", "NOWEAP"),
                    ("3", "LAND"),
                ],
            ),
            (
                "NAVAL",
                &[
                    ("Strength", "1000"),
                    ("Foundation", "4x4"),
                    ("Factory", "UnitType"),
                    ("WeaponsFactory", "yes"),
                    ("Naval", "yes"),
                    ("ExitCoord", "512,256,0"),
                    ("DeployTime", ".044"),
                ],
            ),
            (
                "YARD",
                &[
                    ("Strength", "1000"),
                    ("Foundation", "4x4"),
                    ("Factory", "BuildingType"),
                    ("WeaponsFactory", "yes"),
                ],
            ),
            (
                "NOWEAP",
                &[
                    ("Strength", "1000"),
                    ("Foundation", "5x3"),
                    ("Factory", "UnitType"),
                    ("WeaponsFactory", "no"),
                    ("ExitCoord", "512,256,0"),
                ],
            ),
            (
                "LAND",
                &[
                    ("Strength", "1000"),
                    ("Foundation", "5x3"),
                    ("Factory", "UnitType"),
                    ("WeaponsFactory", "yes"),
                    ("Naval", "no"),
                    ("Bib", "yes"),
                    ("ExitCoord", "512,256,0"),
                    ("DeployTime", ".044"),
                ],
            ),
        ]);
        let rules = Rules::new(&ini);
        assert!(
            rules
                .factory_lane(rules.get("NAVAL").unwrap().index)
                .is_none()
        );
        assert!(
            rules
                .factory_lane(rules.get("YARD").unwrap().index)
                .is_none()
        );
        assert!(
            rules
                .factory_lane(rules.get("NOWEAP").unwrap().index)
                .is_none()
        );
        let land = rules
            .factory_lane(rules.get("LAND").unwrap().index)
            .unwrap();
        assert_eq!(land.offset, Some((2, 1)));
        assert!(land.apron);
        assert_eq!(land.delay, 39);
    }

    #[test]
    fn case_insensitive_factory_keys() {
        let ini = sections(&[
            ("BuildingTypes", &[("0", "Weap")]),
            ("VehicleTypes", &[("0", "AirThing")]),
            (
                "Weap",
                &[
                    ("Strength", "1000"),
                    ("Foundation", "5x3"),
                    ("Factory", "unittype"),
                    ("WeaponsFactory", "YES"),
                    ("Bib", "Yes"),
                    ("ExitCoord", " 512 , 256 , 0 "),
                    ("DeployTime", "0.044"),
                ],
            ),
            (
                "AirThing",
                &[("Strength", "100"), ("ConsideredAircraft", "YES")],
            ),
        ]);
        let rules = Rules::new(&ini);
        let lane = rules
            .factory_lane(rules.get("Weap").unwrap().index)
            .expect("case-folded UnitType factory");
        assert_eq!(lane.offset, Some((2, 1)));
        assert!(lane.apron);
        assert_eq!(lane.delay, 39);
        assert!(rules.considered_aircraft(rules.get("AirThing").unwrap().index));
    }

    #[test]
    fn base_normal_defaults_yes_walls_excluded() {
        let ini = sections(&[
            (
                "BuildingTypes",
                &[("0", "YARD"), ("1", "WALL"), ("2", "GATE")],
            ),
            ("VehicleTypes", &[("0", "MTNK")]),
            (
                "YARD",
                &[
                    ("Strength", "1000"),
                    ("Foundation", "4x4"),
                    ("ConstructionYard", "yes"),
                ],
            ),
            (
                "WALL",
                &[
                    ("Strength", "300"),
                    ("Foundation", "1x1"),
                    ("Wall", "yes"),
                    ("BaseNormal", "no"),
                ],
            ),
            (
                "GATE",
                &[
                    ("Strength", "400"),
                    ("Foundation", "1x2"),
                    ("BaseNormal", "NO"),
                ],
            ),
            ("MTNK", &[("Strength", "240"), ("BaseNormal", "no")]),
        ]);
        let rules = Rules::new(&ini);
        let yard = rules.get("YARD").unwrap().index;
        let wall = rules.get("WALL").unwrap().index;
        let gate = rules.get("GATE").unwrap().index;
        let tank = rules.get("MTNK").unwrap().index;
        assert!(rules.base_normal(yard), "missing BaseNormal stays yes");
        assert!(!rules.base_normal(wall));
        assert!(!rules.base_normal(gate), "case-insensitive no");
        // Vehicles never enter the non-base-normal set; lookup still false for non-buildings.
        assert!(!rules.base_normal(tank));
        assert!(!rules.base_normal(u16::MAX));
    }

    #[test]
    fn index_bounds_and_negative_exit_floor() {
        let ini = sections(&[
            ("BuildingTypes", &[("0", "NEG")]),
            (
                "NEG",
                &[
                    ("Strength", "800"),
                    ("Foundation", "3x3"),
                    ("Factory", "UnitType"),
                    ("WeaponsFactory", "yes"),
                    // -385 → floor((128-385)/256) = floor(-257/256) = -2
                    ("ExitCoord", "-385,-129,0"),
                    ("DeployTime", "0"),
                ],
            ),
        ]);
        let rules = Rules::new(&ini);
        let idx = rules.get("NEG").unwrap().index;
        assert_eq!(rules.factory_lane(idx).unwrap().offset, Some((-2, -1)));
        // Out-of-range techno index.
        assert!(rules.factory_lane(u16::MAX).is_none());
        assert!(!rules.considered_aircraft(u16::MAX));
        assert!(!rules.considered_aircraft(idx));

        assert_eq!(leptons_to_rel_cell(512), Some(2));
        assert_eq!(leptons_to_rel_cell(256), Some(1));
        assert_eq!(leptons_to_rel_cell(-385), Some(-2));
        assert_eq!(leptons_to_rel_cell(-129), Some(-1));
        // Overflowing lepton sum → None (malformed center path).
        assert_eq!(parse_exit_coord_cells(&format!("{},0,0", i64::MAX)), None);
        assert_eq!(leptons_to_rel_cell(i64::MAX), None);
    }
}
