//! Neutral buildings a generated town may use, taken from the mounted rules
//! and art. The result follows `[BuildingTypes]`, so a seeded pick from it is
//! repeatable for the same game files.
use super::{Library, Sections};
use crate::scenario::{
    find_section_key, index_art_sections, resolve_art_section_name, section_field, sites::flag_yes,
};
use rera21_match::rules::{map_structure, parse_foundation_size};
use std::collections::HashSet;

/// Building type with its foundation width (map x) and height (map y).
/// Empty when the mounted files offer nothing suitable.
pub(super) fn district_catalog(
    lib: &Library,
    art: &Sections,
    rules: &Sections,
    snow: bool,
    tech: bool,
) -> Vec<(String, usize, usize)> {
    housing_candidates(rules, art, snow, tech, |file| lib.sprite_header(file))
}

fn housing_candidates(
    rules: &Sections,
    art: &Sections,
    snow: bool,
    tech: bool,
    header: impl Fn(&str) -> Option<([u8; 8], usize)>,
) -> Vec<(String, usize, usize)> {
    let Some(types) = find_section_key(rules, "BuildingTypes").and_then(|key| rules.get(key))
    else {
        return Vec::new();
    };
    // The game's own list of capturable map objectives. It leaves out the
    // campaign hospital, which duplicates the skirmish one.
    let neutral = section_field(Some(rules), "AI", "NeutralTechBuildings").unwrap_or("");
    let listed = |id: &str| {
        !tech
            || neutral
                .split(',')
                .any(|name| name.trim().eq_ignore_ascii_case(id))
    };
    let index = index_art_sections(art);
    let mut seen = HashSet::new();
    types
        .iter()
        .filter_map(|(_, id)| {
            let id = id.trim();
            if !listed(id)
                || !seen.insert(id.to_ascii_uppercase())
                || !accepts_site_role(rules, id, tech)
            {
                return None;
            }
            let redirect = section_field(Some(rules), id, "Image");
            let section = resolve_art_section_name(&index, id, redirect)?;
            let image = section_field(Some(art), &section, "Image");
            let stem = [image, redirect]
                .into_iter()
                .flatten()
                .map(str::trim)
                .find(|s| !s.is_empty() && !s.eq_ignore_ascii_case("none"))
                .unwrap_or(&section);
            let sprite = sprite_files(stem, snow)
                .iter()
                .find_map(|file| header(file))?;
            if !drawable(sprite) {
                return None;
            }
            // Same precedence as the match loader: a valid rules value wins.
            let (w, h) = [
                section_field(Some(rules), id, "Foundation"),
                section_field(Some(art), &section, "Foundation"),
            ]
            .into_iter()
            .flatten()
            .find_map(parse_foundation_size)?;
            // Reserve compact residential parcels along streets. Free-standing
            // objectives have a wider plot and need access on all four sides.
            let fits = |side| (1..=if tech { 6 } else { 4 }).contains(&side);
            (fits(w) && fits(h)).then(|| (id.to_owned(), w as usize, h as usize))
        })
        .collect()
}

/// Unowned, unbuildable and on dry land, with the one interaction asked for.
fn accepts_site_role(rules: &Sections, id: &str, tech: bool) -> bool {
    let field = |key| section_field(Some(rules), id, key).map_or("", str::trim);
    let yes = |key| flag_yes(field(key));
    let scenery = match field("TechLevel") {
        "" => true,
        level => level.parse::<i32>().is_ok_and(|n| n < 0),
    };
    if !scenery
        || !map_structure(rules, id)
        || !field("Owner").is_empty()
        || yes("WaterBound")
        || yes("BridgeRepairHut")
    {
        return false;
    }
    if tech {
        yes("Capturable") && yes("NeedsEngineer") && !yes("CanBeOccupied")
    } else {
        yes("CanBeOccupied")
            && !yes("NeedsEngineer")
            && field("MaxNumberOccupants")
                .parse::<u8>()
                .is_ok_and(|n| n > 0)
    }
}

/// Body sprites fit for this theater, best first. The renderer would also fall
/// back to the unchanged name, but for civilian types that is the snow sheet:
/// accepting it would put white roofs on a green map.
fn sprite_files(stem: &str, snow: bool) -> Vec<String> {
    let stem = stem.to_ascii_lowercase();
    match stem.as_bytes() {
        [
            b'g' | b'n' | b'c' | b'y',
            b'a' | b't' | b'u' | b'd' | b'l' | b'n',
            _,
            ..,
        ] => {
            let theater = if snow { 'a' } else { 't' };
            [theater, 'g']
                .iter()
                .map(|letter| format!("{}{letter}{}.shp", &stem[..1], &stem[2..]))
                .collect()
        }
        _ => vec![format!("{stem}.shp")],
    }
}

/// A sheet with a canvas and a complete frame table.
fn drawable((head, len): ([u8; 8], usize)) -> bool {
    let word = |at: usize| usize::from(u16::from_le_bytes([head[at], head[at + 1]]));
    let frames = word(6);
    word(0) == 0 && word(2) > 0 && word(4) > 0 && frames > 0 && len >= 8 + 24 * frames
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenario::{ini_to_sections, load_rules_sections};
    use rera21_assets::ini::Ini;

    const HOME: &str = "TechLevel=-1\nStrength=400\nCanBeOccupied=yes\nMaxNumberOccupants=5\n";
    const TECH: &str = "TechLevel=-1\nStrength=800\nCapturable=yes\nNeedsEngineer=yes\n";

    fn sections(text: &str) -> Sections {
        ini_to_sections(&Ini::parse(text.as_bytes()).unwrap())
    }

    fn rules(types: &[(&str, &str)]) -> Sections {
        let mut text = String::from("[AI]\nNeutralTechBuildings=CAAIRP, caoild\n[BuildingTypes]\n");
        for (i, (id, _)) in types.iter().enumerate() {
            text.push_str(&format!("{i}={id}\n"));
        }
        for (id, fields) in types {
            text.push_str(&format!("[{id}]\n{fields}"));
        }
        sections(&text)
    }

    fn art(types: &[(&str, &str)]) -> Sections {
        let text: String = types
            .iter()
            .map(|(id, size)| format!("[{id}]\nNewTheater=yes\nFoundation={size}\n"))
            .collect();
        sections(&text)
    }

    fn sheet(frames: u8) -> ([u8; 8], usize) {
        (
            [0, 0, 60, 0, 48, 0, frames, 0],
            8 + 24 * usize::from(frames),
        )
    }

    fn names(found: &[(String, usize, usize)]) -> Vec<&str> {
        found.iter().map(|(id, _, _)| id.as_str()).collect()
    }

    #[test]
    fn homes_and_tech_are_separate_and_keep_registry_order() {
        let rules = rules(&[
            ("CAOILD", TECH),
            ("CAHSE07", HOME),
            ("CAPRS03", HOME), // Louvre
            ("CALAB", "Strength=500\nNeedsEngineer=yes\n"),
            ("CAHOSP", TECH), // campaign copy, absent from the AI list
            ("CAEUR1", HOME),
            ("CAAIRP", TECH),
            ("CAHSE01", HOME),
            ("cahse07", HOME),
        ]);
        let art = art(&[
            ("CAOILD", "2x2"),
            ("CAHSE07", "2x3"),
            ("CAPRS03", "6x4"),
            ("CALAB", "3x4"),
            ("CAHOSP", "6x4"),
            ("CAEUR1", "2x2"),
            ("CAAIRP", "3X3"),
            ("CAHSE01", "3x2"),
        ]);
        for snow in [false, true] {
            let pick = |tech| housing_candidates(&rules, &art, snow, tech, |_| Some(sheet(8)));
            assert_eq!(
                pick(false),
                [
                    ("CAHSE07".to_owned(), 2, 3),
                    ("CAEUR1".to_owned(), 2, 2),
                    ("CAHSE01".to_owned(), 3, 2),
                ]
            );
            assert_eq!(
                pick(true),
                [("CAOILD".to_owned(), 2, 2), ("CAAIRP".to_owned(), 3, 3)]
            );
            assert_eq!(pick(false), pick(false));
        }
    }

    #[test]
    fn rules_that_change_the_role_of_a_type_remove_it() {
        let sizes = art(&[("CAHSE01", "3x2"), ("CAOILD", "2x2")]);
        let count = |id, base: &str, extra: &str, tech| {
            // The last value of a repeated key wins.
            let fields = format!("{base}{extra}");
            let rules = rules(&[(id, fields.as_str())]);
            housing_candidates(&rules, &sizes, false, tech, |_| Some(sheet(8))).len()
        };
        assert_eq!(count("CAHSE01", HOME, "", false), 1);
        for extra in [
            "TechLevel=2\n",
            "TechLevel=none\n",
            "Owner=Americans\n",
            "Strength=0\n",
            "InvisibleInGame=yes\n",
            "Wall=yes\n",
            "WaterBound=yes\n",
            "BridgeRepairHut=yes\n",
            "CanBeOccupied=no\n",
            "MaxNumberOccupants=0\n",
            "MaxNumberOccupants=256\n",
            "NeedsEngineer=yes\n",
            "Foundation=7x2\n",
        ] {
            assert_eq!(count("CAHSE01", HOME, extra, false), 0, "{extra}");
        }
        assert_eq!(count("CAOILD", TECH, "", true), 1);
        for extra in [
            "Capturable=no\n",
            "NeedsEngineer=no\n",
            "CanBeOccupied=yes\n",
            "Owner=Russians\n",
        ] {
            assert_eq!(count("CAOILD", TECH, extra, true), 0, "{extra}");
        }
    }

    #[test]
    fn only_art_for_the_requested_theater_counts() {
        let rules = rules(&[("CAHSE01", HOME), ("CAHSE02", HOME), ("CAHSE03", HOME)]);
        let art = art(&[("CAHSE01", "3x2"), ("CAHSE02", "3x2"), ("CAHSE03", "3x4")]);
        let pick = |snow| {
            housing_candidates(&rules, &art, snow, false, |file| {
                ["cahse01.shp", "cthse02.shp", "cghse03.shp"]
                    .contains(&file)
                    .then(|| sheet(6))
            })
        };
        assert_eq!(names(&pick(false)), ["CAHSE02", "CAHSE03"]);
        assert_eq!(names(&pick(true)), ["CAHSE01", "CAHSE03"]);
    }

    #[test]
    fn missing_or_broken_art_is_skipped() {
        let rules = rules(&[("CAHSE01", HOME)]);
        let sized = art(&[("CAHSE01", "3x2")]);
        let pick =
            |art: &Sections, head| housing_candidates(&rules, art, false, false, |_| head).len();
        assert_eq!(pick(&sized, Some(sheet(8))), 1);
        assert_eq!(pick(&sized, None), 0);
        assert_eq!(pick(&sized, Some(sheet(0))), 0);
        assert_eq!(pick(&sized, Some((sheet(8).0, 100))), 0);
        assert_eq!(pick(&Sections::new(), Some(sheet(8))), 0);
        assert_eq!(pick(&art(&[("CAHSE01", "wide")]), Some(sheet(8))), 0);
        let empty = Sections::new();
        assert!(housing_candidates(&empty, &sized, false, false, |_| Some(sheet(8))).is_empty());
    }

    #[test]
    fn image_redirect_and_rules_foundation_match_the_loader() {
        let redirected = format!("{TECH}Image=CAPORT\n");
        let resized = format!("{TECH}Foundation=1x2\n");
        let rules = rules(&[
            ("CAAIRP", redirected.as_str()),
            ("CAOILD", resized.as_str()),
        ]);
        let art = art(&[("CAPORT", "4x3"), ("CAAIRP", "1x1"), ("CAOILD", "2x2")]);
        let found = housing_candidates(&rules, &art, false, true, |file| {
            ["ctport.shp", "ctoild.shp"]
                .contains(&file)
                .then(|| sheet(8))
        });
        assert_eq!(
            found,
            [("CAAIRP".to_owned(), 4, 3), ("CAOILD".to_owned(), 1, 2)]
        );
    }

    #[test]
    #[ignore = "requires both stock games in RERA21_GAME_DIR"]
    fn mounted_games_supply_civic_art_in_both_theaters() {
        let root = std::path::PathBuf::from(std::env::var_os("RERA21_GAME_DIR").unwrap());
        for profile in ["ra2", "yuri"] {
            let mut lib = Library::open(std::slice::from_ref(&root), profile).unwrap();
            let rules = load_rules_sections(&lib, profile).unwrap();
            for snow in [false, true] {
                let art = crate::scenario::load_art_sections_optional(&lib, profile).unwrap();
                let pick = |lib: &Library, tech| district_catalog(lib, &art, &rules, snow, tech);
                let before = (pick(&lib, false), pick(&lib, true));
                assert!(!before.0.is_empty(), "{profile} snow={snow}");
                assert!(!before.1.is_empty(), "{profile} snow={snow}");
                // A theater left over from the previous match must not matter.
                for theater in ["SNOW", "TEMPERATE"] {
                    lib.select_theater(theater).unwrap();
                    assert_eq!(before, (pick(&lib, false), pick(&lib, true)));
                }
            }
        }
    }
}
