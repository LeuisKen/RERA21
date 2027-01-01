//! Shared sheets for upright overlays. Static obstacles use the map frame.
//! A wall's joins and damage determine its current frame during play.
use super::*;

struct Sheet {
    wall: bool,
    anchor: Anchor,
    art: Vec<Option<bridges::Frame>>,
    light: crate::lighting::Mode,
}

#[derive(Default)]
pub(super) struct Sheets(HashMap<u8, Sheet>);

impl Sheets {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn load(
        lib: &Library,
        needed: &[bool; 256],
        names: &HashMap<i32, String>,
        rules: &Ini,
        map: &Ini,
        art_ini: &Ini,
        theater: &TheaterSpec,
        unit_pal: &str,
        palettes: &mut HashMap<String, Palette>,
        frames: &mut Vec<Image>,
    ) -> Self {
        let mut sheets = Self::default();
        for id in u8::MIN..u8::MAX {
            if !needed[usize::from(id)] {
                continue;
            }
            let Some(name) = names.get(&i32::from(id)) else {
                continue;
            };
            let fields = rules_for_placed_type(rules, map, name);
            let wall = flag_yes(lighting::rules_get(&fields, "Wall"));
            let rock = flag_yes(lighting::rules_get(&fields, "IsARock"));
            let rocky_land = lighting::rules_get(&fields, "Land")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("Rock"));
            if !wall && !rock && !rocky_land {
                continue;
            }
            let art = resolve_object_art(art_ini, name, Kind::Overlay, &fields);
            let Some(path) = resolve_shp(lib, &art, theater) else {
                continue;
            };
            let palette = resolve_palette_name(theater, unit_pal, &art, &fields, Kind::Overlay);
            let Some(pal) = cached_palette(lib, &palette, palettes) else {
                continue;
            };
            let art_fields =
                section_map(art_ini, &resolve_art_section_name(art_ini, name, &fields));
            let levels = parse_positive_i32(
                lighting::rules_get(&fields, "DamageLevels")
                    .or_else(|| lighting::rules_get(&art_fields, "DamageLevels")),
            );
            let Ok(bytes) = lib.read(&path) else { continue };
            let Ok(shp) = Shp::parse(&bytes) else {
                continue;
            };
            let count = shp.frame_count();
            let shadow_start = if art.has_shadow
                && if wall {
                    levels.is_some_and(|n| count == 32 * n as usize)
                } else {
                    count.is_multiple_of(2)
                } {
                count / 2
            } else {
                0
            };
            let body_count = count - shadow_start;
            let art_frames = (0..body_count)
                .map(|i| {
                    let frame = shp.frame(i).ok()?;
                    let mut image = raster_frame(&shp, &frame, pal, false);
                    image.cache_upright();
                    let body = frames.len();
                    frames.push(image);
                    let shadow = if shadow_start > 0
                        && let Ok(mask) = shp.frame(i + shadow_start)
                    {
                        frames.push(raster_frame(&shp, &mask, pal, true));
                        frames.len() - 1
                    } else {
                        usize::MAX
                    };
                    Some(bridges::Frame {
                        body,
                        shadow,
                        shadow_start,
                    })
                })
                .collect();
            sheets.0.insert(
                id,
                Sheet {
                    wall,
                    anchor: if wall {
                        Anchor::CELL_OBJECT
                    } else {
                        Anchor::Center(0)
                    },
                    art: art_frames,
                    light: light_mode_for(&art, &fields, Kind::Overlay),
                },
            );
        }
        sheets
    }

    pub(super) fn frame(&self, id: u8, data: u8) -> Option<bridges::Frame> {
        *self.0.get(&id)?.art.get(usize::from(data))?
    }

    pub(super) fn item(
        &self,
        x: i32,
        y: i32,
        id: u8,
        data: u8,
        authored: bool,
    ) -> Option<DrawItem> {
        let sheet = self.0.get(&id)?;
        let frame = (*sheet.art.get(usize::from(data))?)?;
        Some(DrawItem {
            overlay: if !sheet.wall {
                OverlayState::Obstacle(id)
            } else if authored {
                OverlayState::Wall(id)
            } else {
                OverlayState::Cached
            },
            rx: f64::from(x),
            ry: f64::from(y),
            cell_rx: x,
            cell_ry: y,
            depth: depth(x, y),
            shadow_start: frame.shadow_start,
            anchor: sheet.anchor,
            ore: false,
            ore_gone: false,
            ore_sheet: usize::MAX,
            body: frame.body,
            shadow: frame.shadow,
            anims: Vec::new(),
            light: sheet.light,
            deck_elev: 0,
        })
    }
}

pub(super) fn depth(x: i32, y: i32) -> f64 {
    f64::from(x + y) + 0.2
}
