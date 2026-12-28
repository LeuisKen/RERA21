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
/// houses. Only accepted entities participate in active visits.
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
        // The map constructs each known building before deciding whether
        // it can be placed. Some sites have only a terrain representation.
        if let Some(order) = out.placements.as_deref_mut() {
            order.site(row.source_row, None);
        }
        if row.health == 0 {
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
        // A map may put an existing building across water or impassable rock.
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
            order.site(row.source_row, Some((id, row.facing)));
        }
        bind_site_meta(out, id, row, &known_tags);
        claim_footprint(out.occupied, row.rx, row.ry, fw, fh);
        land.mark_site(row.rx, row.ry, fw, fh);
    }
    map_health
}

/// A physical tile is required even outside the playable rectangle.
fn cell_open_for_site(land: &Terrain, x: i32, y: i32) -> bool {
    land.surface(x, y) != crate::terrain::SURFACE_VOID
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
    if let Some(ref mut owners_map) = out.owners
        && !row.owner.is_empty()
    {
        owners_map
            .entry(key.clone())
            .or_insert_with(|| row.owner.clone());
    }
    if let Some(ref mut tags_map) = out.object_tags
        && let Some(tag) = crate::campaign::resolve_object_tag(&row.tag_raw, known_tags)
    {
        tags_map.entry(key).or_insert(tag);
    }
}

/// A destroyed structure is a ground overlay, independent of the house that
/// once owned it. Leave the type and footprint checks to the merged catalog.
pub(super) fn initial_rubble(map: &Ini) -> Vec<(i32, i32, String)> {
    map.section("Structures")
        .unwrap_or_default()
        .iter()
        .filter_map(|(_, value)| {
            let mut fields = value.split(',').map(str::trim);
            let owner = fields.next()?;
            let ty = fields.next()?;
            if owner.is_empty() || ty.is_empty() || fields.next()?.parse::<i32>().ok()? != 0 {
                return None;
            }
            Some((
                fields.next()?.parse().ok()?,
                fields.next()?.parse().ok()?,
                ty.to_owned(),
            ))
        })
        .collect()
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
    if let Some(raw) = super::section_field(Some(rules), type_id, "Foundation")
        && let Some(fh) = super::parse_valid_foundation(raw)
    {
        return fh;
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
mod tests;
