//! Standalone skirmish maps. Standard planes retain every cell they can
//! represent. A versioned, sparse extension carries out-of-plane overlays.
//! All data is materialized, so loading never replays a generator or seed.
use super::{
    MAX_DIM, MAX_INPUT, MAX_PREVIEW_DIM, MAX_PREVIEW_PIXELS, Map, MapSections, OVERLAY_EDGE,
    OVERLAY_PLANE, Overlay, Preview, TILE_RECORD, decode_waypoints, entry_value, parse_map_header,
    parse_selected_sections, section_entries,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

mod pack;

const HEADER: &str = "RERA21";
const EXTRA: &str = "RERA21Overlays";
const VERSION: &str = "1";

type Cell = (i32, i32);
type Starts = BTreeMap<u32, Cell>;

pub(super) fn has_header(sections: &MapSections) -> bool {
    section_entries(sections, HEADER).is_some_and(|rows| entry_value(rows, "Seats").is_some())
}

fn inside(width: usize, height: usize, (x, y): Cell) -> bool {
    if !(1..1000).contains(&x) || !(1..1000).contains(&y) {
        return false;
    }
    let dx = x - y + width as i32 - 1;
    let dy = x + y - width as i32 - 1;
    (0..2 * width as i32 - 1).contains(&dx) && (0..2 * height as i32).contains(&dy)
}

fn in_plane((x, y): Cell) -> bool {
    x < OVERLAY_EDGE as i32 && y < OVERLAY_EDGE as i32
}

fn starts_valid(width: usize, height: usize, starts: &Starts) -> bool {
    let mut occupied = BTreeSet::new();
    (2..=usize::from(u8::MAX)).contains(&starts.len())
        && starts.iter().enumerate().all(|(i, (&id, &cell))| {
            id == i as u32 && inside(width, height, cell) && occupied.insert(cell)
        })
}

fn extra_count(
    sections: &MapSections,
    width: usize,
    height: usize,
    starts: &Starts,
) -> Option<usize> {
    let rows = section_entries(sections, HEADER)?;
    let seats = entry_value(rows, "Seats")?.parse::<usize>().ok()?;
    let extra = entry_value(rows, "ExtraOverlays")?.parse::<usize>().ok()?;
    (entry_value(rows, "Version")? == VERSION
        && seats == starts.len()
        && starts_valid(width, height, starts)
        && extra <= (2 * width - 1) * height)
        .then_some(extra)
}

/// Read the explicit capacity of an exported map. Arbitrary numbered mission
/// waypoints in other files do not create player slots. Session limits still
/// apply at the lobby and at match start.
pub fn exported_seats(data: &[u8]) -> Option<usize> {
    let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    if data.len() > MAX_INPUT || !data.trim_ascii_start().starts_with(b"[RERA21]") {
        return None;
    }
    let sections = parse_selected_sections(data, |section| {
        [HEADER, "Map", "Waypoints"]
            .iter()
            .any(|s| section.eq_ignore_ascii_case(s))
    })
    .ok()?;
    let (width, height, _, _) = parse_map_header(&sections).ok()?;
    let starts = decode_waypoints(section_entries(&sections, "Waypoints")?).ok()?;
    extra_count(&sections, width, height, &starts)?;
    Some(starts.len())
}

pub(super) fn decode_extra_overlays(
    sections: &MapSections,
    width: usize,
    height: usize,
    starts: &Starts,
    overlays: &mut Vec<Overlay>,
) -> Result<(), String> {
    let extras = section_entries(sections, EXTRA);
    if extras.is_none() && !has_header(sections) {
        return Ok(());
    }
    let rows = extras.unwrap_or_default();
    if extra_count(sections, width, height, starts) != Some(rows.len()) {
        return Err("invalid skirmish map metadata or incomplete overlays".into());
    }
    if rows.is_empty() {
        return Ok(());
    }
    for (key, value) in rows {
        let invalid = "invalid extended overlay";
        let cell = key.parse::<i32>().map_err(|_| invalid)?;
        let (rx, ry) = (cell % 1000, cell / 1000);
        let (id, data) = value.split_once(',').ok_or(invalid)?;
        let id = id.parse::<u8>().map_err(|_| invalid)?;
        let data = data.parse::<u8>().map_err(|_| invalid)?;
        if id == u8::MAX || !inside(width, height, (rx, ry)) || in_plane((rx, ry)) {
            return Err(invalid.into());
        }
        overlays.push(Overlay { rx, ry, id, data });
    }
    // Same order as the standard plane traversal, including staggered rows.
    let key = |o: &Overlay| ((o.rx + o.ry - width as i32 - 1) / 2, o.ry - o.rx);
    overlays.sort_unstable_by_key(key);
    if overlays.windows(2).any(|w| key(&w[0]) == key(&w[1])) {
        return Err("duplicate extended overlay".into());
    }
    Ok(())
}

fn valid_text(text: &str) -> bool {
    !text.is_empty()
        && text.trim() == text
        && text.len() <= 1024
        && !text.contains([';', '\\', '"', '\'', '[', ']'])
        && !text.chars().any(char::is_control)
}

fn validate(map: &Map, preview: &Preview, name: &str) -> Result<(), String> {
    let (w, h) = (map.width, map.height);
    if !(1..=MAX_DIM).contains(&w)
        || !(1..=MAX_DIM).contains(&h)
        || w + h > 1000
        || map.tiles.len() != (w * 2 - 1) * h
        || !starts_valid(w, h, &map.waypoints)
        || !map.theater.is_ascii()
        || !valid_text(&map.theater)
        || !valid_text(name)
    {
        return Err("invalid skirmish dimensions, starts or title".into());
    }
    if preview.map_width != w
        || preview.map_height != h
        || preview.local != map.local
        || preview.waypoints != map.waypoints
        || preview.theater != map.theater
        || !(1..=MAX_PREVIEW_DIM).contains(&preview.width)
        || !(1..=MAX_PREVIEW_DIM).contains(&preview.height)
        || preview.width * preview.height > MAX_PREVIEW_PIXELS
        || preview.rgb.len() != preview.width * preview.height * 3
        || preview
            .game_mode
            .as_deref()
            .is_some_and(|s| !s.is_ascii() || !valid_text(s))
    {
        return Err("skirmish preview does not match map".into());
    }
    Ok(())
}

/// Write a fully materialized skirmish using one-based numbered Base64 rows.
/// Start IDs are contiguous, beginning at zero. Terrain entries are owned by
/// the scenario INI, separate from the isometric tile grid.
pub fn encode_skirmish(
    map: &Map,
    preview: &Preview,
    terrain: &[(Cell, String)],
    name: &str,
) -> Result<Vec<u8>, String> {
    encode_populated_map(map, preview, terrain, &NeutralRoster::default(), name)
}

/// Map-authored objects use the same placement order in the editor,
/// in a live skirmish and after a file round trip.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct NeutralRoster {
    pub structures: Vec<(Cell, String)>,
    pub vehicles: Vec<(Cell, String)>,
    pub infantry: Vec<(Cell, String)>,
}

impl NeutralRoster {
    pub fn placements(&self, map: &Map) -> Result<MapSections, String> {
        let mut sections = BTreeMap::new();
        let mut used = BTreeSet::new();
        for (name, items, suffix) in [
            (
                "Structures",
                &self.structures,
                "0,None,0,0,1,0,0,None,None,None,0,0",
            ),
            ("Units", &self.vehicles, "0,Guard,None,0,-1,0,-1,1,0"),
            ("Infantry", &self.infantry, "1,Guard,0,None,0,-1,0,1,0"),
        ] {
            if items.is_empty() {
                continue;
            }
            let mut rows = Vec::with_capacity(items.len());
            for (cell @ (x, y), kind) in items {
                if !inside(map.width, map.height, *cell)
                    || !used.insert(*cell)
                    || !kind.is_ascii()
                    || !valid_text(kind)
                    || kind.contains([',', '='])
                {
                    return Err("invalid neutral placement".into());
                }
                rows.push((
                    rows.len().to_string(),
                    format!("Neutral,{kind},256,{x},{y},{suffix}"),
                ));
            }
            sections.insert(name.to_owned(), rows);
        }
        Ok(sections)
    }
}

pub fn encode_populated_map(
    map: &Map,
    preview: &Preview,
    terrain: &[(Cell, String)],
    occupants: &NeutralRoster,
    name: &str,
) -> Result<Vec<u8>, String> {
    validate(map, preview, name)?;
    let (width, height) = (map.width, map.height);
    let mut ids = vec![u8::MAX; OVERLAY_PLANE];
    let mut values = vec![0; OVERLAY_PLANE];
    let mut extra = BTreeMap::new();
    for o in &map.overlays {
        let cell = (o.rx, o.ry);
        if !inside(width, height, cell) || o.id == u8::MAX {
            return Err("invalid overlay cell or type".into());
        }
        if in_plane(cell) {
            let index = o.ry as usize * OVERLAY_EDGE + o.rx as usize;
            if ids[index] != u8::MAX {
                return Err("duplicate overlay".into());
            }
            ids[index] = o.id;
            values[index] = o.data;
        } else if extra.insert(o.ry * 1000 + o.rx, o).is_some() {
            return Err("duplicate extended overlay".into());
        }
    }
    let [left, top, w, h] = map.local;
    let seats = map.waypoints.len();
    let mut text = format!(
        "[{HEADER}]\r\nVersion={VERSION}\r\nSeats={seats}\r\nExtraOverlays={}\r\n\r\n\
         [Basic]\r\nName={name}\r\nNewINIFormat=4\r\nMultiplayerOnly=1\r\nMinPlayer=2\r\nMaxPlayer={seats}\r\n",
        extra.len(),
    );
    if let Some(mode) = &preview.game_mode {
        write!(text, "GameMode={mode}\r\n").unwrap();
    }
    write!(
        text,
        "\r\n[Map]\r\nTheater={}\r\nSize=0,0,{width},{height}\r\nLocalSize={left},{top},{w},{h}\r\n\r\n[Waypoints]\r\n",
        map.theater,
    ).unwrap();
    for (id, (x, y)) in &map.waypoints {
        write!(text, "{id}={}\r\n", y * 1000 + x).unwrap();
    }
    text.push_str("\r\n[Terrain]\r\n");
    let mut occupied = BTreeSet::new();
    for &(cell @ (x, y), ref kind) in terrain {
        if !inside(width, height, cell)
            || !occupied.insert(cell)
            || !kind.is_ascii()
            || !valid_text(kind)
        {
            return Err("invalid or duplicate terrain".into());
        }
        write!(text, "{}={kind}\r\n", y * 1000 + x).unwrap();
    }
    for (section, entries) in occupants.placements(map)? {
        write!(text, "\r\n[{section}]\r\n").unwrap();
        for (index, value) in entries {
            write!(text, "{index}={value}\r\n").unwrap();
        }
    }
    if !extra.is_empty() {
        write!(text, "\r\n[{EXTRA}]\r\n").unwrap();
        for (index, o) in extra {
            write!(text, "{index}={},{}\r\n", o.id, o.data).unwrap();
        }
    }
    write!(
        text,
        "\r\n[Preview]\r\nSize=0,0,{},{}\r\n",
        preview.width, preview.height
    )
    .unwrap();
    let mut dict = lzokay::compress::Dict::new();
    pack::lzo(&mut text, "PreviewPack", &preview.rgb, &mut dict)?;

    let mut tiles = Vec::with_capacity(map.tiles.len() * TILE_RECORD + 4);
    let stride = 2 * width - 1;
    for (i, t) in map.tiles.iter().enumerate() {
        let dx = (i % stride) as i32;
        let dy = (2 * (i / stride)) as i32 + dx % 2;
        let rx = 1 + (dx + dy) / 2;
        if t.dx != dx || t.dy != dy || t.rx != rx || t.ry != dy + width as i32 + 1 - rx {
            return Err("incorrect skirmish tile grid".into());
        }
        let tile = i16::try_from(t.index).map_err(|_| "tile number out of range")?;
        let sub = u8::try_from(t.sub).map_err(|_| "subtile out of range")?;
        tiles.extend_from_slice(&(t.rx as u16).to_le_bytes());
        tiles.extend_from_slice(&(t.ry as u16).to_le_bytes());
        tiles.extend_from_slice(&i32::from(tile).to_le_bytes());
        tiles.extend_from_slice(&[sub, t.z, 0]);
    }
    tiles.extend_from_slice(&[0; 4]);
    pack::lzo(&mut text, "IsoMapPack5", &tiles, &mut dict)?;
    pack::plane(&mut text, "OverlayPack", &ids);
    pack::plane(&mut text, "OverlayDataPack", &values);
    if text.len() > MAX_INPUT {
        return Err("map export too large".into());
    }
    Ok(text.into_bytes())
}

#[cfg(test)]
mod tests;
