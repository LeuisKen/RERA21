//! Neutral / Special / Civilian Structures → side-3 kind-2 start units.
//!
//! Capturable pads (`Capturable=yes`, no garrison capacity) and occupiable
//! shelters (`CanBeOccupied=yes` with `MaxNumberOccupants` in 1..=255) become
//! real battle entities, as do damageable civilian structures. Successful
//! placements call [`Terrain::mark_site`] for later dedup / interaction; they
//! never rewrite terrain blocked masks.

use crate::terrain::Terrain;
use rera21_assets::ini::Ini;
use rera21_match::battle::UnitDto;
use rera21_match::mission::Sections;
use std::collections::{BTreeMap, HashMap, HashSet};

const SIDE_NEUTRAL: u8 = 3;
const KIND_BASE: u8 = 2;
const MAX_OCCUPANTS: i32 = u8::MAX as i32;
const FOUNDATION_MIN: i32 = 1;
const MAX_SITE_ID: u32 = i32::MAX as u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SiteClass {
    BridgeHut,
    Shelter,
    Capturable,
    Civilian,
}

#[derive(Clone, Debug)]
struct SiteCand {
    source_row: usize,
    owner: String,
    type_id: String,
    health: i32,
    rx: i32,
    ry: i32,
    facing: u8,
    /// Structures seventh field (tag id); empty when the row is shorter.
    tag_raw: String,
}

/// Mutable outputs for [`adopt_neutral_sites`] (keeps the public entry under clippy's arg limit).
pub(super) struct SiteOut<'a> {
    pub occupied: &'a mut HashSet<u64>,
    pub units: &'a mut Vec<UnitDto>,
    pub types: &'a mut BTreeMap<String, String>,
    pub foundations: &'a mut BTreeMap<String, [i32; 2]>,
    pub facings: &'a mut HashMap<u32, u8>,
    /// Ground under buildings that are never shown.
    pub hidden: Option<&'a mut Vec<[i32; 2]>>,
    pub placements: Option<&'a mut crate::campaign::PlacementOrder>,
    pub owners: Option<&'a mut BTreeMap<String, String>>,
    pub object_tags: Option<&'a mut BTreeMap<String, String>>,
}

/// Keep neutral site admission separate from collision resolution for the
/// houses. Only a newly accepted entity contributes to the placement order.
pub(super) fn adopt_campaign_sites(
    req: &mut rera21_match::battle::StartRequest,
    land: &mut Terrain,
    map: &Ini,
    facings: &mut HashMap<u32, u8>,
    order: &mut crate::campaign::PlacementOrder,
) {
    let mut occupied = HashSet::new();
    claim_existing_units(&mut occupied, &req.units, &req.foundations);
    let health = adopt_neutral_sites(
        land,
        map,
        req.rules.as_ref(),
        req.width,
        req.height,
        &mut SiteOut {
            occupied: &mut occupied,
            units: &mut req.units,
            types: &mut req.types,
            foundations: &mut req.foundations,
            facings,
            hidden: Some(&mut req.hidden_cells),
            placements: Some(order),
            owners: Some(&mut req.owners),
            object_tags: Some(&mut req.object_tags),
        },
    );
    req.map_health.extend(health);
}

/// Admit eligible neutral Structures into `units` / `types` / `foundations`.
///
/// Skips invalid rows without failing the map. Claims every accepted footprint
/// in `occupied`. Only successful placements call `land.mark_site`. Campaign
/// callers may pass `owners` / `object_tags` so Shelter and Capturable pads keep
/// their map House name and resolved `[Tags]` id on the final entity id.
/// Re-entry (anchor already in `site_size`) binds tag/owner onto the existing
/// neutral base without recreating it or changing side. Facings (map `0..255`)
/// are recorded for tick-0 turret seeding. Entity ids follow map Structures
/// order after any already-present units (no coordinate sort, no class split).
pub(super) fn adopt_neutral_sites(
    land: &mut Terrain,
    map: &Ini,
    rules: Option<&Sections>,
    width: i32,
    height: i32,
    out: &mut SiteOut<'_>,
) -> HashMap<u32, u16> {
    let mut map_health = HashMap::new();
    if width < 1 || height < 1 {
        return map_health;
    }
    let Some(rules) = rules else {
        return map_health;
    };
    let building_types = building_type_set(rules);
    if building_types.is_empty() {
        return map_health;
    }
    let known_tags = crate::campaign::known_tag_ids(map);

    let mut next_id = 1u32;
    for u in out.units.iter() {
        if u.id >= next_id {
            next_id = u.id.saturating_add(1);
        }
    }

    if let Some(hidden) = out.hidden.as_deref_mut() {
        hidden.clear();
    }
    // Map file order only — do not sort by cell or split classes for id order.
    let rows = collect_structure_rows(map);
    for row in &rows {
        if next_id > MAX_SITE_ID {
            break;
        }
        if !building_types.contains(&row.type_id.to_ascii_lowercase()) {
            continue;
        }
        let (fw, fh) = site_foundation(rules, &row.type_id);
        if !valid_foundation_axes(fw, fh) {
            continue;
        }
        if is_excluded_light(rules, &row.type_id) {
            // The post has no entity, but nothing can be built over it.
            if let Some(hidden) = out.hidden.as_deref_mut() {
                for dy in 0..fh {
                    hidden.extend((0..fw).map(|dx| [row.rx + dx, row.ry + dy]));
                }
            }
            continue;
        }
        // Classify against live rules (map overlay may clear occupy / capturable).
        if classify_site(rules, &row.type_id).is_none() {
            continue;
        }

        // Already entityized at this anchor (parallel bind / re-entry): keep the
        // final id, attach tag/owner, never recreate or rewrite side.
        if land.site_size(row.rx, row.ry).is_some() {
            if let Some(id) = find_existing_site_id(out, row.rx, row.ry, &row.type_id) {
                bind_site_meta(out, id, row, &known_tags);
            }
            continue;
        }
        // LocalSize restricts player orders, not the map author's structures.
        // Every tile of a border foundation must still exist on usable ground.
        // Sites are never written into blocked masks (removable entities stay soft).
        if !footprint_clear(
            (width, height),
            (row.rx, row.ry),
            (fw, fh),
            out.occupied,
            |x, y| cell_open_for_site(land, x, y),
        ) {
            continue;
        }

        let id = next_id;
        next_id = next_id.saturating_add(1);
        let fraction = row.health.clamp(0, 256) as u16;
        if fraction < 256 {
            map_health.insert(id, fraction);
        }
        out.units.push(UnitDto {
            id,
            side: SIDE_NEUTRAL,
            kind: KIND_BASE,
            x: row.rx,
            y: row.ry,
            hp: rera21_match::battle::default_map_hp(KIND_BASE, fraction),
            type_id: None,
            max_hp: None,
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            air_height: 0,
            shared_control: false,
            flash_until: 0,
        });
        let key = id.to_string();
        out.types.insert(key.clone(), row.type_id.clone());
        out.foundations.insert(key, [fw, fh]);
        out.facings.insert(id, row.facing);
        if let Some(order) = out.placements.as_deref_mut() {
            order.site(row.source_row, id, row.facing);
        }
        bind_site_meta(out, id, row, &known_tags);
        claim_footprint(out.occupied, row.rx, row.ry, fw, fh);
        land.mark_site(row.rx, row.ry, fw, fh);
    }
    map_health
}

/// Open pad cell on the physical map, including its non-playable fringe.
fn cell_open_for_site(land: &Terrain, x: i32, y: i32) -> bool {
    !super::cell_placement_blocked(land, x, y)
}

/// Final entity id for a neutral base already sitting on `(rx, ry)`.
fn find_existing_site_id(out: &SiteOut<'_>, rx: i32, ry: i32, type_id: &str) -> Option<u32> {
    let want = type_id.to_ascii_lowercase();
    out.units.iter().find_map(|u| {
        if u.x != rx || u.y != ry || u.kind != KIND_BASE || u.side != SIDE_NEUTRAL {
            return None;
        }
        let key = u.id.to_string();
        let matches_type = out
            .types
            .get(&key)
            .map(|t| t.to_ascii_lowercase() == want)
            .unwrap_or(false);
        if matches_type { Some(u.id) } else { None }
    })
}

/// Write resolved tag + real house name onto StartRequest maps for `id`.
///
/// First successful bind wins: later same-anchor rows must not overwrite.
fn bind_site_meta(out: &mut SiteOut<'_>, id: u32, row: &SiteCand, known_tags: &HashSet<String>) {
    let key = id.to_string();
    if let Some(ref mut owners_map) = out.owners {
        if !row.owner.is_empty() {
            owners_map
                .entry(key.clone())
                .or_insert_with(|| row.owner.clone());
        }
    }
    if let Some(ref mut tags_map) = out.object_tags {
        if let Some(tag) = crate::campaign::resolve_object_tag(&row.tag_raw, known_tags) {
            tags_map.entry(key).or_insert(tag);
        }
    }
}

fn collect_structure_rows(map: &Ini) -> Vec<SiteCand> {
    let mut out = Vec::new();
    let Some(entries) = map.section("Structures") else {
        return out;
    };
    for (row, (_, value)) in entries.iter().enumerate() {
        let fields: Vec<&str> = value.split(',').map(str::trim).collect();
        // owner, type, health, x, y — facing optional; tag is the seventh field.
        if fields.len() < 5 {
            continue;
        }
        let owner = fields[0].trim();
        if !is_neutral_house(owner) {
            continue;
        }
        let type_id = fields[1].trim();
        if type_id.is_empty() {
            continue;
        }
        let health = parse_health(fields[2]);
        let rx = parse_i32(fields[3]);
        let ry = parse_i32(fields[4]);
        let facing = if fields.len() > 5 {
            facing_byte(parse_i32(fields[5]))
        } else {
            0
        };
        let tag_raw = if fields.len() > 6 {
            fields[6].to_string()
        } else {
            String::new()
        };
        out.push(SiteCand {
            source_row: row,
            owner: owner.to_string(),
            type_id: type_id.to_string(),
            health,
            rx,
            ry,
            facing,
            tag_raw,
        });
    }
    out
}

fn classify_site(rules: &Sections, type_id: &str) -> Option<SiteClass> {
    if flag_yes(super::section_field(Some(rules), type_id, "BridgeRepairHut").unwrap_or("")) {
        return Some(SiteClass::BridgeHut);
    }
    let capacity = shelter_capacity(rules, type_id);
    if capacity >= 1 {
        return Some(SiteClass::Shelter);
    }
    if flag_yes(super::section_field(Some(rules), type_id, "Capturable").unwrap_or("")) {
        return Some(SiteClass::Capturable);
    }
    rera21_match::rules::civilian_structure(rules, type_id).then_some(SiteClass::Civilian)
}

fn shelter_capacity(rules: &Sections, type_id: &str) -> i32 {
    if !flag_yes(super::section_field(Some(rules), type_id, "CanBeOccupied").unwrap_or("")) {
        return 0;
    }
    let raw = super::section_field(Some(rules), type_id, "MaxNumberOccupants").unwrap_or("");
    let Ok(max) = raw.trim().parse::<i32>() else {
        return 0;
    };
    if (1..=MAX_OCCUPANTS).contains(&max) {
        max
    } else {
        0
    }
}

fn is_excluded_light(rules: &Sections, type_id: &str) -> bool {
    if flag_yes(super::section_field(Some(rules), type_id, "InvisibleInGame").unwrap_or("")) {
        return true;
    }
    let image = super::section_field(Some(rules), type_id, "Image")
        .unwrap_or("")
        .trim();
    image.eq_ignore_ascii_case("GALITE")
}

/// Merged rules/art `Foundation` (map overlay already applied by the loader).
fn site_foundation(rules: &Sections, type_id: &str) -> (i32, i32) {
    if let Some(raw) = super::section_field(Some(rules), type_id, "Foundation") {
        if let Some(fh) = super::parse_valid_foundation(raw) {
            return fh;
        }
    }
    (1, 1)
}

fn valid_foundation_axes(w: i32, h: i32) -> bool {
    (FOUNDATION_MIN..=super::MAX_DIM).contains(&w) && (FOUNDATION_MIN..=super::MAX_DIM).contains(&h)
}

fn building_type_set(rules: &Sections) -> HashSet<String> {
    let mut out = HashSet::new();
    let Some(key) = super::find_section_key(rules, "BuildingTypes") else {
        return out;
    };
    let Some(entries) = rules.get(key) else {
        return out;
    };
    for (_, value) in entries {
        let name = value.trim().to_ascii_lowercase();
        if !name.is_empty() {
            out.insert(name);
        }
    }
    out
}

fn footprint_clear(
    bounds: (i32, i32),
    anchor: (i32, i32),
    size: (i32, i32),
    occupied: &HashSet<u64>,
    mut playable: impl FnMut(i32, i32) -> bool,
) -> bool {
    let (width, height) = bounds;
    let (bx, by) = anchor;
    let (fw, fh) = size;
    if fw < 1 || fh < 1 {
        return false;
    }
    for dy in 0..fh {
        for dx in 0..fw {
            let x = bx + dx;
            let y = by + dy;
            if x < 0 || y < 0 || x >= width || y >= height {
                return false;
            }
            if occupied.contains(&super::cell_key(x, y)) {
                return false;
            }
            if !playable(x, y) {
                return false;
            }
        }
    }
    true
}

fn claim_footprint(occupied: &mut HashSet<u64>, bx: i32, by: i32, fw: i32, fh: i32) {
    for dy in 0..fh {
        for dx in 0..fw {
            occupied.insert(super::cell_key(bx + dx, by + dy));
        }
    }
}

/// Claim ground cells already taken by start units (full building pads).
pub(super) fn claim_existing_units(
    occupied: &mut HashSet<u64>,
    units: &[UnitDto],
    foundations: &BTreeMap<String, [i32; 2]>,
) {
    for u in units {
        let (fw, fh) = if u.kind == KIND_BASE {
            foundations
                .get(&u.id.to_string())
                .copied()
                .map(|[w, h]| (w, h))
                .unwrap_or((1, 1))
        } else {
            (1, 1)
        };
        claim_footprint(occupied, u.x, u.y, fw, fh);
    }
}

fn is_neutral_house(owner: &str) -> bool {
    matches!(
        owner.trim().to_ascii_lowercase().as_str(),
        "neutral" | "special" | "civilian"
    )
}

pub(super) fn flag_yes(raw: &str) -> bool {
    let v = raw.trim().to_ascii_lowercase();
    v == "yes" || v == "1" || v == "true" || v == "on"
}

fn parse_i32(raw: &str) -> i32 {
    raw.trim().parse::<i32>().unwrap_or(0)
}

fn parse_health(raw: &str) -> i32 {
    let n = parse_i32(raw);
    if n <= 0 {
        // Missing / non-numeric → full health like map authoring default.
        if raw.trim().is_empty() || raw.trim().parse::<i32>().is_err() {
            return 256;
        }
        return 0;
    }
    n.min(256)
}

fn facing_byte(raw: i32) -> u8 {
    raw.rem_euclid(256) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules_with(entries: &[(&str, &[(&str, &str)])]) -> Sections {
        let mut s = Sections::new();
        let mut buildings = Vec::new();
        for (i, (name, fields)) in entries.iter().enumerate() {
            buildings.push((i.to_string(), (*name).to_string()));
            let mapped: Vec<(String, String)> = fields
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect();
            s.insert((*name).to_string(), mapped);
        }
        s.insert("BuildingTypes".into(), buildings);
        s
    }

    #[test]
    fn caoild_foundation_follows_merged_rules() {
        // Official pad is 2×2 once rules/art merge writes Foundation=2x2.
        let official = rules_with(&[("CAOILD", &[("Foundation", "2x2"), ("Capturable", "yes")])]);
        assert_eq!(site_foundation(&official, "CAOILD"), (2, 2));
        assert_eq!(site_foundation(&official, "caoild"), (2, 2));

        // Map / mod overlay may widen the pad (verified 3×2 path).
        let overlay = rules_with(&[("CAOILD", &[("Foundation", "3x2"), ("Capturable", "yes")])]);
        assert_eq!(site_foundation(&overlay, "CAOILD"), (3, 2));
    }

    #[test]
    fn merged_foundation_used_for_ordinary_sites() {
        let rules = rules_with(&[(
            "CABHUT",
            &[
                ("Foundation", "2x2"),
                ("CanBeOccupied", "yes"),
                ("MaxNumberOccupants", "5"),
            ],
        )]);
        assert_eq!(site_foundation(&rules, "CABHUT"), (2, 2));
    }

    #[test]
    fn lights_and_invisible_posts_excluded() {
        let galite = rules_with(&[("GALITE", &[("Image", "GALITE"), ("Capturable", "yes")])]);
        assert!(is_excluded_light(&galite, "GALITE"));

        let lamp = rules_with(&[(
            "MAPLIT",
            &[
                ("Image", "GALITE"),
                ("InvisibleInGame", "yes"),
                ("Capturable", "yes"),
            ],
        )]);
        assert!(is_excluded_light(&lamp, "MAPLIT"));

        let hut = rules_with(&[(
            "CABHUT",
            &[
                ("Image", "CABHUT"),
                ("CanBeOccupied", "yes"),
                ("MaxNumberOccupants", "2"),
            ],
        )]);
        assert!(!is_excluded_light(&hut, "CABHUT"));
    }

    #[test]
    fn civilian_damage_is_independent_of_selection_and_garrison() {
        let rules = rules_with(&[
            (
                "SILO",
                &[
                    ("Strength", "400"),
                    ("TechLevel", "-1"),
                    ("Selectable", "no"),
                ],
            ),
            (
                "PIPE",
                &[
                    ("Strength", "10"),
                    ("Insignificant", "yes"),
                    ("Selectable", "no"),
                ],
            ),
            (
                "LIGHT",
                &[
                    ("Strength", "10"),
                    ("Nominal", "yes"),
                    ("InvisibleInGame", "yes"),
                ],
            ),
            (
                "WALL",
                &[("Strength", "10"), ("Nominal", "yes"), ("Wall", "yes")],
            ),
            (
                "STONE",
                &[("Strength", "10"), ("Nominal", "yes"), ("Immune", "yes")],
            ),
        ]);
        for name in ["silo", "PIPE"] {
            assert_eq!(classify_site(&rules, name), Some(SiteClass::Civilian));
        }
        for name in ["LIGHT", "WALL", "STONE"] {
            assert_eq!(classify_site(&rules, name), None);
        }
    }

    #[test]
    fn classify_shelter_vs_capturable_and_rejects_plain_house() {
        let shelter = rules_with(&[(
            "CABIN",
            &[
                ("CanBeOccupied", "yes"),
                ("MaxNumberOccupants", "5"),
                ("Capturable", "yes"),
            ],
        )]);
        // Shelter capacity wins — never dual-class.
        assert_eq!(classify_site(&shelter, "CABIN"), Some(SiteClass::Shelter));

        let site = rules_with(&[("CAOUTP", &[("Capturable", "yes"), ("Foundation", "1x1")])]);
        assert_eq!(classify_site(&site, "CAOUTP"), Some(SiteClass::Capturable));

        let hut = rules_with(&[(
            "REPAIRPOST",
            &[("BridgeRepairHut", "yes"), ("Immune", "yes")],
        )]);
        assert_eq!(
            classify_site(&hut, "REPAIRPOST"),
            Some(SiteClass::BridgeHut)
        );

        let plain = rules_with(&[("CAHUT", &[("Foundation", "1x1")])]);
        assert_eq!(classify_site(&plain, "CAHUT"), None);

        let bad_cap = rules_with(&[(
            "BAD",
            &[("CanBeOccupied", "yes"), ("MaxNumberOccupants", "0")],
        )]);
        assert_eq!(classify_site(&bad_cap, "BAD"), None);

        let over = rules_with(&[(
            "OVER",
            &[("CanBeOccupied", "yes"), ("MaxNumberOccupants", "33")],
        )]);
        assert_eq!(classify_site(&over, "OVER"), Some(SiteClass::Shelter));
    }

    #[test]
    fn structure_rows_keep_map_file_order() {
        // Later map key sits further south-east; file order must still win over coords.
        let map = Ini::parse(
            b"[Structures]\n\
0=Neutral,CAOILD,256,9,9,0\n\
1=Special,CABIN,256,1,1,0\n\
2=Civilian,CAOUTP,256,5,5,0\n",
        )
        .expect("ini");
        let rows = collect_structure_rows(&map);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].type_id, "CAOILD");
        assert_eq!(rows[0].rx, 9);
        assert_eq!(rows[1].type_id, "CABIN");
        assert_eq!(rows[1].rx, 1);
        assert_eq!(rows[2].type_id, "CAOUTP");
        assert_eq!(rows[2].rx, 5);
    }

    #[test]
    fn invalid_structure_rows_and_non_neutral_skipped() {
        let map = Ini::parse(
            b"[Structures]\n\
0=Neutral,CAOILD,256,1,1,0\n\
1=Americans,GACNST,256,2,2,0\n\
2=Neutral\n\
3=Special,CABIN,128,3,3\n\
4=Civilian,CAOUTP,0,4,4,0\n",
        )
        .expect("ini");
        let rows = collect_structure_rows(&map);
        // Americans skipped; short row skipped; zero-health structure stays in the map.
        assert!(rows.iter().any(|r| r.type_id == "CAOILD" && r.rx == 1));
        assert!(
            rows.iter()
                .any(|r| r.type_id == "CABIN" && r.owner == "Special")
        );
        assert!(rows.iter().any(|r| r.type_id == "CAOUTP" && r.health == 0));
        assert!(!rows.iter().any(|r| r.type_id == "GACNST"));
        assert_eq!(rows.iter().filter(|r| r.type_id.is_empty()).count(), 0);
    }

    #[test]
    fn footprint_clear_rejects_oob_overlap_and_unplayable() {
        let mut occupied = HashSet::new();
        occupied.insert(super::super::cell_key(2, 2));
        let open = |_: i32, _: i32| true;
        assert!(footprint_clear((8, 8), (0, 0), (2, 2), &occupied, open));
        assert!(!footprint_clear((8, 8), (1, 1), (2, 2), &occupied, open)); // hits (2,2)
        assert!(!footprint_clear((8, 8), (7, 7), (2, 2), &occupied, open)); // oob
        assert!(!footprint_clear(
            (8, 8),
            (0, 0),
            (2, 2),
            &HashSet::new(),
            |x, y| { !(x == 1 && y == 1) }
        ));
    }

    #[test]
    fn scale_hp_matches_campaign_base_rounding() {
        let scale_hp_base = |fraction: i32| {
            rera21_match::battle::default_map_hp(KIND_BASE, fraction.clamp(0, 256) as u16)
        };
        assert_eq!(scale_hp_base(256), 800);
        assert_eq!(scale_hp_base(128), 400); // half Strength
        assert_eq!(scale_hp_base(0), 0);
        assert_eq!(scale_hp_base(-1), 0);
        // 800×1/256 rounds half-up: (800+128)/256 = 3
        assert_eq!(scale_hp_base(1), 3);
        // Cap at 256 Strength; above does not increase HP.
        assert_eq!(scale_hp_base(257), 800);
        assert_eq!(scale_hp_base(255), 796); // 800*255/256
    }

    #[test]
    fn claim_existing_uses_foundation_map_for_bases() {
        let mut occupied = HashSet::new();
        let units = vec![
            UnitDto {
                id: 1,
                side: 0,
                kind: KIND_BASE,
                x: 2,
                y: 2,
                hp: 800,
                type_id: None,
                max_hp: None,
                sight: None,
                sortie: false,
                stride: 0,
                stride_age: 0,
                air_height: 0,
                shared_control: false,
                flash_until: 0,
            },
            UnitDto {
                id: 2,
                side: 0,
                kind: 1,
                x: 5,
                y: 5,
                hp: 240,
                type_id: None,
                max_hp: None,
                sight: None,
                sortie: false,
                stride: 0,
                stride_age: 0,
                air_height: 0,
                shared_control: false,
                flash_until: 0,
            },
        ];
        let mut foundations = BTreeMap::new();
        foundations.insert("1".into(), [2, 2]);
        claim_existing_units(&mut occupied, &units, &foundations);
        assert!(occupied.contains(&super::super::cell_key(2, 2)));
        assert!(occupied.contains(&super::super::cell_key(3, 3)));
        assert!(occupied.contains(&super::super::cell_key(5, 5)));
        assert!(!occupied.contains(&super::super::cell_key(6, 5)));
    }

    #[test]
    fn neutral_house_names_are_case_insensitive() {
        assert!(is_neutral_house("Neutral"));
        assert!(is_neutral_house("SPECIAL"));
        assert!(is_neutral_house(" civilian "));
        assert!(!is_neutral_house("Americans"));
        assert!(!is_neutral_house(""));
    }

    #[test]
    fn building_types_gate_and_half_health_parse() {
        let rules = rules_with(&[("CAOILD", &[("Capturable", "yes"), ("Foundation", "3x2")])]);
        let set = building_type_set(&rules);
        assert!(set.contains("caoild"));
        assert!(!set.contains("missing"));
        // Mod / map Foundation=3x2 must stick (no hardcoded 2×2).
        assert_eq!(site_foundation(&rules, "CAOILD"), (3, 2));
        assert_eq!(parse_health("128"), 128);
        assert_eq!(parse_health("999"), 256);
        assert_eq!(parse_health("0"), 0);
        assert_eq!(parse_health(""), 256);
        assert_eq!(parse_health("nope"), 256);
        assert_eq!(facing_byte(256), 0);
        assert_eq!(facing_byte(-1), 255);
    }

    #[test]
    fn overlap_second_candidate_fails_after_claim() {
        let mut occupied = HashSet::new();
        let open = |_: i32, _: i32| true;
        assert!(footprint_clear((16, 16), (4, 4), (2, 2), &occupied, open));
        claim_footprint(&mut occupied, 4, 4, 2, 2);
        // Same anchor and shifted overlap both reject.
        assert!(!footprint_clear((16, 16), (4, 4), (2, 2), &occupied, open));
        assert!(!footprint_clear((16, 16), (5, 5), (2, 2), &occupied, open));
        // Disjoint pad still clear.
        assert!(footprint_clear((16, 16), (8, 8), (2, 2), &occupied, open));
    }

    /// Map size / local used with [`crate::terrain::test_terrain_with_map`].
    /// Cells in the 30..38 block lie inside play_b for this local.
    const HARNESS_W: i32 = 50;
    const HARNESS_H: i32 = 50;
    const HARNESS_LOCAL: [i32; 4] = [2, 4, 40, 40];
    /// Clear land terrain code (surface → land).
    const TERRAIN_CLEAR: u8 = 13;
    /// Rock terrain code (surface → blocked).
    const TERRAIN_ROCK: u8 = 7;

    /// Real parcels + surface + by_cell; never builds Terrain private rect fields here.
    fn harness_land() -> Terrain {
        harness_land_with(&[])
    }

    /// Like [`harness_land`], with optional `(rx, ry, terrain)` overrides / extras.
    fn harness_land_with(extra: &[(i32, i32, u8)]) -> Terrain {
        let mut cells: Vec<(i32, i32, u8, u8)> = Vec::new();
        for rx in 30..38 {
            for ry in 30..38 {
                cells.push((rx, ry, 0, TERRAIN_CLEAR));
            }
        }
        for &(rx, ry, terrain) in extra {
            cells.retain(|(x, y, _, _)| !(*x == rx && *y == ry));
            cells.push((rx, ry, 0, terrain));
        }
        let land =
            crate::terrain::test_terrain_with_map(HARNESS_W, HARNESS_H, HARNESS_LOCAL, cells);
        for rx in 30..38 {
            for ry in 30..38 {
                if extra
                    .iter()
                    .any(|&(x, y, t)| x == rx && y == ry && t != TERRAIN_CLEAR)
                {
                    continue;
                }
                assert!(
                    land.in_playable(rx, ry),
                    "harness cell ({rx},{ry}) must be in play_b"
                );
                assert_eq!(
                    land.surface(rx, ry),
                    crate::terrain::SURFACE_LAND,
                    "harness cell ({rx},{ry}) must be land"
                );
            }
        }
        land
    }

    fn site_rules() -> Sections {
        rules_with(&[
            (
                "CABHUT",
                &[
                    ("Foundation", "1x1"),
                    ("Repairable", "true"),
                    ("BridgeRepairHut", "yes"),
                    ("Immune", "yes"),
                ],
            ),
            ("CAOILD", &[("Foundation", "1x1"), ("Capturable", "yes")]),
            ("CAOUTP", &[("Foundation", "1x1"), ("Capturable", "yes")]),
        ])
    }

    fn empty_out<'a>(
        occupied: &'a mut HashSet<u64>,
        units: &'a mut Vec<UnitDto>,
        types: &'a mut BTreeMap<String, String>,
        foundations: &'a mut BTreeMap<String, [i32; 2]>,
        facings: &'a mut HashMap<u32, u8>,
        owners: &'a mut BTreeMap<String, String>,
        object_tags: &'a mut BTreeMap<String, String>,
    ) -> SiteOut<'a> {
        SiteOut {
            occupied,
            units,
            types,
            foundations,
            facings,
            hidden: None,
            placements: None,
            owners: Some(owners),
            object_tags: Some(object_tags),
        }
    }

    #[test]
    fn campaign_placements_merge_admitted_sites_by_source_row_once() {
        let map = Ini::parse(
            br#"
[Basic]
Player=Local
[Infantry]
7=Local,SCOUT,256,31,32,1,Guard,192,None,0,-1,0,1,0
[Structures]
31=Other,HQ,256,37,30,8,None,1,0,1,0,0,None,None,None,0,0
0=Neutral,UNKNOWN,256,32,33,4
91=Special,CIV,256,34,34,64,None,1,0,1,0,0,None,None,None,0,0
45=Neutral,DEPOT,256,30,30,6
12=Local,HQ,256,30,30,128,None,1,0,1,0,0,None,None,None,0,0
5=Neutral,DEPOT,128,36,35,-1
6=Neutral,DEPOT,256,36,35,27
"#,
        )
        .unwrap();
        let mut rules = rules_with(&[
            ("HQ", &[("Foundation", "1x1")]),
            (
                "CIV",
                &[
                    ("Foundation", "1x1"),
                    ("CanBeOccupied", "yes"),
                    ("MaxNumberOccupants", "4"),
                ],
            ),
            ("DEPOT", &[("Foundation", "1x1"), ("Capturable", "yes")]),
        ]);
        rules.insert("InfantryTypes".into(), vec![("0".into(), "SCOUT".into())]);
        let mut req = rera21_match::battle::StartRequest {
            width: HARNESS_W,
            height: HARNESS_H,
            rules: Some(rules),
            ..Default::default()
        };
        let mut land = harness_land();
        let (mut facings, mut order) = crate::campaign::populate(&mut req, &map, &land).unwrap();
        // Existing objects, rejected rows and a second visit cannot duplicate
        // the report or replace the first accepted site's facing and health.
        for _ in 0..2 {
            adopt_campaign_sites(&mut req, &mut land, &map, &mut facings, &mut order);
        }
        order.finish(&mut req);
        assert_eq!(req.units.len(), 5);
        assert_eq!(
            req.placement_order,
            [(2, 192), (3, 8), (4, 64), (1, 128), (5, 255)]
        );
        assert_eq!(facings.get(&4), Some(&64));
        assert_eq!(facings.get(&5), Some(&255));
        assert_eq!(req.map_health.get(&5), Some(&128));
        assert_eq!(req.owners["4"], "Special");
        assert_eq!(req.owners["5"], "Neutral");
    }

    #[test]
    fn a_hidden_post_has_no_entity_but_keeps_its_ground() {
        let map = Ini::parse(
            b"[Basic]\nPlayer=Local\n[Infantry]\n0=Local,SCOUT,256,36,36,1,Guard,0,None,0,-1,0,1,0\n\
[Structures]\n0=Neutral,POST,256,31,33,0,None\n1=Neutral,DEPOT,256,34,33,0,None\n",
        )
        .unwrap();
        let mut rules = rules_with(&[
            ("POST", &[("Foundation", "1x2"), ("InvisibleInGame", "yes")]),
            ("DEPOT", &[("Foundation", "1x1"), ("Capturable", "yes")]),
        ]);
        rules.insert("InfantryTypes".into(), vec![("0".into(), "SCOUT".into())]);
        let mut req = rera21_match::battle::StartRequest {
            width: HARNESS_W,
            height: HARNESS_H,
            rules: Some(rules),
            ..Default::default()
        };
        let mut land = harness_land();
        let (mut facings, mut order) = crate::campaign::populate(&mut req, &map, &land).unwrap();
        for _ in 0..2 {
            adopt_campaign_sites(&mut req, &mut land, &map, &mut facings, &mut order);
        }
        assert_eq!(req.units.len(), 2);
        assert_eq!(req.types["2"], "DEPOT");
        assert_eq!(req.hidden_cells, [[31, 33], [31, 34]]);
    }

    #[test]
    fn map_to_start_valid_tag_and_shelter_owner() {
        let map = Ini::parse(
            b"[Tags]\nAlpha=0,Name\n\
[Structures]\n0=Neutral,CABHUT,256,30,30,0,Alpha\n",
        )
        .expect("ini");
        let rules = site_rules();
        let mut land = harness_land();
        let mut occupied = HashSet::new();
        let mut units = Vec::new();
        let mut types = BTreeMap::new();
        let mut foundations = BTreeMap::new();
        let mut facings = HashMap::new();
        let mut owners = BTreeMap::new();
        let mut object_tags = BTreeMap::new();
        adopt_neutral_sites(
            &mut land,
            &map,
            Some(&rules),
            HARNESS_W,
            HARNESS_H,
            &mut empty_out(
                &mut occupied,
                &mut units,
                &mut types,
                &mut foundations,
                &mut facings,
                &mut owners,
                &mut object_tags,
            ),
        );
        assert_eq!(units.len(), 1);
        let id = units[0].id.to_string();
        assert_eq!(object_tags.get(&id).map(String::as_str), Some("Alpha"));
        assert_eq!(owners.get(&id).map(String::as_str), Some("Neutral"));
        assert_eq!(units[0].side, SIDE_NEUTRAL);
        assert_eq!(land.site_size(30, 30), Some((1, 1)));
    }

    #[test]
    fn map_to_start_unknown_none_empty_tags_dropped() {
        let map = Ini::parse(
            b"[Tags]\nKeep=0,Name\n\
[Structures]\n\
0=Neutral,CAOILD,256,30,30,0,UnknownTag\n\
1=Special,CAOILD,256,32,32,0,None\n\
2=Civilian,CAOILD,256,34,34,0,\n\
3=Neutral,CAOILD,256,36,36,0,Keep\n",
        )
        .expect("ini");
        let rules = site_rules();
        let mut land = harness_land();
        let mut occupied = HashSet::new();
        let mut units = Vec::new();
        let mut types = BTreeMap::new();
        let mut foundations = BTreeMap::new();
        let mut facings = HashMap::new();
        let mut owners = BTreeMap::new();
        let mut object_tags = BTreeMap::new();
        adopt_neutral_sites(
            &mut land,
            &map,
            Some(&rules),
            HARNESS_W,
            HARNESS_H,
            &mut empty_out(
                &mut occupied,
                &mut units,
                &mut types,
                &mut foundations,
                &mut facings,
                &mut owners,
                &mut object_tags,
            ),
        );
        assert_eq!(units.len(), 4);
        let tagged: Vec<_> = units
            .iter()
            .filter(|u| object_tags.contains_key(&u.id.to_string()))
            .collect();
        assert_eq!(tagged.len(), 1);
        assert_eq!(
            object_tags
                .get(&tagged[0].id.to_string())
                .map(String::as_str),
            Some("Keep")
        );
        // Unknown / None / empty must not invent tag entries.
        assert!(
            !object_tags.values().any(|t| {
                t.eq_ignore_ascii_case("UnknownTag") || t.eq_ignore_ascii_case("None")
            })
        );
    }

    #[test]
    fn map_to_start_overlap_excludes_second_pad() {
        let map = Ini::parse(
            b"[Structures]\n\
0=Neutral,CAOILD,256,34,34,0\n\
1=Neutral,CAOUTP,256,34,34,0\n",
        )
        .expect("ini");
        let rules = site_rules();
        let mut land = harness_land();
        let mut occupied = HashSet::new();
        let mut units = Vec::new();
        let mut types = BTreeMap::new();
        let mut foundations = BTreeMap::new();
        let mut facings = HashMap::new();
        let mut owners = BTreeMap::new();
        let mut object_tags = BTreeMap::new();
        adopt_neutral_sites(
            &mut land,
            &map,
            Some(&rules),
            HARNESS_W,
            HARNESS_H,
            &mut empty_out(
                &mut occupied,
                &mut units,
                &mut types,
                &mut foundations,
                &mut facings,
                &mut owners,
                &mut object_tags,
            ),
        );
        assert_eq!(units.len(), 1, "overlapping second pad must be excluded");
        assert_eq!(
            types.get(&units[0].id.to_string()).map(String::as_str),
            Some("CAOILD")
        );
        assert_eq!(land.site_size(34, 34), Some((1, 1)));
    }

    #[test]
    fn map_to_start_preserves_other_unit_tags() {
        let map = Ini::parse(
            b"[Tags]\nSiteTag=0,Name\n\
[Structures]\n0=Neutral,CAOILD,256,31,31,0,SiteTag\n",
        )
        .expect("ini");
        let rules = site_rules();
        let mut land = harness_land();
        let mut occupied = HashSet::new();
        // kind 0 = infantry baseline (not KIND_BASE); keep existing tag untouched.
        let mut units = vec![UnitDto {
            id: 1,
            side: 0,
            kind: 0,
            x: 37,
            y: 37,
            hp: 100,
            type_id: None,
            max_hp: None,
            sight: None,
            sortie: false,
            stride: 0,
            stride_age: 0,
            air_height: 0,
            shared_control: false,
            flash_until: 0,
        }];
        let mut types = BTreeMap::new();
        types.insert("1".into(), "E1".into());
        let mut foundations = BTreeMap::new();
        let mut facings = HashMap::new();
        let mut owners = BTreeMap::new();
        let mut object_tags = BTreeMap::new();
        object_tags.insert("1".into(), "InfTag".into());
        adopt_neutral_sites(
            &mut land,
            &map,
            Some(&rules),
            HARNESS_W,
            HARNESS_H,
            &mut empty_out(
                &mut occupied,
                &mut units,
                &mut types,
                &mut foundations,
                &mut facings,
                &mut owners,
                &mut object_tags,
            ),
        );
        assert_eq!(object_tags.get("1").map(String::as_str), Some("InfTag"));
        let site = units.iter().find(|u| u.kind == KIND_BASE).unwrap();
        assert_eq!(
            object_tags.get(&site.id.to_string()).map(String::as_str),
            Some("SiteTag")
        );
    }

    #[test]
    fn map_to_start_two_tags_and_real_neutral_owners() {
        let map = Ini::parse(
            b"[Tags]\nHutTag=0,A\nOilTag=1,B\n\
[Structures]\n\
0=Neutral,CABHUT,256,30,30,0,HutTag\n\
1=Special,CAOILD,256,36,36,0,OilTag\n",
        )
        .expect("ini");
        let rules = site_rules();
        let mut land = harness_land();
        let mut occupied = HashSet::new();
        let mut units = Vec::new();
        let mut types = BTreeMap::new();
        let mut foundations = BTreeMap::new();
        let mut facings = HashMap::new();
        let mut owners = BTreeMap::new();
        let mut object_tags = BTreeMap::new();
        adopt_neutral_sites(
            &mut land,
            &map,
            Some(&rules),
            HARNESS_W,
            HARNESS_H,
            &mut empty_out(
                &mut occupied,
                &mut units,
                &mut types,
                &mut foundations,
                &mut facings,
                &mut owners,
                &mut object_tags,
            ),
        );
        assert_eq!(units.len(), 2);
        let hut = units
            .iter()
            .find(|u| types.get(&u.id.to_string()).map(String::as_str) == Some("CABHUT"))
            .unwrap();
        let oil = units
            .iter()
            .find(|u| types.get(&u.id.to_string()).map(String::as_str) == Some("CAOILD"))
            .unwrap();
        assert_eq!(
            object_tags.get(&hut.id.to_string()).map(String::as_str),
            Some("HutTag")
        );
        assert_eq!(
            object_tags.get(&oil.id.to_string()).map(String::as_str),
            Some("OilTag")
        );
        assert_eq!(
            owners.get(&hut.id.to_string()).map(String::as_str),
            Some("Neutral")
        );
        assert_eq!(
            owners.get(&oil.id.to_string()).map(String::as_str),
            Some("Special")
        );
        assert_eq!(hut.side, SIDE_NEUTRAL);
        assert_eq!(oil.side, SIDE_NEUTRAL);
    }

    #[test]
    fn map_to_start_second_adopt_keeps_tag_owner_without_recreate() {
        let map = Ini::parse(
            b"[Tags]\nAgain=0,Name\n\
[Structures]\n0=Neutral,CABHUT,256,33,33,0,Again\n",
        )
        .expect("ini");
        let rules = site_rules();
        let mut land = harness_land();
        let mut occupied = HashSet::new();
        let mut units = Vec::new();
        let mut types = BTreeMap::new();
        let mut foundations = BTreeMap::new();
        let mut facings = HashMap::new();
        let mut owners = BTreeMap::new();
        let mut object_tags = BTreeMap::new();
        {
            let mut out = empty_out(
                &mut occupied,
                &mut units,
                &mut types,
                &mut foundations,
                &mut facings,
                &mut owners,
                &mut object_tags,
            );
            adopt_neutral_sites(
                &mut land,
                &map,
                Some(&rules),
                HARNESS_W,
                HARNESS_H,
                &mut out,
            );
        }
        assert_eq!(units.len(), 1);
        let first_id = units[0].id;
        assert_eq!(land.site_size(33, 33), Some((1, 1)));
        // Drop meta to simulate a second pass that previously lost tag / Shelter owner.
        owners.clear();
        object_tags.clear();
        adopt_neutral_sites(
            &mut land,
            &map,
            Some(&rules),
            HARNESS_W,
            HARNESS_H,
            &mut empty_out(
                &mut occupied,
                &mut units,
                &mut types,
                &mut foundations,
                &mut facings,
                &mut owners,
                &mut object_tags,
            ),
        );
        assert_eq!(units.len(), 1, "must not recreate the entity");
        assert_eq!(units[0].id, first_id);
        assert_eq!(units[0].side, SIDE_NEUTRAL);
        let key = first_id.to_string();
        assert_eq!(object_tags.get(&key).map(String::as_str), Some("Again"));
        assert_eq!(owners.get(&key).map(String::as_str), Some("Neutral"));
        assert_eq!(land.site_size(33, 33), Some((1, 1)));
    }

    #[test]
    fn map_to_start_duplicate_same_anchor_keeps_first_tag_owner() {
        let map = Ini::parse(
            b"[Tags]\nFirst=0,A\nSecond=1,B\n\
[Structures]\n\
0=Neutral,CABHUT,256,30,30,0,First\n\
1=Special,CABHUT,256,30,30,0,Second\n",
        )
        .expect("ini");
        let rules = site_rules();
        let mut land = harness_land();
        let mut occupied = HashSet::new();
        let mut units = Vec::new();
        let mut types = BTreeMap::new();
        let mut foundations = BTreeMap::new();
        let mut facings = HashMap::new();
        let mut owners = BTreeMap::new();
        let mut object_tags = BTreeMap::new();
        adopt_neutral_sites(
            &mut land,
            &map,
            Some(&rules),
            HARNESS_W,
            HARNESS_H,
            &mut empty_out(
                &mut occupied,
                &mut units,
                &mut types,
                &mut foundations,
                &mut facings,
                &mut owners,
                &mut object_tags,
            ),
        );
        assert_eq!(units.len(), 1, "same anchor must not recreate");
        let key = units[0].id.to_string();
        assert_eq!(object_tags.get(&key).map(String::as_str), Some("First"));
        assert_eq!(owners.get(&key).map(String::as_str), Some("Neutral"));
        assert_ne!(object_tags.get(&key).map(String::as_str), Some("Second"));
        assert_ne!(owners.get(&key).map(String::as_str), Some("Special"));
    }

    #[test]
    fn map_to_start_rejects_missing_and_blocked_pads() {
        let map_missing = Ini::parse(b"[Structures]\n0=Neutral,CAOILD,256,20,20,0\n").expect("ini");
        let map_blocked = Ini::parse(b"[Structures]\n0=Neutral,CAOILD,256,35,35,0\n").expect("ini");
        let rules = site_rules();

        let mut land_missing = harness_land();
        assert!(!land_missing.in_playable(20, 20));
        assert_eq!(land_missing.surface(20, 20), crate::terrain::SURFACE_VOID);
        let mut occupied = HashSet::new();
        let mut units = Vec::new();
        let mut types = BTreeMap::new();
        let mut foundations = BTreeMap::new();
        let mut facings = HashMap::new();
        let mut owners = BTreeMap::new();
        let mut object_tags = BTreeMap::new();
        adopt_neutral_sites(
            &mut land_missing,
            &map_missing,
            Some(&rules),
            HARNESS_W,
            HARNESS_H,
            &mut empty_out(
                &mut occupied,
                &mut units,
                &mut types,
                &mut foundations,
                &mut facings,
                &mut owners,
                &mut object_tags,
            ),
        );
        assert!(units.is_empty(), "missing cell must reject");
        assert_eq!(land_missing.site_size(20, 20), None);

        let mut land_blocked = harness_land_with(&[(35, 35, TERRAIN_ROCK)]);
        assert!(land_blocked.in_playable(35, 35), "rock still in play_b");
        assert_eq!(
            land_blocked.surface(35, 35),
            crate::terrain::SURFACE_BLOCKED
        );
        occupied.clear();
        units.clear();
        types.clear();
        foundations.clear();
        facings.clear();
        owners.clear();
        object_tags.clear();
        adopt_neutral_sites(
            &mut land_blocked,
            &map_blocked,
            Some(&rules),
            HARNESS_W,
            HARNESS_H,
            &mut empty_out(
                &mut occupied,
                &mut units,
                &mut types,
                &mut foundations,
                &mut facings,
                &mut owners,
                &mut object_tags,
            ),
        );
        assert!(units.is_empty(), "blocked cell must reject");
        assert_eq!(land_blocked.site_size(35, 35), None);
    }

    #[test]
    fn map_sites_can_cross_the_order_boundary_but_not_the_physical_map() {
        let land = harness_land_with(&[(1, 1, TERRAIN_CLEAR)]);
        assert!(!land.in_playable(1, 1));
        assert!(cell_open_for_site(&land, 1, 1));
        assert!(!cell_open_for_site(&land, 1, 2));
    }

    #[test]
    fn structure_rows_capture_seventh_field_tag() {
        let map = Ini::parse(
            b"[Structures]\n0=Neutral,CAOILD,256,1,1,0,MyTag,extra\n1=Special,CABIN,128,2,2\n",
        )
        .expect("ini");
        let rows = collect_structure_rows(&map);
        assert_eq!(rows[0].tag_raw, "MyTag");
        assert!(rows[1].tag_raw.is_empty());
    }
}
