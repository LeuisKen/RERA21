//! CountryType index from rules+map `[Countries]` onto actual `[Houses]` names.
//! Trigger house parameters are CountryType ordinals, not `[Houses]` slots.
//! House AI / MakeAlly / WinnerIs resolve CountryType ids through this table.

use std::collections::{HashMap, HashSet};

use super::{SectionIndex, Sections, entry, is_none, normalize};

/// Build CountryType id → normalized house name.
///
/// Base list comes from `rule_sections` `[Countries]` (may already include map
/// appends). Map `[Countries]` names are then appended in order with
/// case-insensitive dedup — numeric keys never overwrite. Each house in map
/// `[Houses]` maps via its section `Country` (else the house name) to that
/// 0-based country id; first house wins on collision. Returns `None` when the
/// base table is missing/empty or no house mounts a listed country.
pub(crate) fn resolve(
    sections: &Sections,
    rule_sections: Option<&Sections>,
) -> Option<HashMap<i64, String>> {
    let rules = rule_sections?;
    let rule_index = SectionIndex::new(rules);
    let base_entries = rule_index.get("Countries")?;

    let mut countries = Vec::new();
    let mut seen = HashSet::new();
    push_unique_names(&mut countries, &mut seen, base_entries);
    if countries.is_empty() {
        return None;
    }

    let map_index = SectionIndex::new(sections);
    if let Some(map_entries) = map_index.get("Countries") {
        push_unique_names(&mut countries, &mut seen, map_entries);
    }

    let mut id_by_country: HashMap<String, i64> = HashMap::with_capacity(countries.len());
    for (slot, name) in countries.iter().enumerate() {
        id_by_country.insert(name.clone(), slot as i64);
    }

    let house_list = map_index.get("Houses")?;
    let mut out: HashMap<i64, String> = HashMap::new();
    for (_, house_name) in house_list {
        let house_name = house_name.trim();
        if house_name.is_empty() || is_none(house_name) {
            continue;
        }
        let house_key = normalize(house_name);
        let country_raw = map_index
            .get(house_name)
            .and_then(|entries| entry(entries, "Country"))
            .map(str::trim)
            .filter(|s| !s.is_empty() && !is_none(s))
            .unwrap_or(house_name);
        let country_key = normalize(country_raw);
        let Some(&cid) = id_by_country.get(&country_key) else {
            continue;
        };
        out.entry(cid).or_insert(house_key);
    }

    if out.is_empty() { None } else { Some(out) }
}

fn push_unique_names(
    out: &mut Vec<String>,
    seen: &mut HashSet<String>,
    entries: &[(String, String)],
) {
    for (_, value) in entries {
        let name = value.trim();
        if name.is_empty() || is_none(name) {
            continue;
        }
        let key = normalize(name);
        if !seen.insert(key.clone()) {
            continue;
        }
        out.push(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sections(rows: &[(&str, &[(&str, &str)])]) -> Sections {
        let mut map = Sections::new();
        for (name, entries) in rows {
            map.insert(
                (*name).to_string(),
                entries
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            );
        }
        map
    }

    #[test]
    fn resolve_appends_map_countries_without_key_overwrite() {
        // Base 3 + map custom 2 with colliding keys 0,1; Houses order ≠ country order.
        let rules = sections(&[(
            "Countries",
            &[("0", "Americans"), ("1", "Alliance"), ("2", "Russians")],
        )]);
        let map = sections(&[
            ("Countries", &[("0", "CustomA"), ("1", "CustomB")]),
            ("Houses", &[("0", "BadGuy"), ("1", "GoodGuy")]),
            ("BadGuy", &[("Country", "CustomA")]),
            ("GoodGuy", &[("Country", "Americans")]),
        ]);

        let index = resolve(&map, Some(&rules)).expect("mapped");
        assert_eq!(index.get(&0).map(String::as_str), Some("GOODGUY"));
        assert_eq!(index.get(&3).map(String::as_str), Some("BADGUY"));
        // Unmounted base / custom ids must not fall back to house ordinals.
        assert!(!index.contains_key(&1));
        assert!(!index.contains_key(&2));
        assert!(!index.contains_key(&4));
        assert!(index.get(&0) != Some(&"BADGUY".to_string()));
    }

    #[test]
    fn resolve_dedups_case_insensitive_and_keeps_first_house() {
        let rules = sections(&[(
            "Countries",
            &[
                ("0", "Americans"),
                ("1", "Alliance"),
                ("2", "Russians"),
                ("3", "customa"), // already appended in rules overlay
            ],
        )]);
        let map = sections(&[
            ("Countries", &[("0", "CustomA"), ("9", "customb")]),
            ("Houses", &[("0", "First"), ("1", "Second"), ("2", "Third")]),
            ("First", &[("Country", "CustomA")]),
            ("Second", &[("Country", "customa")]),
            ("Third", &[("Country", "CustomB")]),
        ]);

        let index = resolve(&map, Some(&rules)).expect("mapped");
        // CustomA already in rules → id 3; CustomB appended → id 4.
        assert_eq!(index.get(&3).map(String::as_str), Some("FIRST"));
        assert_eq!(index.get(&4).map(String::as_str), Some("THIRD"));
        assert!(!index.contains_key(&0));
    }

    #[test]
    fn resolve_country_fallback_and_missing_base() {
        let rules = sections(&[("Countries", &[("0", "Greeks"), ("1", "Russians")])]);
        let map = sections(&[
            ("Houses", &[("0", "Greeks"), ("1", "Soviets")]),
            // No Country attr → house name must match a Countries entry.
            ("Soviets", &[("Country", "Russians")]),
        ]);

        let index = resolve(&map, Some(&rules)).expect("mapped");
        assert_eq!(index.get(&0).map(String::as_str), Some("GREEKS"));
        assert_eq!(index.get(&1).map(String::as_str), Some("SOVIETS"));

        assert!(resolve(&map, None).is_none());
        assert!(resolve(&map, Some(&sections(&[]))).is_none());
        assert!(resolve(&map, Some(&sections(&[("Countries", &[("0", "<none>")])]))).is_none());

        // Valid base but no house mounts any listed country.
        let orphan = sections(&[
            ("Houses", &[("0", "Lone")]),
            ("Lone", &[("Country", "Nowhere")]),
        ]);
        assert!(resolve(&orphan, Some(&rules)).is_none());
    }
}
