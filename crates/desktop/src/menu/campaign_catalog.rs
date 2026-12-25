//! Campaign registrations are separate from the full list of playable scenarios.
use crate::library::{Library, normalize_logical_path};
use rera21_assets::ini::Ini;
use std::collections::{BTreeSet, HashSet};

fn read_ini(lib: &Library, name: &str) -> Ini {
    lib.read(name)
        .ok()
        .and_then(|data| Ini::parse(&data).ok())
        .unwrap_or_default()
}

pub(super) fn mission_ini(lib: &Library, profile: &str) -> Ini {
    read_ini(
        lib,
        if profile == "yuri" {
            "missionmd.ini"
        } else {
            "mission.ini"
        },
    )
}

pub(super) fn openings(lib: &Library, profile: &str) -> [Option<String>; 3] {
    resolve(&battle_ini(lib, profile))
}

pub(super) fn battle_ini(lib: &Library, profile: &str) -> Ini {
    read_ini(
        lib,
        if profile == "yuri" {
            "battlemd.ini"
        } else {
            "battle.ini"
        },
    )
}

// Art slots reference battle identifiers. Renamed scenarios keep their slot,
// and a missing registration must never shift another faction into its place.
fn resolve(battle: &Ini) -> [Option<String>; 3] {
    let rows = parse_battles(battle);
    ["ALL1", "TUT1", "SOV1"].map(|id| {
        rows.iter()
            .find(|row| !row.debug_only && row.id.eq_ignore_ascii_case(id))
            .map(|row| row.scenario.clone())
    })
}

/// Only an unqualified registration can resolve a packaged map by file name.
pub(super) fn matches_registration(path: &str, scenario: &str) -> bool {
    path.eq_ignore_ascii_case(scenario)
        || (!scenario.contains('/')
            && path
                .rsplit('/')
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case(scenario)))
}

pub(super) fn mission_section<'a>(ini: &'a Ini, path: &'a str) -> &'a str {
    if path.contains(['/', '\\']) {
        let fold = |b: u8| {
            if b == b'\\' {
                b'/'
            } else {
                b.to_ascii_lowercase()
            }
        };
        if let Some(section) = ini
            .names()
            .find(|s| s.len() == path.len() && s.bytes().map(fold).eq(path.bytes().map(fold)))
        {
            return section;
        }
        return path.rsplit(['/', '\\']).next().unwrap_or(path);
    }
    path
}

/// The loading scheme is selected by the registration's disc, even for
/// expansions where both campaigns run from the same disc.
pub(super) fn load_scheme(battle: &Ini, map: &str) -> &'static str {
    let path = normalize_logical_path(map).unwrap_or_default();
    let rows = parse_battles(battle);
    let cd = rows
        .iter()
        .find(|r| !path.is_empty() && r.scenario == path)
        .or_else(|| {
            let (_, base) = path.rsplit_once('/')?;
            rows.iter().find(|r| r.scenario == base)
        })
        .and_then(|r| battle.get(&r.id, "CD"))
        .and_then(|s| s.parse::<i32>().ok())
        .unwrap_or_default();
    if cd == 0 { "AlliedLoad" } else { "SovietLoad" }
}
pub(super) fn scenarios(battle: &Ini) -> BTreeSet<String> {
    parse_battles(battle)
        .into_iter()
        .map(|r| r.scenario)
        .collect()
}

struct BattleRow {
    id: String,
    scenario: String,
    debug_only: bool,
}

fn parse_battles(battle: &Ini) -> Vec<BattleRow> {
    let mut keyed: Vec<(u32, String)> = Vec::new();
    if let Some(entries) = battle.section("Battles") {
        for (key, value) in entries {
            let id = value.trim();
            if id.is_empty() {
                continue;
            }
            let order = key.trim().parse::<u32>().unwrap_or(u32::MAX);
            keyed.push((order, id.to_string()));
        }
    }
    keyed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut out = Vec::with_capacity(keyed.len());
    let mut seen_id = HashSet::new();
    for (_, id) in keyed {
        if !seen_id.insert(id.to_ascii_lowercase()) {
            continue;
        }
        let Some(scenario) = battle.get(&id, "Scenario").and_then(normalize_logical_path) else {
            continue;
        };
        let debug_only = battle.get(&id, "DebugOnly").is_some_and(is_truthy);
        out.push(BattleRow {
            id,
            scenario,
            debug_only,
        });
    }
    out
}

fn is_truthy(v: &str) -> bool {
    let t = v.trim();
    t == "1" || t.eq_ignore_ascii_case("yes") || t.eq_ignore_ascii_case("true")
}

#[test]
fn registered_slots_do_not_follow_file_order_or_debug_entries() {
    let battle=Ini::parse(b"[Battles]\n1=sov1\n2=tut1\n3=ALL1\n[sov1]\nScenario=blue.map\n[tut1]\nScenario=demo.map\nDebugOnly=YES\n[ALL1]\nScenario=red.map").unwrap();
    assert_eq!(
        resolve(&battle),
        [Some("red.map".into()), None, Some("blue.map".into())]
    );
}

#[test]
fn disc_controls_the_load_scheme_independently_of_faction() {
    let ini = Ini::parse(
        b"[Battles]\n1=a\n2=b\n[a]\nScenario=custom.map\nCD=2\n[b]\nScenario=B.map\nCD=0",
    )
    .unwrap();
    assert_eq!(load_scheme(&ini, "Campaign/CUSTOM.MAP"), "SovietLoad");
    assert_eq!(load_scheme(&ini, "b.map"), "AlliedLoad");
}

fn clip_name(map: &Ini) -> Option<String> {
    ["Intro", "Brief"]
        .into_iter()
        .filter_map(|field| map.get("Basic", field))
        .map(str::trim)
        .find(|v| {
            !v.is_empty() && !v.eq_ignore_ascii_case("<none>") && !v.eq_ignore_ascii_case("none")
        })
        .map(|v| {
            if v.to_ascii_lowercase().ends_with(".bik") {
                v.into()
            } else {
                format!("{v}.bik")
            }
        })
}

pub(super) fn clip(lib: &Library, map: &str) -> Option<super::movie::Clip> {
    let name = clip_name(&read_ini(lib, map))?;
    if !lib.has(&name) {
        return None;
    }
    match super::movie::Clip::open(lib, &name) {
        Ok(clip) => Some(clip),
        Err(e) => {
            eprintln!("Campaign video: {e}");
            None
        }
    }
}

#[test]
fn briefing_is_available_when_the_intro_is_unset() {
    let name = |s: &[u8]| clip_name(&Ini::parse(s).unwrap());
    assert_eq!(
        name(b"[Basic]\nIntro=<none>\nBrief=test"),
        Some("test.bik".into())
    );
    assert_eq!(
        name(b"[Basic]\nIntro=one.BIK\nBrief=two"),
        Some("one.BIK".into())
    );
    assert_eq!(name(b"[Basic]\nIntro=<none>\nBrief=<none>"), None);
}

#[test]
fn explicit_paths_never_bind_another_package_and_exact_sections_win() {
    let ini=Ini::parse(b"[Battles]\n1=ALL1\n2=SOV1\n[ALL1]\nScenario=one.map\nCD=0\n[SOV1]\nScenario=Campaign\\One.MAP\nCD=1\n[one.map]\nUIName=A\n[Campaign\\One.MAP]\nUIName=B").unwrap();
    let path = resolve(&ini)[2].clone().unwrap();
    assert_eq!(path, "campaign/one.map");
    assert!(!matches_registration("one.map", &path));
    assert!(!matches_registration("extra/one.map", &path));
    assert!(matches_registration("campaign/one.map", &path));
    assert!(matches_registration("campaign/two.map", "two.map"));
    assert_eq!(load_scheme(&ini, &path), "SovietLoad");
    assert_eq!(load_scheme(&ini, "one.map"), "AlliedLoad");
    assert_eq!(ini.get(mission_section(&ini, &path), "UIName"), Some("B"));
    assert_eq!(
        ini.get(mission_section(&ini, "other/one.map"), "UIName"),
        Some("A")
    );
    let invalid = Ini::parse(b"[Battles]\n1=ALL1\n[ALL1]\nScenario=../one.map").unwrap();
    assert_eq!(resolve(&invalid), [None, None, None]);
}
