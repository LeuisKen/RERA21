//! Map-authored mobile units and campaign scenario data.
//!
//! Both modes resolve unit types, terrain layers and opening missions here.
//! Only a campaign can create combatant houses and bind trigger tags.

use crate::terrain::{SURFACE_BLOCKED, SURFACE_LAND, SURFACE_VOID, SURFACE_WATER, Terrain};
use rera21_assets::ini::Ini;
use rera21_match::battle::{StartRequest, UnitDto};
use rera21_match::mission::{Recruitment, Sections};
use std::collections::{BTreeMap, HashMap, HashSet};

const KIND_INFANTRY: u8 = 0;
const KIND_TANK: u8 = 1;
const KIND_BASE: u8 = 2;
const STRUCTURE_SECTION: u8 = 3;

/// Entity ids follow occupancy priority. Initialization instead follows
/// section order and the original row, including sites admitted in a later pass.
pub(crate) struct PlacementOrder(Vec<(u8, usize, u32, u8)>);

impl PlacementOrder {
    pub(crate) fn site(&mut self, row: usize, id: u32, facing: u8) {
        self.0.push((STRUCTURE_SECTION, row, id, facing));
    }

    pub(crate) fn finish(mut self, req: &mut StartRequest) {
        self.0.sort_unstable();
        req.placement_order = self
            .0
            .into_iter()
            .map(|(_, _, id, facing)| (id, facing))
            .collect();
    }
}

const SIDE_PLAYER: u8 = 0;
const SIDE_ENEMY: u8 = 1;
const SIDE_ALLY: u8 = 2;
const SIDE_NEUTRAL: u8 = 3;

const MOBILITY_LAND: u8 = 0;
const MOBILITY_WATER: u8 = 1;
const MOBILITY_FLY: u8 = 2;
const MOBILITY_AMPHIBIOUS: u8 = 3;

/// Fill campaign fields on `req` from a real scenario INI and loaded terrain.
///
/// Uses existing `req.rules`. Sets `campaign`, `scenario` (Pack/Preview/Digest
/// dropped), `units`, `types`, `owners`, `object_tags`, `sleeping`, and known
/// multi-cell `foundations`. Does not touch blocked / water / void masks.
///
/// Returns mobile facings and the pending initialization order. The caller
/// finishes the order after admitting neutral structures.
pub(crate) fn populate(
    req: &mut StartRequest,
    map: &Ini,
    land: &Terrain,
) -> Result<(HashMap<u32, u8>, PlacementOrder), String> {
    let seeds = collect_placement_seeds(map);
    let (width, height) = resolve_dims(req, land, &seeds);
    if width <= 0 || height <= 0 {
        return Err("campaign map has empty grid".into());
    }
    req.width = width;
    req.height = height;
    populate_on_map(req, map, land, Placement::Campaign)
}

enum Placement<'a> {
    Campaign,
    Skirmish(&'a mut HashSet<(i32, i32)>),
}

/// Load neutral mobile rows before buildings and starting forces. Only
/// ground-level footprints compete with the reserved starting locations.
pub(crate) fn populate_neutral(
    req: &mut StartRequest,
    map: &Ini,
    land: &Terrain,
    reserved: &mut HashSet<(i32, i32)>,
) -> Result<(HashMap<u32, u8>, PlacementOrder), String> {
    if ["Units", "Aircraft", "Infantry"]
        .iter()
        .all(|name| map.section(name).is_none())
    {
        return Ok((HashMap::new(), PlacementOrder(Vec::new())));
    }
    populate_on_map(req, map, land, Placement::Skirmish(reserved))
}

fn populate_on_map(
    req: &mut StartRequest,
    map: &Ini,
    land: &Terrain,
    mode: Placement<'_>,
) -> Result<(HashMap<u32, u8>, PlacementOrder), String> {
    let mut decks = HashMap::new();
    for ov in &land.map.overlays {
        if let Some((cells, high)) =
            rera21_match::battle::BridgePiece::map_lanes(ov.rx, ov.ry, u16::from(ov.id), ov.data)
        {
            for cell in cells {
                decks.insert(cell, high);
            }
        }
    }
    populate_layers(
        req,
        map,
        req.width,
        req.height,
        |x, y| land.surface(x, y),
        &decks,
        mode,
    )
}

#[cfg(test)]
fn populate_core<F: FnMut(i32, i32) -> u8>(
    req: &mut StartRequest,
    map: &Ini,
    width: i32,
    height: i32,
    surface: F,
) -> Result<HashMap<u32, u8>, String> {
    let (facings, order) = populate_layers(
        req,
        map,
        width,
        height,
        surface,
        &HashMap::new(),
        Placement::Campaign,
    )?;
    order.finish(req);
    Ok(facings)
}

fn populate_layers<F>(
    req: &mut StartRequest,
    map: &Ini,
    width: i32,
    height: i32,
    mut surface: F,
    decks: &HashMap<(i32, i32), bool>,
    mode: Placement<'_>,
) -> Result<(HashMap<u32, u8>, PlacementOrder), String>
where
    F: FnMut(i32, i32) -> u8,
{
    let campaign = matches!(mode, Placement::Campaign);
    let houses = if campaign {
        let player = section_get(map, "Basic", "Player")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "campaign map missing Basic.Player".to_string())?;
        let keys = resolve_player_keys(map, player);
        let allies = resolve_allies(map, player, &keys);
        Some((keys, allies))
    } else {
        None
    };
    let known_tags = if campaign {
        known_tag_ids(map)
    } else {
        HashSet::new()
    };
    let rules = req.rules.as_ref();
    let fly_types = fly_type_set(rules);
    let rules_kind = rules_kind_index(rules);

    let mut candidates: Vec<Candidate> = Vec::new();

    for value in section_values(map, "Infantry") {
        let fields = split_fields(value);
        if fields.len() <= 8 {
            continue;
        }
        consider(
            &mut candidates,
            None,
            &fields[0],
            KIND_INFANTRY,
            &fields[1],
            parse_i32(&fields[3]),
            parse_i32(&fields[4]),
            fields[2].trim().parse::<i32>().unwrap_or(-1),
            parse_i32(&fields[7]),
            false,
            fields.get(11).is_some_and(|v| parse_i32(v) != 0),
            fields[5].parse::<u8>().ok().filter(|&spot| spot <= 4),
            fields
                .get(9)
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0),
            fields.get(8).map(String::as_str).unwrap_or(""),
            fields.get(6).map(String::as_str).unwrap_or(""),
            recruitment(&fields, 10, 12),
            houses.as_ref(),
            &known_tags,
            &rules_kind,
            rules,
            &fly_types,
        );
    }
    for value in section_values(map, "Units") {
        let fields = split_fields(value);
        if fields.len() <= 11 {
            continue;
        }
        consider(
            &mut candidates,
            None,
            &fields[0],
            KIND_TANK,
            &fields[1],
            parse_i32(&fields[3]),
            parse_i32(&fields[4]),
            fields[2].trim().parse::<i32>().unwrap_or(-1),
            parse_i32(&fields[5]),
            false,
            fields.get(10).is_some_and(|v| parse_i32(v) != 0),
            None,
            fields
                .get(8)
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0),
            fields.get(7).map(String::as_str).unwrap_or(""),
            fields.get(6).map(String::as_str).unwrap_or(""),
            recruitment(&fields, 9, 12),
            houses.as_ref(),
            &known_tags,
            &rules_kind,
            rules,
            &fly_types,
        );
    }
    for value in section_values(map, "Aircraft") {
        let fields = split_fields(value);
        if fields.len() <= 5 {
            continue;
        }
        consider(
            &mut candidates,
            None,
            &fields[0],
            KIND_TANK,
            &fields[1],
            parse_i32(&fields[3]),
            parse_i32(&fields[4]),
            fields[2].trim().parse::<i32>().unwrap_or(-1),
            parse_i32(&fields[5]),
            true,
            false,
            None,
            fields
                .get(8)
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0),
            fields.get(7).map(String::as_str).unwrap_or(""),
            fields.get(6).map(String::as_str).unwrap_or(""),
            recruitment(&fields, 9, 10),
            houses.as_ref(),
            &known_tags,
            &rules_kind,
            rules,
            &fly_types,
        );
    }
    // Count all source rows, including neutral, invalid and rejected ones.
    // The site pass uses the same ordinal even for sparse or unordered keys.
    let structures = map
        .section("Structures")
        .filter(|_| campaign)
        .unwrap_or_default();
    for (row, (_, value)) in structures.iter().enumerate() {
        let fields = split_fields(value);
        if fields.len() <= 15 {
            continue;
        }
        consider(
            &mut candidates,
            Some(row),
            &fields[0],
            KIND_BASE,
            &fields[1],
            parse_i32(&fields[3]),
            parse_i32(&fields[4]),
            fields[2].trim().parse::<i32>().unwrap_or(-1),
            parse_i32(&fields[5]) & 0xff,
            true,
            false,
            None,
            0,
            fields.get(6).map(String::as_str).unwrap_or(""),
            "",
            Recruitment::default(),
            houses.as_ref(),
            &known_tags,
            &rules_kind,
            rules,
            &fly_types,
        );
    }

    candidates.sort_by(|a, b| a.priority.cmp(&b.priority).then(a.order.cmp(&b.order)));

    let layer_aware = rules.is_some();
    let mut campaign_cells = HashSet::new();
    let occupied = match mode {
        Placement::Campaign => &mut campaign_cells,
        Placement::Skirmish(cells) => cells,
    };
    // Building footprints conflict with each other across the whole bib.
    // Ground traffic may share only the apron, in either placement order.
    let mut reserved_buildings = HashSet::new();
    let mut occupied_deck = HashSet::new();
    let mut bridge_units = Vec::new();
    let mut map_health = HashMap::new();
    let mut map_veterancy = Vec::new();
    let mut map_recruitment = Vec::new();
    let mut placements = Vec::with_capacity(candidates.len());
    let mut occupied_air: HashSet<(i32, i32)> = HashSet::new();
    let mut units: Vec<UnitDto> = Vec::new();
    let mut types: BTreeMap<String, String> = BTreeMap::new();
    let mut owners: BTreeMap<String, String> = BTreeMap::new();
    let mut object_tags: BTreeMap<String, String> = BTreeMap::new();
    let mut foundations: BTreeMap<String, [i32; 2]> = BTreeMap::new();
    let mut sleeping: Vec<u32> = Vec::new();
    let mut hunting = Vec::new();
    let mut guarding = Vec::new();
    let mut area_guarding = Vec::new();
    let mut sticky = Vec::new();
    let mut harvesting = Vec::new();
    let mut infantry_spots = Vec::new();
    let mut ground_groups = HashMap::<(i32, i32), (u8, usize)>::new();
    let mut facings: HashMap<u32, u8> = HashMap::new();
    let mut next_id: u32 = 1;

    for c in &candidates {
        let rules_mode = if layer_aware {
            if c.kind == KIND_BASE {
                MOBILITY_LAND
            } else {
                mobility_of_type(rules, &c.type_id, &fly_types)
            }
        } else {
            c.mobility
        };
        let is_air = layer_aware && rules_mode == MOBILITY_FLY && c.kind != KIND_BASE;
        let place_mode = if layer_aware { rules_mode } else { c.mobility };
        let (fw, fh) = if c.kind == KIND_BASE {
            resolve_foundation(rules, &c.type_id)
        } else {
            (1, 1)
        };

        let bib = c.kind == KIND_BASE
            && fw > 1
            && rules_section(rules, &c.type_id).is_some_and(rera21_match::rules::has_factory_bib);
        let anchor = (c.rx, c.ry);
        let mobile = !is_air && c.kind != KIND_BASE;
        let deck = decks
            .get(&anchor)
            .copied()
            .filter(|&high| mobile && place_mode != MOBILITY_WATER && (!high || c.on_bridge));
        let in_bounds = (0..width).contains(&c.rx) && (0..height).contains(&c.ry);
        let ground_infantry = !is_air
            && c.kind == KIND_INFANTRY
            && deck.is_none()
            && c.infantry_spot.is_some()
            && rules.is_some_and(|r| r.contains_key(&c.type_id));
        let shared = ground_infantry
            && ground_groups.get(&anchor).is_some_and(|&(side, count)| {
                side == c.side && count < rera21_match::battle::OpeningBudget::INFANTRY_PER_CELL
            });
        // A skirmish has no scripted reinforcements to relocate. Invalid
        // rows must not materialize next to a start or in an unrelated cell.
        if !campaign && !in_bounds {
            continue;
        }
        let cell = if shared {
            Some(anchor)
        } else if let Some(upper) = deck {
            let layer = if upper { &occupied_deck } else { &*occupied };
            (in_bounds && surface(c.rx, c.ry) != SURFACE_VOID && !layer.contains(&anchor))
                .then_some(anchor)
        } else if mobile
            && in_bounds
            && !occupied.contains(&anchor)
            && matches!(surface(c.rx, c.ry), SURFACE_LAND | SURFACE_WATER)
        {
            // A scenario may place a vehicle on a surface it cannot enter
            // by driving. Keep its authored position and lower traffic layer.
            Some(anchor)
        } else if !campaign {
            (is_air && !occupied_air.contains(&anchor) && surface(c.rx, c.ry) != SURFACE_VOID)
                .then_some(anchor)
        } else if c.kind == KIND_BASE {
            place_footprint(
                width,
                height,
                c.rx,
                c.ry,
                fw,
                fh,
                occupied,
                &reserved_buildings,
                bib,
                c.ignore_blocked,
                place_mode,
                &mut surface,
            )
        } else {
            let layer = if is_air { &occupied_air } else { &*occupied };
            place_at(
                width,
                height,
                c.rx,
                c.ry,
                layer,
                c.ignore_blocked,
                place_mode,
                &mut surface,
            )
        };
        let Some((px, py)) = cell else {
            continue;
        };

        if deck.is_some() {
            bridge_units.push(next_id);
        }
        if deck == Some(true) {
            occupied_deck.insert((px, py));
        } else if is_air {
            occupied_air.insert((px, py));
        } else if c.kind == KIND_BASE {
            claim_cells(&mut reserved_buildings, px, py, fw, fh);
            claim_cells(occupied, px, py, fw - i32::from(bib), fh);
        } else {
            occupied.insert((px, py));
            if ground_infantry {
                ground_groups.entry((px, py)).or_insert((c.side, 0)).1 += 1;
            }
        }

        let id = next_id;
        next_id = next_id.saturating_add(1);
        units.push(UnitDto {
            id,
            side: c.side,
            kind: c.kind,
            x: px,
            y: py,
            hp: rera21_match::battle::default_map_hp(c.kind, c.health),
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
        placements.push((c.section, c.order, id, c.facing));
        if campaign && c.recruitment != Recruitment::default() {
            map_recruitment.push((id, c.recruitment));
        }
        if c.experience != 0 {
            map_veterancy.push((id, c.experience));
        }
        if c.health < 256 {
            map_health.insert(id, c.health);
        }
        let key = id.to_string();
        if !c.type_id.is_empty() {
            types.insert(key.clone(), c.type_id.clone());
        }
        if !c.owner.is_empty() {
            owners.insert(key.clone(), c.owner.clone());
        }
        if let Some(tag) = &c.tag {
            object_tags.insert(key.clone(), tag.clone());
        }
        if c.kind == KIND_BASE && (fw > 1 || fh > 1) {
            foundations.insert(key, [fw, fh]);
        }
        match c.mission {
            PlacedMission::Sleep => sleeping.push(id),
            PlacedMission::Hunt if matches!(c.side, SIDE_PLAYER | SIDE_ENEMY) => hunting.push(id),
            // Guard includes the idle mission of noncombatants. Hunt is
            // restricted separately because it assigns hostile targets.
            PlacedMission::Guard => guarding.push(id),
            PlacedMission::AreaGuard => area_guarding.push(id),
            PlacedMission::Sticky => sticky.push(id),
            PlacedMission::Harvest => harvesting.push(id),
            _ => {}
        }
        if let Some(spot) = c.infantry_spot {
            infantry_spots.push((id, spot));
        }
        // Only placed non-buildings keep map facing, keyed by final id.
        if c.kind != KIND_BASE {
            facings.insert(id, c.facing);
        }
    }

    if campaign && units.is_empty() {
        return Err("no valid units for campaign".into());
    }

    req.campaign = campaign;
    req.units = units;
    req.types = types;
    req.owners = owners;
    req.object_tags = object_tags;
    req.sleeping = sleeping;
    req.hunting = hunting;
    req.guarding = guarding;
    req.area_guarding = area_guarding;
    req.sticky = sticky;
    req.harvesting = harvesting;
    req.infantry_spots = infantry_spots;
    req.bridge_units = bridge_units;
    req.map_health = map_health;
    req.map_veterancy = map_veterancy;
    req.map_recruitment = map_recruitment;
    req.foundations = foundations;
    if campaign {
        req.skirmish_ai = false;
        if req.difficulty.trim().is_empty() {
            req.difficulty = "normal".into();
        }
        req.scenario = Some(filter_scenario_sections(ini_to_sections(map)));
    }
    Ok((facings, PlacementOrder(placements)))
}

#[derive(Clone)]
struct Candidate {
    side: u8,
    kind: u8,
    rx: i32,
    ry: i32,
    health: u16,
    experience: u32,
    type_id: String,
    owner: String,
    ignore_blocked: bool,
    on_bridge: bool,
    mobility: u8,
    priority: i32,
    section: u8,
    order: usize,
    tag: Option<String>,
    mission: PlacedMission,
    recruitment: Recruitment,
    infantry_spot: Option<u8>,
    /// Map-authored facing in `0..255` (raw field mod 256).
    facing: u8,
}

#[derive(Clone, Copy)]
enum PlacedMission {
    None,
    Sleep,
    Guard,
    AreaGuard,
    Sticky,
    Hunt,
    Harvest,
}

#[allow(clippy::too_many_arguments)]
fn consider(
    out: &mut Vec<Candidate>,
    structure_row: Option<usize>,
    owner: &str,
    kind: u8,
    type_id: &str,
    rx: i32,
    ry: i32,
    health_field: i32,
    facing: i32,
    ignore_blocked: bool,
    on_bridge: bool,
    infantry_spot: Option<u8>,
    experience: u32,
    tag_raw: &str,
    mission_raw: &str,
    recruitment: Recruitment,
    houses: Option<&(HashSet<String>, HashSet<String>)>,
    known_tags: &HashSet<String>,
    rules_kind: &HashMap<String, u8>,
    rules: Option<&Sections>,
    fly_types: &HashSet<String>,
) {
    let house = owner.trim();
    if house.is_empty() {
        return;
    }
    let house_key = house.to_ascii_lowercase();
    let side = if is_skip_house(&house_key) {
        if kind == KIND_BASE {
            return;
        }
        if kind != KIND_INFANTRY && kind != KIND_TANK {
            return;
        }
        let Some(&rk) = rules_kind.get(&type_id.trim().to_ascii_lowercase()) else {
            return;
        };
        if rk != kind {
            return;
        }
        SIDE_NEUTRAL
    } else {
        let Some((player_keys, allies)) = houses else {
            return;
        };
        match side_of_owner(house, player_keys, allies) {
            Some(s) => s,
            None => return,
        }
    };
    if health_field < 0 {
        return;
    }
    // Fly mobility from AircraftTypes / MovementZone=Fly in rules.
    let mobility = mobility_of_type(rules, type_id, fly_types);
    let ignore = ignore_blocked || mobility == MOBILITY_FLY;
    let priority = i32::from(side) * 10
        + if kind == KIND_BASE {
            0
        } else if kind == KIND_TANK {
            1
        } else {
            2
        };
    let seq = structure_row.unwrap_or(out.len());
    out.push(Candidate {
        side,
        kind,
        rx,
        ry,
        health: health_field.min(256) as u16,
        type_id: type_id.trim().to_string(),
        owner: house.to_string(),
        ignore_blocked: ignore,
        on_bridge,
        mobility,
        priority,
        section: match kind {
            KIND_INFANTRY => 2,
            KIND_BASE => STRUCTURE_SECTION,
            _ => u8::from(ignore_blocked),
        },
        order: seq,
        experience,
        tag: resolve_object_tag(tag_raw, known_tags),
        recruitment,
        mission: match mission_raw.trim() {
            v if is_sleep_or_harmless(v) => PlacedMission::Sleep,
            v if v.eq_ignore_ascii_case("hunt") => PlacedMission::Hunt,
            v if v.eq_ignore_ascii_case("guard") => PlacedMission::Guard,
            v if v.eq_ignore_ascii_case("area guard") => PlacedMission::AreaGuard,
            v if v.eq_ignore_ascii_case("sticky") => PlacedMission::Sticky,
            v if v.eq_ignore_ascii_case("harvest") => PlacedMission::Harvest,
            _ => PlacedMission::None,
        },
        facing: facing_byte(facing),
        infantry_spot,
    });
}

fn facing_byte(raw: i32) -> u8 {
    raw.rem_euclid(256) as u8
}

fn resolve_dims(req: &StartRequest, land: &Terrain, seeds: &[(i32, i32)]) -> (i32, i32) {
    if req.width > 0 && req.height > 0 {
        return (req.width, req.height);
    }
    let mut max_rx = 0i32;
    let mut max_ry = 0i32;
    for tile in &land.map.tiles {
        max_rx = max_rx.max(tile.rx);
        max_ry = max_ry.max(tile.ry);
    }
    for &(x, y) in land.map.waypoints.values() {
        max_rx = max_rx.max(x);
        max_ry = max_ry.max(y);
    }
    for &(x, y) in seeds {
        max_rx = max_rx.max(x);
        max_ry = max_ry.max(y);
    }
    if land.map.width > 0 {
        max_rx = max_rx.max((land.map.width as i32).saturating_sub(1));
    }
    if land.map.height > 0 {
        max_ry = max_ry.max((land.map.height as i32).saturating_sub(1));
    }
    (max_rx.saturating_add(1), max_ry.saturating_add(1))
}

fn collect_placement_seeds(map: &Ini) -> Vec<(i32, i32)> {
    let mut seeds = Vec::new();
    for value in section_values(map, "Infantry") {
        let fields = split_fields(value);
        if fields.len() <= 8 {
            continue;
        }
        seeds.push((parse_i32(&fields[3]), parse_i32(&fields[4])));
    }
    for value in section_values(map, "Units") {
        let fields = split_fields(value);
        if fields.len() <= 11 {
            continue;
        }
        seeds.push((parse_i32(&fields[3]), parse_i32(&fields[4])));
    }
    for value in section_values(map, "Aircraft") {
        let fields = split_fields(value);
        if fields.len() <= 5 {
            continue;
        }
        seeds.push((parse_i32(&fields[3]), parse_i32(&fields[4])));
    }
    for value in section_values(map, "Structures") {
        let fields = split_fields(value);
        if fields.len() <= 15 {
            continue;
        }
        seeds.push((parse_i32(&fields[3]), parse_i32(&fields[4])));
    }
    seeds
}

fn ini_to_sections(ini: &Ini) -> Sections {
    let mut out = Sections::new();
    for name in ini.names() {
        if let Some(entries) = ini.section(name) {
            out.insert(name.to_string(), entries.to_vec());
        }
    }
    out
}

fn filter_scenario_sections(sections: Sections) -> Sections {
    sections
        .into_iter()
        .filter(|(name, _)| {
            let lower = name.to_ascii_lowercase();
            if lower.contains("pack") {
                return false;
            }
            if lower == "preview" || lower == "digest" {
                return false;
            }
            true
        })
        .collect()
}

fn section_get<'a>(ini: &'a Ini, section: &str, key: &str) -> Option<&'a str> {
    ini.get(section, key)
}

fn section_values<'a>(ini: &'a Ini, name: &str) -> Vec<&'a str> {
    match ini.section(name) {
        Some(entries) => entries
            .iter()
            .map(|(_, v)| v.as_str())
            .filter(|v| !v.is_empty())
            .collect(),
        None => Vec::new(),
    }
}

fn section_map_fields(ini: &Ini, name: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if let Some(entries) = ini.section(name) {
        for (k, v) in entries {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

fn rules_section<'a>(rules: Option<&'a Sections>, name: &str) -> Option<&'a [(String, String)]> {
    let rules = rules?;
    if let Some(entries) = rules.get(name) {
        return Some(entries.as_slice());
    }
    let lower = name.to_ascii_lowercase();
    rules
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(&lower))
        .map(|(_, v)| v.as_slice())
}

fn rules_field<'a>(rules: Option<&'a Sections>, section: &str, key: &str) -> Option<&'a str> {
    let entries = rules_section(rules, section)?;
    entries
        .iter()
        .rev()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

fn rules_values(rules: Option<&Sections>, list: &str) -> Vec<String> {
    match rules_section(rules, list) {
        Some(entries) => entries
            .iter()
            .map(|(_, v)| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .collect(),
        None => Vec::new(),
    }
}

fn recruitment(fields: &[String], group_col: usize, flags_col: usize) -> Recruitment {
    let allowed = |col: usize| fields.get(col).is_none_or(|raw| parse_i32(raw) != 0);
    Recruitment {
        group: fields.get(group_col).map_or(-1, |raw| parse_i32(raw)),
        scripted: allowed(flags_col),
        automatic: allowed(flags_col + 1),
    }
}

fn split_fields(value: &str) -> Vec<String> {
    value.split(',').map(|s| s.trim().to_string()).collect()
}

fn parse_i32(raw: &str) -> i32 {
    raw.trim().parse::<i32>().unwrap_or(0)
}

fn is_skip_house(key: &str) -> bool {
    key == "neutral" || key == "special" || key == "civilian"
}

fn flag_yes(raw: &str) -> bool {
    let v = raw.trim().to_ascii_lowercase();
    v == "yes" || v == "1" || v == "true" || v == "on"
}

fn eq_ignore(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn is_sleep_or_harmless(raw: &str) -> bool {
    let v = raw.trim().to_ascii_lowercase();
    v == "sleep" || v == "harmless"
}

fn resolve_player_keys(ini: &Ini, player_name: &str) -> HashSet<String> {
    let mut keys = HashSet::new();
    let house = player_name.trim();
    if !house.is_empty() {
        keys.insert(house.to_ascii_lowercase());
    }
    keys.insert("player".into());
    let fields = section_map_fields(ini, player_name);
    if let Some(country) = fields
        .get("Country")
        .or_else(|| fields.get("country"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        keys.insert(country.to_ascii_lowercase());
    }
    keys
}

fn resolve_allies(ini: &Ini, player_name: &str, player_keys: &HashSet<String>) -> HashSet<String> {
    let mut allied = HashSet::new();
    let fields = section_map_fields(ini, player_name);
    let raw = fields
        .get("Allies")
        .or_else(|| fields.get("allies"))
        .map(String::as_str)
        .unwrap_or("");
    for part in raw.split(',') {
        let name = part.trim();
        if name.is_empty() {
            continue;
        }
        let key = name.to_ascii_lowercase();
        if player_keys.contains(&key) {
            continue;
        }
        allied.insert(key);
    }
    allied
}

fn side_of_owner(
    owner: &str,
    player_keys: &HashSet<String>,
    allies: &HashSet<String>,
) -> Option<u8> {
    let name = owner.trim();
    if name.is_empty() {
        return None;
    }
    let key = name.to_ascii_lowercase();
    if is_skip_house(&key) {
        return None;
    }
    if player_keys.contains(&key) {
        return Some(SIDE_PLAYER);
    }
    if allies.contains(&key) {
        return Some(SIDE_ALLY);
    }
    Some(SIDE_ENEMY)
}

pub(crate) fn known_tag_ids(ini: &Ini) -> HashSet<String> {
    let mut known = HashSet::new();
    if let Some(entries) = ini.section("Tags") {
        for (id, _) in entries {
            let id = id.trim();
            if !id.is_empty() {
                known.insert(id.to_ascii_lowercase());
            }
        }
    }
    known
}

pub(crate) fn resolve_object_tag(raw: &str, known: &HashSet<String>) -> Option<String> {
    let tag = raw.trim();
    if tag.is_empty() {
        return None;
    }
    if tag.eq_ignore_ascii_case("none") {
        return None;
    }
    if !known.contains(&tag.to_ascii_lowercase()) {
        return None;
    }
    Some(tag.to_string())
}

fn rules_kind_index(rules: Option<&Sections>) -> HashMap<String, u8> {
    let mut map = HashMap::new();
    let tables = [
        ("InfantryTypes", KIND_INFANTRY),
        ("VehicleTypes", KIND_TANK),
        ("AircraftTypes", KIND_TANK),
        ("BuildingTypes", KIND_BASE),
    ];
    for (list, kind) in tables {
        for value in rules_values(rules, list) {
            let key = value.to_ascii_lowercase();
            if !key.is_empty() {
                map.insert(key, kind);
            }
        }
    }
    map
}

fn fly_type_set(rules: Option<&Sections>) -> HashSet<String> {
    let mut set = HashSet::new();
    for value in rules_values(rules, "AircraftTypes") {
        let key = value.to_ascii_lowercase();
        if !key.is_empty() {
            set.insert(key);
        }
    }
    for list in ["InfantryTypes", "VehicleTypes", "BuildingTypes"] {
        for id in rules_values(rules, list) {
            let key = id.to_ascii_lowercase();
            if key.is_empty() || set.contains(&key) {
                continue;
            }
            let zone = rules_field(rules, &id, "MovementZone").unwrap_or("");
            if eq_ignore(zone.trim(), "Fly") {
                set.insert(key);
            }
        }
    }
    set
}

fn mobility_of_type(rules: Option<&Sections>, type_id: &str, fly_types: &HashSet<String>) -> u8 {
    let id = type_id.trim();
    if id.is_empty() {
        return MOBILITY_LAND;
    }
    let zone = rules_field(rules, id, "MovementZone")
        .unwrap_or("")
        .trim()
        .to_string();
    let speed_type = rules_field(rules, id, "SpeedType")
        .unwrap_or("")
        .trim()
        .to_string();
    let naval = flag_yes(rules_field(rules, id, "Naval").unwrap_or(""));
    let id_lower = id.to_ascii_lowercase();
    if fly_types.contains(&id_lower) {
        return MOBILITY_FLY;
    }
    if eq_ignore(&speed_type, "Hover")
        || eq_ignore(&zone, "Hover")
        || zone.to_ascii_lowercase().starts_with("amphibious")
    {
        return MOBILITY_AMPHIBIOUS;
    }
    if eq_ignore(&zone, "Water") || eq_ignore(&speed_type, "Float") || naval {
        return MOBILITY_WATER;
    }
    MOBILITY_LAND
}

fn resolve_foundation(rules: Option<&Sections>, type_id: &str) -> (i32, i32) {
    if let Some(raw) = rules_field(rules, type_id, "Foundation") {
        if let Some(fh) = parse_foundation(raw) {
            return fh;
        }
    }
    known_foundation(type_id)
}

fn parse_foundation(raw: &str) -> Option<(i32, i32)> {
    rera21_match::rules::parse_foundation_size(raw)
}

fn known_foundation(type_id: &str) -> (i32, i32) {
    match type_id.trim().to_ascii_uppercase().as_str() {
        "GACNST" | "NACNST" | "YACNST" => (4, 4),
        "GAPOWR" | "YAPOWR" => (2, 2),
        "NAPOWR" => (3, 2),
        "GAPILE" => (3, 2),
        "NAHAND" => (2, 2),
        "YABRCK" => (2, 3),
        "GAREFN" | "NAREFN" => (4, 3),
        "YAREFN" => (2, 2),
        "GAWEAP" | "NAWEAP" | "YAWEAP" => (5, 3),
        "GAYARD" | "NAYARD" | "YAYARD" => (4, 4),
        "GAAIRC" | "AMRADR" => (3, 2),
        "NARADR" => (2, 2),
        "GATECH" | "YATECH" => (3, 2),
        "NATECH" => (3, 3),
        "GADEPT" | "NADEPT" | "YADEPT" => (3, 3),
        "YAPSYT" => (3, 3),
        "NANRCT" => (4, 4),
        "YAGRND" => (3, 3),
        _ => (1, 1),
    }
}

fn claim_cells(occupied: &mut HashSet<(i32, i32)>, x: i32, y: i32, w: i32, h: i32) {
    for dy in 0..h {
        for dx in 0..w {
            occupied.insert((x + dx, y + dy));
        }
    }
}

fn cell_passable<F>(mode: u8, x: i32, y: i32, surface: &mut F) -> bool
where
    F: FnMut(i32, i32) -> u8,
{
    let s = surface(x, y);
    match mode {
        MOBILITY_FLY => s != SURFACE_VOID,
        MOBILITY_WATER => s == SURFACE_WATER,
        MOBILITY_AMPHIBIOUS => s == SURFACE_WATER || (s != SURFACE_VOID && s != SURFACE_BLOCKED),
        _ => s == SURFACE_LAND,
    }
}

#[allow(clippy::too_many_arguments)]
fn place_at<F>(
    width: i32,
    height: i32,
    rx: i32,
    ry: i32,
    occupied: &HashSet<(i32, i32)>,
    ignore_blocked: bool,
    mobility: u8,
    surface: &mut F,
) -> Option<(i32, i32)>
where
    F: FnMut(i32, i32) -> u8,
{
    let skip_terrain = ignore_blocked && mobility != MOBILITY_FLY;
    if (0..width).contains(&rx)
        && (0..height).contains(&ry)
        && !occupied.contains(&(rx, ry))
        && (skip_terrain || cell_passable(mobility, rx, ry, surface))
    {
        return Some((rx, ry));
    }
    collect_near(
        width,
        height,
        rx,
        ry,
        occupied,
        1,
        skip_terrain,
        mobility,
        surface,
    )
    .into_iter()
    .next()
}

#[allow(clippy::too_many_arguments)]
fn place_footprint<F>(
    width: i32,
    height: i32,
    rx: i32,
    ry: i32,
    fw: i32,
    fh: i32,
    occupied: &HashSet<(i32, i32)>,
    reserved_buildings: &HashSet<(i32, i32)>,
    bib: bool,
    ignore_blocked: bool,
    mobility: u8,
    surface: &mut F,
) -> Option<(i32, i32)>
where
    F: FnMut(i32, i32) -> u8,
{
    let skip_terrain = ignore_blocked && mobility != MOBILITY_FLY;
    let fits = |x: i32, y: i32, surface: &mut F| -> bool {
        for dy in 0..fh {
            for dx in 0..fw {
                let cx = x + dx;
                let cy = y + dy;
                if cx < 0 || cy < 0 || cx >= width || cy >= height {
                    return false;
                }
                if reserved_buildings.contains(&(cx, cy))
                    || (!(bib && dx == fw - 1) && occupied.contains(&(cx, cy)))
                {
                    return false;
                }
                if !skip_terrain && !cell_passable(mobility, cx, cy, surface) {
                    return false;
                }
            }
        }
        true
    };
    if fits(rx, ry, surface) {
        return Some((rx, ry));
    }
    let max_r = width.max(height);
    let mut found: Vec<(i32, i32, i32)> = Vec::new();
    for r in 0..=max_r {
        for dy in -r..=r {
            for dx in -r..=r {
                if dx.abs() != r && dy.abs() != r && r != 0 {
                    continue;
                }
                let x = rx + dx;
                let y = ry + dy;
                if !fits(x, y, surface) {
                    continue;
                }
                found.push((x, y, dx.abs() + dy.abs()));
            }
        }
        if !found.is_empty() {
            break;
        }
    }
    found.sort_by(|a, b| a.2.cmp(&b.2).then(a.1.cmp(&b.1)).then(a.0.cmp(&b.0)));
    found.first().map(|&(x, y, _)| (x, y))
}

#[allow(clippy::too_many_arguments)]
fn collect_near<F>(
    width: i32,
    height: i32,
    ox: i32,
    oy: i32,
    occupied: &HashSet<(i32, i32)>,
    need: usize,
    ignore_blocked: bool,
    mobility: u8,
    surface: &mut F,
) -> Vec<(i32, i32)>
where
    F: FnMut(i32, i32) -> u8,
{
    let mut found: Vec<(i32, i32, i32)> = Vec::new();
    let max_r = width.max(height);
    for r in 0..=max_r {
        if found.len() >= need {
            break;
        }
        for dy in -r..=r {
            for dx in -r..=r {
                if dx.abs() != r && dy.abs() != r && r != 0 {
                    continue;
                }
                let x = ox + dx;
                let y = oy + dy;
                if x < 0 || y < 0 || x >= width || y >= height {
                    continue;
                }
                if occupied.contains(&(x, y)) {
                    continue;
                }
                if !ignore_blocked && !cell_passable(mobility, x, y, surface) {
                    continue;
                }
                found.push((x, y, dx.abs() + dy.abs()));
            }
        }
    }
    found.sort_by(|a, b| a.2.cmp(&b.2).then(a.1.cmp(&b.1)).then(a.0.cmp(&b.0)));
    found
        .into_iter()
        .take(need)
        .map(|(x, y, _)| (x, y))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ini(text: &str) -> Ini {
        Ini::parse(text.as_bytes()).expect("ini")
    }

    fn land_surface(cells: &HashMap<(i32, i32), u8>) -> impl FnMut(i32, i32) -> u8 + '_ {
        move |x, y| cells.get(&(x, y)).copied().unwrap_or(SURFACE_VOID)
    }

    fn base_req(rules: Sections) -> StartRequest {
        StartRequest {
            width: 16,
            height: 16,
            rules: Some(rules),
            difficulty: "normal".into(),
            ..Default::default()
        }
    }

    fn tiny_rules() -> Sections {
        let mut s = Sections::new();
        s.insert("InfantryTypes".into(), vec![("0".into(), "E1".into())]);
        s.insert(
            "VehicleTypes".into(),
            vec![("0".into(), "MTNK".into()), ("1".into(), "HOVER".into())],
        );
        s.insert("AircraftTypes".into(), vec![("0".into(), "ORCA".into())]);
        s.insert(
            "BuildingTypes".into(),
            vec![("0".into(), "GACNST".into()), ("1".into(), "GAPOWR".into())],
        );
        s.insert("E1".into(), vec![("Strength".into(), "100".into())]);
        s.insert("MTNK".into(), vec![("Strength".into(), "240".into())]);
        s.insert(
            "HOVER".into(),
            vec![
                ("Strength".into(), "240".into()),
                ("SpeedType".into(), "Hover".into()),
            ],
        );
        s.insert(
            "ORCA".into(),
            vec![
                ("Strength".into(), "240".into()),
                ("MovementZone".into(), "Fly".into()),
            ],
        );
        s.insert(
            "GACNST".into(),
            vec![
                ("Strength".into(), "800".into()),
                ("Foundation".into(), "4x4".into()),
            ],
        );
        s.insert(
            "GAPOWR".into(),
            vec![
                ("Strength".into(), "800".into()),
                ("Foundation".into(), "2x2".into()),
            ],
        );
        s
    }

    #[test]
    fn filter_drops_pack_preview_digest_keeps_triggers() {
        let mut sections = Sections::new();
        sections.insert("Basic".into(), vec![("Player".into(), "Greece".into())]);
        sections.insert("IsoMapPack5".into(), vec![("0".into(), "xx".into())]);
        sections.insert("Preview".into(), vec![("Size".into(), "1,1".into())]);
        sections.insert("Digest".into(), vec![("0".into(), "aa".into())]);
        sections.insert("Triggers".into(), vec![("0".into(), "t".into())]);
        sections.insert("SomePackData".into(), vec![("0".into(), "z".into())]);
        let filtered = filter_scenario_sections(sections);
        assert!(filtered.contains_key("Basic"));
        assert!(filtered.contains_key("Triggers"));
        assert!(!filtered.contains_key("IsoMapPack5"));
        assert!(!filtered.contains_key("Preview"));
        assert!(!filtered.contains_key("Digest"));
        assert!(!filtered.contains_key("SomePackData"));
    }

    #[test]
    fn map_defaults_when_no_type_strength_is_available() {
        use rera21_match::battle::default_map_hp as scale_hp;
        assert_eq!(scale_hp(KIND_INFANTRY, 256), 100);
        assert_eq!(scale_hp(KIND_TANK, 256), 240);
        assert_eq!(scale_hp(KIND_BASE, 256), 800);
        assert_eq!(scale_hp(KIND_INFANTRY, 128), 50);
        assert_eq!(scale_hp(KIND_BASE, 0), 0);
    }

    #[test]
    fn recruitment_fields_follow_accepted_objects_across_section_reordering() {
        let map = ini(r#"
[Basic]
Player=Greece
[Greece]
Country=Americans
[Infantry]
3=Greece,E1,0,1,2,1,Guard,0,None,0,4,0,0,0
7=Greece,E1,256,3,2,1,Guard,0,None,0,6,0,0,1
8=Greece,E1,256,4,2,1,Guard,0,None
[Units]
1=Greece,MTNK,256,6,2,0,Guard,None,0,7,0,-1,1,0
[Aircraft]
5=Greece,ORCA,256,8,2,0,Guard,None,0,8,0,0
"#);
        let cells = (0..16).map(|x| ((x, 2), SURFACE_LAND)).collect();
        let mut req = base_req(tiny_rules());
        populate_core(&mut req, &map, 16, 16, land_surface(&cells)).unwrap();
        let policy = |x| {
            let id = req.units.iter().find(|u| u.x == x).unwrap().id;
            req.map_recruitment.iter().find(|r| r.0 == id).map(|r| r.1)
        };
        assert_eq!(
            policy(3),
            Some(Recruitment {
                group: 6,
                scripted: false,
                automatic: true
            })
        );
        assert_eq!(policy(4), None);
        assert_eq!(
            policy(6),
            Some(Recruitment {
                group: 7,
                scripted: true,
                automatic: false
            })
        );
        assert_eq!(
            policy(8),
            Some(Recruitment {
                group: 8,
                scripted: false,
                automatic: false
            })
        );
    }

    #[test]
    fn guard_includes_neutral_and_allied_missions_but_hunt_excludes_passive_houses() {
        let map = ini(r#"
[Basic]
Player=Greece
[Greece]
Country=Americans
Allies=France
[Infantry]
0=Greece,E1,256,3,2,1,gUaRd,64,None
1=France,E1,256,4,2,4,Hunt,0,None
2=Neutral,E1,256,5,2,5,Hunt,0,None
3=Neutral,E1,256,9,2,1,Guard,0,None
4=France,E1,256,10,2,1,Guard,0,None
[Units]
0=Greece,MTNK,256,6,2,0,Hunt,None,0,-1,0,-1,1,0
1=Russians,MTNK,256,8,2,0,Sleep,None,0,-1,0,-1,1,0
2=Greece,CMIN,256,11,2,0,HaRvEsT,None,0,-1,0,-1,1,0
"#);
        let cells = (0..16).map(|x| ((x, 2), SURFACE_LAND)).collect();
        let mut req = base_req(tiny_rules());
        populate_core(&mut req, &map, 16, 16, land_surface(&cells)).unwrap();
        let id = |x| req.units.iter().find(|u| u.x == x).unwrap().id;
        assert_eq!(req.guarding, vec![id(3), id(10), id(9)]);
        assert_eq!(
            req.infantry_spots,
            vec![(id(3), 1), (id(4), 4), (id(10), 1), (id(9), 1)]
        );
        assert_eq!(req.hunting, vec![id(6)]);
        assert_eq!(req.harvesting, vec![id(11)]);
        assert_eq!(req.sleeping, vec![id(8)]);
    }

    #[test]
    fn scenario_keeps_the_authored_factory_door_occupied_in_either_house_order() {
        for owner in ["Greece", "Russians"] {
            let map = ini(&format!(
                "[Basic]\nPlayer=Greece\n[Structures]\n\
                0={owner},WORKS,256,4,4,0,None,0,0,0,0,0,0,0,0,0,0\n\
                [Units]\n0=Greece,MTNK,256,8,5,192,Guard,None,0,-1,0,-1,1,0\n"
            ));
            let mut rules = tiny_rules();
            rules
                .get_mut("BuildingTypes")
                .unwrap()
                .push(("2".into(), "WORKS".into()));
            rules.insert(
                "WORKS".into(),
                vec![
                    ("Strength".into(), "800".into()),
                    ("Foundation".into(), "5x3".into()),
                    ("Factory".into(), "UnitType".into()),
                    ("WeaponsFactory".into(), "yes".into()),
                    ("Bib".into(), "yes".into()),
                ],
            );
            let mut req = base_req(rules);
            populate_core(&mut req, &map, 16, 16, |_, _| SURFACE_LAND).unwrap();
            let factory = req.units.iter().find(|u| u.kind == KIND_BASE).unwrap();
            let tank = req.units.iter().find(|u| u.kind == KIND_TANK).unwrap();
            assert_eq!((factory.x, factory.y), (4, 4));
            assert_eq!((tank.x, tank.y), (8, 5));
        }
    }

    #[test]
    fn populate_sides_owners_tags_sleep_and_foundations() {
        let map = ini(r#"
[Basic]
Player=Greece
[Greece]
Country=Americans
Allies=France
[Tags]
Alpha=1,Name
[Infantry]
0=Greece,E1,256,2,2,0,Sleep,64,Alpha
1=France,E1,256,3,2,0,Guard,0,None
2=Russians,E1,256,4,2,0,Harmless,0,None
[Structures]
0=Greece,GACNST,256,6,6,0,None,0,0,0,0,0,0,0,0,0,0
1=Russians,GAPOWR,256,10,10,0,None,0,0,0,0,0,0,0,0,0,0
"#);
        let mut cells = HashMap::new();
        for y in 0..16 {
            for x in 0..16 {
                cells.insert((x, y), SURFACE_LAND);
            }
        }
        let mut req = base_req(tiny_rules());
        populate_core(&mut req, &map, 16, 16, land_surface(&cells)).unwrap();

        assert!(req.campaign);
        assert_eq!(req.units.len(), 5);
        let scenario = req.scenario.as_ref().unwrap();
        assert!(scenario.contains_key("Basic"));
        assert!(scenario.contains_key("Tags"));
        assert!(
            !scenario
                .keys()
                .any(|k| k.to_ascii_lowercase().contains("pack"))
        );

        let player_base = req
            .units
            .iter()
            .find(|u| u.side == SIDE_PLAYER && u.kind == KIND_BASE)
            .unwrap();
        assert_eq!(
            req.types
                .get(&player_base.id.to_string())
                .map(String::as_str),
            Some("GACNST")
        );
        assert_eq!(
            req.foundations.get(&player_base.id.to_string()).copied(),
            Some([4, 4])
        );
        assert_eq!(
            req.owners
                .get(&player_base.id.to_string())
                .map(String::as_str),
            Some("Greece")
        );

        let enemy_base = req
            .units
            .iter()
            .find(|u| u.side == SIDE_ENEMY && u.kind == KIND_BASE)
            .unwrap();
        assert_eq!(
            req.foundations.get(&enemy_base.id.to_string()).copied(),
            Some([2, 2])
        );

        let player_inf = req
            .units
            .iter()
            .find(|u| u.side == SIDE_PLAYER && u.kind == KIND_INFANTRY)
            .unwrap();
        assert_eq!(
            req.object_tags
                .get(&player_inf.id.to_string())
                .map(String::as_str),
            Some("Alpha")
        );
        assert!(req.sleeping.contains(&player_inf.id));

        let ally = req.units.iter().find(|u| u.side == SIDE_ALLY).unwrap();
        assert_eq!(
            req.owners.get(&ally.id.to_string()).map(String::as_str),
            Some("France")
        );

        let enemy_inf = req
            .units
            .iter()
            .find(|u| u.side == SIDE_ENEMY && u.kind == KIND_INFANTRY)
            .unwrap();
        assert!(req.sleeping.contains(&enemy_inf.id));
    }

    #[test]
    fn skirmish_imports_neutral_mobiles_without_claiming_a_seat_or_loading_scripts() {
        let map = ini(r#"
[Basic]
Player=Greece
[Tags]
A=0,tag,trigger
[Infantry]
0=Neutral,E1,256,4,2,4,Guard,64,A
1=Neutral,E1,256,4,2,2,Guard,192,None
[Units]
0=Neutral,MTNK,128,3,2,128,Sleep,A,100,-1,0,-1,1,1
1=Special,MTNK,256,3,2,64,Guard,None,0,-1,1,-1,1,1
2=Greece,MTNK,256,5,2,0,Guard,None,0,-1,0,-1,1,1
3=Neutral,E1,256,6,2,0,Guard,None,0,-1,0,-1,1,1
4=Neutral,MTNK,256,7,2,0,Guard,None,0,-1,0,-1,1,1
5=Neutral,MTNK,256,8,2,0,Guard,None,0,-1,0,-1,1,1
[Aircraft]
0=Civilian,ORCA,256,3,2,32,Sleep,None
"#);
        let mut req = base_req(tiny_rules());
        let mut occupied = HashSet::from([(7, 2)]);
        let (facings, order) = populate_layers(
            &mut req,
            &map,
            8,
            8,
            |_, _| SURFACE_LAND,
            &HashMap::from([((3, 2), true)]),
            Placement::Skirmish(&mut occupied),
        )
        .unwrap();
        order.finish(&mut req);
        assert!(!req.campaign && req.scenario.is_none() && req.object_tags.is_empty());
        assert!(req.units.iter().all(|u| u.side == SIDE_NEUTRAL));
        assert_eq!(req.units.len(), 5);
        assert_eq!(occupied, HashSet::from([(7, 2), (3, 2), (4, 2)]));
        let placed = |owner: &str, raw: u8| {
            req.units
                .iter()
                .find(|u| req.owners[&u.id.to_string()] == owner && facings[&u.id] == raw)
                .unwrap()
                .id
        };
        let lower = placed("Neutral", 128);
        let upper = placed("Special", 64);
        let air = placed("Civilian", 32);
        let right = placed("Neutral", 64);
        let left = placed("Neutral", 192);
        assert_eq!(req.map_health[&lower], 128);
        assert_eq!(req.map_veterancy, [(lower, 100)]);
        assert_eq!(req.sleeping, [lower, air]);
        assert_eq!(req.bridge_units, [upper]);
        assert_eq!(req.infantry_spots, [(right, 4), (left, 2)]);
        assert_eq!(
            req.placement_order,
            [
                (lower, 128),
                (upper, 64),
                (air, 32),
                (right, 64),
                (left, 192)
            ]
        );
    }

    #[test]
    fn authored_water_positions_and_upper_lane_are_independent_of_load_order() {
        let lower = "Greece,MTNK,256,2,2,0,Guard,None,0,-1,0,0";
        let upper = "Greece,MTNK,256,2,2,0,Guard,None,0,-1,1,0";
        let cells = HashMap::from([
            ((2, 2), SURFACE_WATER),
            ((3, 2), SURFACE_WATER),
            ((4, 2), SURFACE_LAND),
        ]);
        for (a, b, deck_id) in [(lower, upper, 2), (upper, lower, 1)] {
            let map = ini(&format!(
                "[Basic]\nPlayer=Greece\n[Units]\n0={a}\n1={b}\n\
                 2=Greece,MTNK,256,3,2,0,Guard,None,0,-1,0,0\n"
            ));
            let mut req = base_req(tiny_rules());
            populate_layers(
                &mut req,
                &map,
                8,
                8,
                land_surface(&cells),
                &HashMap::from([((2, 2), true)]),
                Placement::Campaign,
            )
            .unwrap();
            let cells: Vec<_> = req.units.iter().map(|u| (u.x, u.y)).collect();
            assert_eq!(cells, [(2, 2), (2, 2), (3, 2)]);
            assert_eq!(req.bridge_units, [deck_id]);
        }
    }

    #[test]
    fn water_and_fly_respect_surface_and_air_layer() {
        let map = ini(r#"
[Basic]
Player=Greece
[Greece]
Allies=
[Units]
0=Greece,HOVER,256,1,1,0,Guard,None,0,-1,0,0
1=Greece,MTNK,256,2,1,0,Guard,None,0,-1,0,0
[Aircraft]
0=Greece,ORCA,256,2,1,0,Guard,None
"#);
        let mut cells = HashMap::new();
        cells.insert((1, 1), SURFACE_WATER);
        cells.insert((2, 1), SURFACE_LAND);
        cells.insert((3, 1), SURFACE_LAND);
        let mut req = base_req(tiny_rules());
        populate_core(&mut req, &map, 8, 8, land_surface(&cells)).unwrap();

        let hover = req
            .units
            .iter()
            .find(|u| req.types.get(&u.id.to_string()).map(String::as_str) == Some("HOVER"))
            .unwrap();
        assert_eq!((hover.x, hover.y), (1, 1));

        let tank = req
            .units
            .iter()
            .find(|u| req.types.get(&u.id.to_string()).map(String::as_str) == Some("MTNK"))
            .unwrap();
        let orca = req
            .units
            .iter()
            .find(|u| req.types.get(&u.id.to_string()).map(String::as_str) == Some("ORCA"))
            .unwrap();
        // Air layer may share the land cell with the tank.
        assert_eq!((tank.x, tank.y), (2, 1));
        assert_eq!((orca.x, orca.y), (2, 1));
    }

    #[test]
    fn multi_cell_foundation_blocks_overlap() {
        let map = ini(r#"
[Basic]
Player=Greece
[Greece]
Allies=
[Structures]
0=Greece,GACNST,256,2,2,0,None,0,0,0,0,0,0,0,0,0,0
1=Greece,GAPOWR,256,3,3,0,None,0,0,0,0,0,0,0,0,0,0
"#);
        let mut cells = HashMap::new();
        for y in 0..12 {
            for x in 0..12 {
                cells.insert((x, y), SURFACE_LAND);
            }
        }
        let mut req = base_req(tiny_rules());
        populate_core(&mut req, &map, 12, 12, land_surface(&cells)).unwrap();
        assert_eq!(req.units.len(), 2);
        let a = &req.units[0];
        let b = &req.units[1];
        // Second building must not sit inside the 4x4 yard.
        let aw = req.foundations[&a.id.to_string()][0];
        let ah = req.foundations[&a.id.to_string()][1];
        let overlaps = b.x < a.x + aw && b.x + 2 > a.x && b.y < a.y + ah && b.y + 2 > a.y;
        assert!(!overlaps, "power plant overlapped construction yard");
    }

    #[test]
    fn missing_player_is_error() {
        let map = ini("[Basic]\nName=x\n");
        let mut req = base_req(tiny_rules());
        let err = populate_core(&mut req, &map, 4, 4, land_surface(&HashMap::new())).unwrap_err();
        assert!(err.contains("Basic.Player"));
    }

    #[test]
    fn three_authored_spots_share_one_ground_cell_without_displacing_a_vehicle() {
        let map = ini("[Basic]\nPlayer=Greece\n[Greece]\nAllies=\n[Infantry]\n\
            0=Greece,E1,256,3,3,4,Guard,0,None\n\
            1=Greece,E1,256,3,3,3,Guard,0,None\n\
            2=Greece,E1,256,3,3,2,Guard,0,None\n\
            [Units]\n0=Greece,MTNK,256,4,3,32,Guard,None,0,-1,0,0\n");
        let mut req = base_req(tiny_rules());
        populate_core(&mut req, &map, 12, 12, |_, _| SURFACE_LAND).unwrap();
        assert_eq!(req.units.iter().filter(|u| (u.x, u.y) == (3, 3)).count(), 3);
        assert!(
            req.units
                .iter()
                .any(|u| u.kind == KIND_TANK && (u.x, u.y) == (4, 3))
        );
    }

    #[test]
    fn placed_infantry_and_vehicle_facings_keyed_by_final_id() {
        let map = ini(r#"
[Basic]
Player=Greece
[Greece]
Allies=
[Infantry]
0=Greece,E1,256,2,2,0,Guard,64,None,100,-1,0,1,0
1=Greece,E1,256,3,2,0,Guard,200,None
[Units]
0=Greece,MTNK,256,4,2,32,Guard,None,200,-1,0,0
[Structures]
0=Greece,GAPOWR,256,6,6,90,None,0,0,0,0,0,0,0,0,0,0
"#);
        let mut cells = HashMap::new();
        for y in 0..12 {
            for x in 0..12 {
                cells.insert((x, y), SURFACE_LAND);
            }
        }
        let mut req = base_req(tiny_rules());
        let facings = populate_core(&mut req, &map, 12, 12, land_surface(&cells)).unwrap();

        let e1_a = req
            .units
            .iter()
            .find(|u| {
                u.kind == KIND_INFANTRY
                    && req.types.get(&u.id.to_string()).map(String::as_str) == Some("E1")
                    && u.x == 2
            })
            .unwrap();
        let e1_b = req
            .units
            .iter()
            .find(|u| {
                u.kind == KIND_INFANTRY
                    && req.types.get(&u.id.to_string()).map(String::as_str) == Some("E1")
                    && u.x == 3
            })
            .unwrap();
        let tank = req
            .units
            .iter()
            .find(|u| req.types.get(&u.id.to_string()).map(String::as_str) == Some("MTNK"))
            .unwrap();
        let base = req.units.iter().find(|u| u.kind == KIND_BASE).unwrap();

        assert_eq!(facings.get(&e1_a.id).copied(), Some(64));
        assert_eq!(facings.get(&e1_b.id).copied(), Some(200));
        assert_eq!(facings.get(&tank.id).copied(), Some(32));
        // Buildings are placed but never enter the facing map.
        assert!(!facings.contains_key(&base.id));
        assert_eq!(facings.len(), 3);
        assert!(req.map_veterancy.contains(&(e1_a.id, 100)));
        assert!(req.map_veterancy.contains(&(tank.id, 200)));
        assert_eq!(req.map_veterancy.len(), 2);
    }

    #[test]
    fn invalid_rows_do_not_shift_facing_ids() {
        let map = ini(r#"
[Basic]
Player=Greece
[Greece]
Allies=
[Infantry]
0=Greece,E1,256,1,1,0,Guard,40,None
1=Greece,E1,0,2,1,0,Guard,99,None
2=,E1,256,3,1,0,Guard,77,None
3=Greece,E1,256,4,1,0,Guard,120,None
[Units]
0=Greece,MTNK,256,5,1,55,Guard,None,0,-1,0,0
"#);
        let mut cells = HashMap::new();
        for y in 0..8 {
            for x in 0..8 {
                cells.insert((x, y), SURFACE_LAND);
            }
        }
        let mut req = base_req(tiny_rules());
        let facings = populate_core(&mut req, &map, 8, 8, land_surface(&cells)).unwrap();

        // Zero health is valid for a mobile object. The empty owner is skipped.
        assert_eq!(req.units.len(), 4);
        let injured = req.units.iter().find(|u| u.x == 2).unwrap();
        assert_eq!(injured.hp, 1);
        assert_eq!(req.map_health.get(&injured.id), Some(&0));
        assert_eq!(facings.get(&injured.id), Some(&99));
        let first = req
            .units
            .iter()
            .find(|u| u.kind == KIND_INFANTRY && u.x == 1)
            .unwrap();
        let second = req
            .units
            .iter()
            .find(|u| u.kind == KIND_INFANTRY && u.x == 4)
            .unwrap();
        let tank = req
            .units
            .iter()
            .find(|u| req.types.get(&u.id.to_string()).map(String::as_str) == Some("MTNK"))
            .unwrap();
        assert_eq!(facings.get(&first.id).copied(), Some(40));
        assert_eq!(facings.get(&second.id).copied(), Some(120));
        assert_eq!(facings.get(&tank.id).copied(), Some(55));
        assert_eq!(facings.len(), 4);
        assert!(!facings.values().any(|&f| f == 77));
    }

    #[test]
    fn facing_mod_256_preserves_raw_map_byte() {
        assert_eq!(facing_byte(0), 0);
        assert_eq!(facing_byte(255), 255);
        assert_eq!(facing_byte(256), 0);
        assert_eq!(facing_byte(257), 1);
        assert_eq!(facing_byte(-1), 255);
    }
}
