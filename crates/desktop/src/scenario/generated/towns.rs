//! Reserve streets and parcels before planting or grading. Placement uses a
//! separate stream so switching a building catalogue never moves a coastline.
use super::landscape::{Ground, Plan, tiles};
use super::{Cell, Geography, Ini, Library, Random, Sections, civic};
use crate::scenario::{find_section_key, section_field, sites::flag_yes};
use rera21_assets::{ini::TileSet, map::NeutralRoster};

#[derive(Clone, Copy, Default)]
pub(super) enum Street {
    #[default]
    Vacant,
    Plaza,
    Lane(u8, u8),
    End(u8, u8),
    Facility,
}
impl Street {
    pub(super) fn unpaved(self) -> bool {
        matches!(self, Self::Vacant)
    }
    pub(super) fn radar_shade(self) -> Option<[u8; 3]> {
        Some(match self {
            Self::Vacant => return None,
            Self::Plaza => [158, 154, 142],
            Self::Facility => [228, 236, 241],
            _ => [74, 72, 66],
        })
    }
}

#[derive(Default)]
pub(super) struct RoadArt {
    line: usize,
    cap: usize,
    pad: usize,
}
impl RoadArt {
    pub(super) fn for_districts(ini: &Ini, sets: &[TileSet], density: u8) -> Result<Self, String> {
        if density == 0 {
            return Ok(Self::default());
        }
        Ok(Self {
            line: tiles(ini, sets, "PavedRoads", 2)?,
            cap: tiles(ini, sets, "PavedRoadEnds", 4)?,
            pad: tiles(ini, sets, "PaveTile", 1)?,
        })
    }
    pub(super) fn street_piece(&self, s: Street) -> Option<(usize, usize)> {
        Some(match s {
            Street::Lane(i, j) => (self.line + usize::from(i), usize::from(j)),
            Street::End(i, j) => (self.cap + usize::from(i), usize::from(j)),
            Street::Plaza => (self.pad, 0),
            Street::Facility | Street::Vacant => return None,
        })
    }
}

pub(super) struct Block {
    origin: Cell,
    vertical: bool,
    length: i32,
    width: i32,
}
impl Block {
    fn address(&self, u: i32, v: i32) -> Cell {
        let (x, y) = self.origin;
        if self.vertical {
            (x + v, y + u)
        } else {
            (x + u, y + v)
        }
    }
}

impl Plan {
    fn zone_fits(&self, b: &Block) -> bool {
        (-1..=b.width).all(|v| {
            (-1..=b.length).all(|u| {
                let (x, y) = b.address(u, v);
                if !self.visible(x, y) {
                    return false;
                }
                let p = self.cells[self.packed_cell(x, y)];
                !p.protected && p.stages == 0 && p.ground == Ground::Clear
            })
        })
    }

    fn mark_street(&mut self, b: Block) {
        for u in -1..=b.length {
            for v in -1..=b.width {
                let (x, y) = b.address(u, v);
                let i = self.packed_cell(x, y);
                let p = &mut self.cells[i];
                p.protected = true;
                if u < 0 || v < 0 || u == b.length || v == b.width {
                    continue;
                }
                let direction = u8::from(b.vertical);
                p.paving = if b.width == 4 {
                    Street::Facility
                } else if v < 3 {
                    if u == 0 {
                        Street::End(if b.vertical { 1 } else { 2 }, v as u8)
                    } else if u == b.length - 1 {
                        Street::End(if b.vertical { 3 } else { 0 }, v as u8)
                    } else {
                        Street::Lane(direction, v as u8)
                    }
                } else {
                    Street::Plaza
                };
            }
        }
        self.lots.push(b);
    }

    // The mine axis leaves a strip behind the starting base. Plan the
    // landward side before cutting the shoreline so all islands have sites.
    pub(super) fn island_blocks(&mut self, (x, y): Cell, along_y: bool) {
        let at = |u, v| {
            if along_y {
                (x + v, y + u)
            } else {
                (x + u, y + v)
            }
        };
        if self.recipe.towns > 0 {
            let length = if self.recipe.towns == 2 { 9 } else { 6 };
            let block = Block {
                origin: at(-length - 2, -14),
                vertical: along_y,
                length,
                width: 7,
            };
            if self.zone_fits(&block) {
                self.mark_street(block);
            }
        }
        for slot in 0..self.recipe.technology {
            let u = i32::from(slot) * 8;
            let origin = at(u, if along_y { -13 } else { -11 });
            let block = Block {
                origin,
                vertical: false,
                width: 4,
                length: 6,
            };
            if self.zone_fits(&block) {
                self.mark_street(block);
            }
        }
    }

    pub(super) fn reserve_streets(&mut self) {
        let mut rng = Random::from_seed(self.recipe.seed ^ u32::from_le_bytes(*b"city"));
        if self.recipe.geography == Geography::Islands {
            return;
        }
        let n = self.recipe.players;
        for (tech, density) in [(false, self.recipe.towns), (true, self.recipe.technology)] {
            if density == 0 {
                continue;
            }
            let goal = if tech {
                n.div_ceil(2) * usize::from(density)
            } else {
                (self.area() / if density == 2 { 720 } else { 1900 }).max(1)
            };
            let mut made = 0;
            for trial in 0..goal * 80 {
                if made == goal {
                    break;
                }
                let (x, y) = self.sample(&mut rng);
                let vertical = !tech && rng.range_inclusive(0, 1) != 0;
                let (width, length) = if tech {
                    (4, 6)
                } else if trial >= goal * 30 {
                    (6, 7)
                } else if density == 2 {
                    (7, rng.range_i32(12, 18))
                } else {
                    (7, 10)
                };
                let b = Block {
                    origin: (x, y),
                    vertical,
                    length,
                    width,
                };
                if self.zone_fits(&b) {
                    self.mark_street(b);
                    made += 1;
                }
            }
        }
    }

    pub(super) fn populate_districts(
        &self,
        lib: &Library,
        profile: &str,
        rules: &Sections,
    ) -> Result<NeutralRoster, String> {
        let mut roster = NeutralRoster::default();
        if self.lots.is_empty() {
            return Ok(roster);
        }
        let Some(art) = crate::scenario::load_art_sections_optional(lib, profile) else {
            return Ok(roster);
        };
        let catalogue = |tech: bool| {
            if self.lots.iter().any(|b| (b.width == 4) == tech) {
                civic::district_catalog(lib, &art, rules, self.recipe.snow, tech)
            } else {
                vec![]
            }
        };
        let houses = catalogue(false);
        let tech = catalogue(true);
        let mut rng = Random::from_seed(self.recipe.seed ^ u32::from_le_bytes(*b"home"));
        let mut objective = Random::from_seed(self.recipe.seed ^ u32::from_le_bytes(*b"tech"));
        let mut objective_number = 0usize;
        let mut people = Random::from_seed(self.recipe.seed ^ u32::from_le_bytes(*b"walk"));
        let pedestrians = if self.recipe.population {
            passers_by(rules, lib, true)
        } else {
            vec![]
        };
        let cars = if self.recipe.population {
            passers_by(rules, lib, false)
        } else {
            vec![]
        };
        for b in &self.lots {
            let facility = b.width == 4;
            let kinds = if facility { &tech } else { &houses };
            let mut u = if facility { 0 } else { 1 };
            let v = if facility { 0 } else { 3 };
            while u < b.length - 1 && !kinds.is_empty() {
                let start = if facility && self.recipe.geography == Geography::Islands {
                    let choice = (self.recipe.seed as usize % kinds.len()
                        + objective_number % usize::from(self.recipe.technology))
                        % kinds.len();
                    objective_number += 1;
                    choice
                } else {
                    let source = if facility { &mut objective } else { &mut rng };
                    source.range_inclusive(0, kinds.len() as u32 - 1) as usize
                };
                let mut chosen = None;
                for offset in 0..kinds.len() {
                    let (kind, w, h) = &kinds[(start + offset) % kinds.len()];
                    let (a, c) = if b.vertical { (*h, *w) } else { (*w, *h) };
                    if a > 0 && c > 0 && a <= (b.length - u) as usize && c <= (b.width - v) as usize
                    {
                        chosen = Some((kind, a as i32));
                        break;
                    }
                }
                let Some((kind, span)) = chosen else { break };
                roster.structures.push((b.address(u, v), kind.clone()));
                if facility {
                    break;
                }
                u += span + 1;
            }
            if !facility {
                if !pedestrians.is_empty() {
                    let i = people.range_inclusive(0, pedestrians.len() as u32 - 1) as usize;
                    roster
                        .infantry
                        .push((b.address(1, 2), pedestrians[i].into()));
                }
                if !cars.is_empty() {
                    let i = people.range_inclusive(0, cars.len() as u32 - 1) as usize;
                    roster
                        .vehicles
                        .push((b.address(b.length - 2, 0), cars[i].into()));
                }
            }
        }
        Ok(roster)
    }
}

fn passers_by<'a>(rules: &'a Sections, lib: &Library, foot: bool) -> Vec<&'a str> {
    let group = if foot {
        "InfantryTypes"
    } else {
        "VehicleTypes"
    };
    let Some(types) = find_section_key(rules, group).and_then(|k| rules.get(k)) else {
        return vec![];
    };
    types
        .iter()
        .map(|(_, v)| v.trim())
        .filter(|&name| {
            let value = |key| section_field(Some(rules), name, key).unwrap_or("").trim();
            if !flag_yes(value("Insignificant"))
                || value("TechLevel") != "-1"
                || ["Primary", "Secondary", "DeathWeapon"].iter().any(|key| {
                    !matches!(value(key), "" | "<none>") && !value(key).eq_ignore_ascii_case("none")
                })
                || flag_yes(value("Organic")) && !foot
            {
                return false;
            }
            if foot {
                flag_yes(value("Civilian"))
                    && value("Category").eq_ignore_ascii_case("Civilian")
                    && flag_yes(value("Fraidycat"))
            } else {
                let image = match value("Image") {
                    "" => name,
                    s => s,
                };
                value("MovementZone").eq_ignore_ascii_case("Normal")
                    && value("DebrisTypes")
                        .split(',')
                        .any(|s| s.trim().eq_ignore_ascii_case("TIRE"))
                    && lib.has(&format!("{image}.vxl"))
            }
        })
        .collect()
}

#[test]
fn island_concessions_leave_room_for_the_same_facilities_per_start() {
    use super::{RandomMap, SOLO_MAX_SEATS, landscape::Budget};
    for players in [2, 12, SOLO_MAX_SEATS] {
        for seed in [0, 71, 197, u32::MAX] {
            let recipe = RandomMap {
                geography: Geography::Islands,
                towns: 2,
                technology: 2,
                ore: 2,
                water: 2,
                ..RandomMap::new(players, seed)
            };
            let plan = Plan::new(recipe, Budget::STOCK);
            assert_eq!(plan.lots.len(), 3 * players, "{players} {seed}");
        }
    }
}
