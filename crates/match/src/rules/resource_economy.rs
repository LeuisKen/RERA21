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
mod tests;
