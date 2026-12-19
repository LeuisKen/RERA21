//! ResourceDestination / ResourceGatherer flags and ordered AI economy candidates.
//! Side tables keyed by [`Techno::index`]; ordered lists from General.HarvesterUnit
//! and AI.BuildRefinery. No fields added to Techno.

use std::collections::BTreeMap;

use super::{SectionIndex, Techno, parse_bool, parse_list};

/// Per-type resource role flags (ResourceDestination / ResourceGatherer).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ResourceFlags {
    pub destination: bool,
    pub gatherer: bool,
}

/// Sparse side tables filled once while building [`super::Rules`].
pub(super) struct ResourceEconomyTables {
    pub flags: BTreeMap<u16, ResourceFlags>,
    pub harvester_units: Vec<String>,
    pub build_refinery: Vec<String>,
}

/// Scan indexed technos for resource flags; capture ordered economy name lists.
pub(super) fn build_tables(
    lookup: &SectionIndex<'_>,
    by_id: &BTreeMap<String, Techno>,
) -> ResourceEconomyTables {
    let mut flags = BTreeMap::new();
    for techno in by_id.values() {
        let section = techno.id.as_str();
        let destination = parse_bool(
            lookup.value(section, "ResourceDestination").unwrap_or(""),
            false,
        );
        let gatherer = parse_bool(
            lookup.value(section, "ResourceGatherer").unwrap_or(""),
            false,
        );
        if destination || gatherer {
            flags.insert(
                techno.index,
                ResourceFlags {
                    destination,
                    gatherer,
                },
            );
        }
    }
    let harvester_units = parse_list(lookup.value("General", "HarvesterUnit").unwrap_or(""));
    let build_refinery = parse_list(lookup.value("AI", "BuildRefinery").unwrap_or(""));
    ResourceEconomyTables {
        flags,
        harvester_units,
        build_refinery,
    }
}

/// First General.HarvesterUnit entry that exists as a vehicle and matches faction owners.
pub(super) fn standard_miner_for<'a>(
    by_id: &'a BTreeMap<String, Techno>,
    harvester_units: &[String],
    faction: u8,
    countries: Option<&BTreeMap<String, super::Country>>,
) -> Option<&'a Techno> {
    for name in harvester_units {
        let Some(techno) = super::map_get_normalized(by_id, name) else {
            continue;
        };
        if techno.kind != 1 {
            continue;
        }
        if super::faction_owns_with_countries(faction, techno, countries) {
            return Some(techno);
        }
    }
    None
}

/// First AI.BuildRefinery entry that exists as a building and matches faction owners.
pub(super) fn buildable_refinery_for<'a>(
    by_id: &'a BTreeMap<String, Techno>,
    build_refinery: &[String],
    faction: u8,
    countries: Option<&BTreeMap<String, super::Country>>,
) -> Option<&'a Techno> {
    for name in build_refinery {
        let Some(techno) = super::map_get_normalized(by_id, name) else {
            continue;
        };
        if techno.kind != 2 {
            continue;
        }
        if super::faction_owns_with_countries(faction, techno, countries) {
            return Some(techno);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::{Rules, Sections};
    use super::ResourceFlags;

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
    fn custom_resource_flags_by_techno_index() {
        let ini = sections(&[
            ("BuildingTypes", &[("0", "CUSTREF"), ("1", "PLAIN")]),
            ("VehicleTypes", &[("0", "CUSTMINE"), ("1", "TANK")]),
            (
                "CUSTREF",
                &[
                    ("Strength", "800"),
                    ("ResourceDestination", "yes"),
                    ("ResourceGatherer", "yes"),
                    ("Owner", "British"),
                ],
            ),
            (
                "PLAIN",
                &[
                    ("Strength", "800"),
                    ("Refinery", "yes"),
                    ("Owner", "British"),
                ],
            ),
            (
                "CUSTMINE",
                &[
                    ("Strength", "240"),
                    ("Speed", "4"),
                    ("ResourceGatherer", "yes"),
                    ("Owner", "British"),
                ],
            ),
            (
                "TANK",
                &[
                    ("Strength", "240"),
                    ("Speed", "6"),
                    ("Harvester", "yes"),
                    ("Owner", "British"),
                ],
            ),
        ]);
        let rules = Rules::new(&ini);
        let pad = rules.get("CUSTREF").unwrap();
        assert_eq!(
            rules.resource_flags(pad.index),
            ResourceFlags {
                destination: true,
                gatherer: true,
            }
        );
        let plain = rules.get("PLAIN").unwrap();
        assert_eq!(rules.resource_flags(plain.index), ResourceFlags::default());
        let mine = rules.get("CUSTMINE").unwrap();
        assert_eq!(
            rules.resource_flags(mine.index),
            ResourceFlags {
                destination: false,
                gatherer: true,
            }
        );
        let tank = rules.get("TANK").unwrap();
        assert_eq!(rules.resource_flags(tank.index), ResourceFlags::default());
    }

    #[test]
    fn harvester_unit_and_build_refinery_respect_config_order_and_owners() {
        let ini = sections(&[
            (
                "General",
                &[("HarvesterUnit", "FOREIGN,FIRSTMINE,SECONDMINE")],
            ),
            ("AI", &[("BuildRefinery", "FOREIGNPAD,FIRSTPAD,SECONDPAD")]),
            (
                "BuildingTypes",
                &[("0", "FOREIGNPAD"), ("1", "FIRSTPAD"), ("2", "SECONDPAD")],
            ),
            (
                "VehicleTypes",
                &[("0", "FOREIGN"), ("1", "FIRSTMINE"), ("2", "SECONDMINE")],
            ),
            (
                "FOREIGNPAD",
                &[
                    ("Strength", "800"),
                    ("Owner", "YuriCountry,Yuri"),
                    ("UndeploysInto", "FOREIGN"),
                ],
            ),
            (
                "FIRSTPAD",
                &[
                    ("Strength", "800"),
                    ("Owner", "British,Alliance"),
                    ("UndeploysInto", "FIRSTMINE"),
                    ("ResourceDestination", "yes"),
                ],
            ),
            (
                "SECONDPAD",
                &[
                    ("Strength", "800"),
                    ("Owner", "British,Alliance"),
                    ("UndeploysInto", "SECONDMINE"),
                    ("ResourceDestination", "yes"),
                ],
            ),
            (
                "FOREIGN",
                &[
                    ("Strength", "240"),
                    ("Speed", "4"),
                    ("Owner", "YuriCountry,Yuri"),
                    ("ResourceGatherer", "yes"),
                ],
            ),
            (
                "FIRSTMINE",
                &[
                    ("Strength", "240"),
                    ("Speed", "4"),
                    ("Owner", "British,Alliance"),
                    ("ResourceGatherer", "yes"),
                ],
            ),
            (
                "SECONDMINE",
                &[
                    ("Strength", "240"),
                    ("Speed", "4"),
                    ("Owner", "British,Alliance"),
                    ("ResourceGatherer", "yes"),
                ],
            ),
        ]);
        let rules = Rules::new(&ini);
        let miner = rules.standard_miner_for(0).expect("allied miner");
        assert!(eq_id(&miner.id, "FIRSTMINE"));
        let pad = rules.buildable_refinery_for(0).expect("allied pad");
        assert!(eq_id(&pad.id, "FIRSTPAD"));
        // Yuri seat skips allied-only entries and takes the foreign-owned ones.
        let yuri_miner = rules.standard_miner_for(2).expect("yuri miner");
        assert!(eq_id(&yuri_miner.id, "FOREIGN"));
        let yuri_pad = rules.buildable_refinery_for(2).expect("yuri pad");
        assert!(eq_id(&yuri_pad.id, "FOREIGNPAD"));
    }

    #[test]
    fn slave_path_when_no_owned_standard_miner() {
        let ini = sections(&[
            ("General", &[("HarvesterUnit", "CMIN")]),
            ("AI", &[("BuildRefinery", "YAREFN")]),
            ("BuildingTypes", &[("0", "YAREFN")]),
            ("VehicleTypes", &[("0", "CMIN"), ("1", "SMIN")]),
            (
                "YAREFN",
                &[
                    ("Strength", "800"),
                    ("Owner", "YuriCountry,Yuri"),
                    ("UndeploysInto", "SMIN"),
                    ("ResourceDestination", "yes"),
                ],
            ),
            (
                "CMIN",
                &[
                    ("Strength", "240"),
                    ("Speed", "4"),
                    ("Owner", "British,Alliance"),
                    ("ResourceGatherer", "yes"),
                ],
            ),
            (
                "SMIN",
                &[
                    ("Strength", "240"),
                    ("Speed", "4"),
                    ("Owner", "YuriCountry,Yuri"),
                    ("ResourceGatherer", "yes"),
                ],
            ),
        ]);
        let rules = Rules::new(&ini);
        assert!(rules.standard_miner_for(2).is_none());
        let pad = rules.buildable_refinery_for(2).expect("yuri refinery");
        assert!(eq_id(&pad.undeploys_into, "SMIN"));
    }

    #[test]
    fn missing_economy_lists_yield_no_candidates() {
        let ini = sections(&[
            ("BuildingTypes", &[("0", "GAREFN")]),
            ("VehicleTypes", &[("0", "CMIN")]),
            (
                "GAREFN",
                &[
                    ("Strength", "800"),
                    ("Owner", "British"),
                    ("ResourceDestination", "yes"),
                ],
            ),
            (
                "CMIN",
                &[
                    ("Strength", "240"),
                    ("Speed", "4"),
                    ("Owner", "British"),
                    ("ResourceGatherer", "yes"),
                ],
            ),
        ]);
        let rules = Rules::new(&ini);
        assert!(rules.standard_miner_for(0).is_none());
        assert!(rules.buildable_refinery_for(0).is_none());
        assert!(
            rules
                .resource_flags(rules.get("GAREFN").unwrap().index)
                .destination
        );
    }

    fn eq_id(a: &str, b: &str) -> bool {
        a.eq_ignore_ascii_case(b)
    }
}
