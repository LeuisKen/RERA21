//! Resolve lobby exclusions before catalogs and construction plans are created.
use super::{BTreeMap, BTreeSet, SectionIndex, Techno, parse_bool};

#[derive(Clone, Debug, Default)]
pub(crate) struct PowerAccess {
    disabled: BTreeSet<String>,
    excluded_hosts: BTreeSet<u16>,
}

impl PowerAccess {
    pub(super) fn read(
        lookup: &SectionIndex<'_>,
        types: &BTreeMap<String, Techno>,
        enabled: bool,
        base_game: bool,
    ) -> Self {
        let mut access = Self::default();
        if enabled {
            return access;
        }
        for (_, id) in lookup.get("SuperWeaponTypes").unwrap_or_default() {
            let name = id.trim();
            if lookup
                .value(name, "DisableableFromShell")
                .is_some_and(|v| parse_bool(v, false))
            {
                access.disabled.insert(name.to_ascii_lowercase());
            }
        }
        if access.disabled.is_empty() {
            return access;
        }
        let tech = lookup.value("AI", "BuildTech").unwrap_or_default();
        for host in types.values().filter(|t| t.kind == 2) {
            // Research buildings remain prerequisites in the expansion. Their
            // powers still obey the option independently for both mount slots.
            if !base_game
                && tech
                    .split(',')
                    .any(|name| name.trim().eq_ignore_ascii_case(&host.id))
            {
                continue;
            }
            if let Some(primary) = lookup.value(&host.id, "SuperWeapon")
                && !access.granted(&primary.trim().to_ascii_lowercase())
            {
                access.excluded_hosts.insert(host.index);
            }
        }
        access
    }

    pub(crate) fn granted(&self, lower_id: &str) -> bool {
        !self.disabled.contains(lower_id)
    }

    pub(crate) fn buildable(&self, index: u16) -> bool {
        !self.excluded_hosts.contains(&index)
    }
}
