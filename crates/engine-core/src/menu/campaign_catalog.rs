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
/// Managed base imports take the list from the profile's own BATTLE registry.
/// A neighbouring loose INI cannot extend the set of copied scenarios.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn loose_missions(lib: &Library) -> Vec<String> {
    scenarios(&battle_ini(lib, lib.profile().name()))
        .into_iter()
        .filter(|key| key.ends_with(".map") && !key.contains(['/', '\\', ':']) && !lib.has(key))
        .collect()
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

fn authored(ini: &Ini, section: &str, field: &str) -> Option<String> {
    ini.get(section, field)
        .map(str::trim)
        .filter(|v| {
            !v.is_empty() && !v.eq_ignore_ascii_case("<none>") && !v.eq_ignore_ascii_case("none")
        })
        .map(str::to_owned)
}

fn film(ini: &Ini, section: &str, field: &str) -> Option<String> {
    authored(ini, section, field).map(|v| {
        if v.to_ascii_lowercase().ends_with(".bik") {
            v
        } else {
            format!("{v}.bik")
        }
    })
}

fn clip_name(map: &Ini) -> Option<String> {
    ["Intro", "Brief"]
        .into_iter()
        .find_map(|field| film(map, "Basic", field))
}

/// The film that opens a mission.
pub(crate) fn opening_film(lib: &Library, map: &str) -> Option<String> {
    clip_name(&read_ini(lib, map))
}

pub(super) fn clip(lib: &Library, map: &str) -> Option<super::movie::Clip> {
    play(lib, &opening_film(lib, map)?)
}

/// A film the player does not have is skipped.
pub(crate) fn play(lib: &Library, name: &str) -> Option<super::movie::Clip> {
    if !lib.has(name) {
        return None;
    }
    match super::movie::Clip::open(lib, name) {
        Ok(clip) => Some(clip),
        Err(e) => {
            eprintln!("Campaign video: {e}");
            None
        }
    }
}

/// One of the two verdicts on the score page, as string table keys.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Verdict {
    pub title: String,
    pub message: String,
}

/// How a scenario file wants its mission to close.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Closing {
    pub won: Option<String>,
    pub lost: Option<String>,
    pub scored: Option<String>,
    pub departing: Option<String>,
    pub skip_score: bool,
    /// The mission stands alone. Nothing follows it.
    pub once: bool,
    /// The campaign ends here.
    pub finale: bool,
    pub skip_map: bool,
    pub next: [Option<String>; 2],
    /// Seconds by difficulty.
    pub par: [u32; 3],
    pub within_par: Verdict,
    pub over_par: Verdict,
}

impl Closing {
    pub(crate) fn load(lib: &Library, map: &str) -> Self {
        Self::from_ini(&read_ini(lib, map))
    }

    fn from_ini(map: &Ini) -> Self {
        let flag = |field| map.get("Basic", field).is_some_and(is_truthy);
        let verdict = |kind| Verdict {
            title: authored(map, "Ranking", &format!("{kind}ParTitle")).unwrap_or_default(),
            message: authored(map, "Ranking", &format!("{kind}ParMessage")).unwrap_or_default(),
        };
        Self {
            won: film(map, "Basic", "Win"),
            lost: film(map, "Basic", "Lose"),
            scored: film(map, "Basic", "PostScore"),
            departing: film(map, "Basic", "PreMapSelect"),
            skip_score: flag("SkipScore"),
            once: flag("OneTimeOnly"),
            finale: flag("EndOfGame"),
            skip_map: flag("SkipMapSelect"),
            next: ["NextScenario", "AltNextScenario"].map(|field| authored(map, "Basic", field)),
            par: ["Easy", "Medium", "Hard"].map(|level| {
                map.get("Ranking", &format!("ParTime{level}"))
                    .and_then(clock_seconds)
                    .unwrap_or(60)
            }),
            within_par: verdict("Under"),
            over_par: verdict("Over"),
        }
    }

    /// The scenario after `map`, for a campaign of `side`. A scenario may name
    /// it outright, and its second global variable selects the alternative.
    /// Otherwise the side's progression file does.
    pub(crate) fn next_mission(
        &self,
        lib: &Library,
        profile: &str,
        side: u8,
        map: &str,
        globals: u64,
    ) -> Option<String> {
        if self.skip_map {
            return normalize_logical_path(self.next[(globals >> 1 & 1) as usize].as_deref()?);
        }
        let file = if profile == "yuri" {
            "mapselmd.ini"
        } else {
            "mapsel.ini"
        };
        following(&read_ini(lib, file), side, map)
    }
}

/// `HH:MM:SS`, or fewer fields from the right.
fn clock_seconds(text: &str) -> Option<u32> {
    text.trim().split(':').try_fold(0_u32, |total, part| {
        total
            .checked_mul(60)?
            .checked_add(part.trim().parse().ok()?)
    })
}

/// A side lists its stages in order. The current one is known by its scenario,
/// and its first numbered entry names the stage that follows.
fn following(progress: &Ini, side: u8, map: &str) -> Option<String> {
    let numbered = |section: &str| {
        let mut rows: Vec<(u32, &str)> = progress
            .section(section)
            .into_iter()
            .flatten()
            .filter_map(|(key, value)| Some((key.trim().parse().ok()?, value.trim())))
            .filter(|(_, value)| !value.is_empty())
            .collect();
        rows.sort_by_key(|(order, _)| *order);
        rows
    };
    let here = normalize_logical_path(map)?;
    let scenario = |stage: &str| progress.get(stage, "Scenario").map(str::trim);
    let stages = numbered(["GDI", "Nod", "ThirdSide"].get(usize::from(side))?);
    let (_, current) = stages.iter().find(|(_, stage)| {
        scenario(stage)
            .and_then(normalize_logical_path)
            .is_some_and(|name| matches_registration(&here, &name))
    })?;
    let (_, next) = *numbered(current).first()?;
    scenario(next).and_then(normalize_logical_path)
}

/// The film that closes the campaign this mission belongs to.
pub(crate) fn final_film(lib: &Library, profile: &str, side: u8) -> Option<String> {
    let battle = battle_ini(lib, profile);
    film(
        &battle,
        ["ALL1", "SOV1"].get(usize::from(side))?,
        "FinalMovie",
    )
}

#[test]
fn closing_fields_read_films_flags_and_the_ranking() {
    let read = |s: &[u8]| Closing::from_ini(&Ini::parse(s).unwrap());
    let plain = read(b"[Basic]\nWin=<none>\nPostScore=<none>\nEndOfGame=no");
    assert_eq!(
        plain,
        Closing {
            par: [60; 3],
            ..Closing::default()
        }
    );
    let last = read(
        b"[Basic]\nWin=W1\nLose=L1.BIK\nPostScore=P1\nPreMapSelect=M1\nEndOfGame=yes\nSkipScore=yes\nOneTimeOnly=1\n\
          [Ranking]\nParTimeEasy=01:00:05\nParTimeMedium=20:00\nParTimeHard=x\n\
          UnderParTitle=GUI:A\nUnderParMessage=GUI:B\nOverParTitle=GUI:C\nOverParMessage=GUI:D",
    );
    let films = [&last.won, &last.lost, &last.scored, &last.departing].map(|f| f.as_deref());
    assert_eq!(
        films,
        [
            Some("W1.bik"),
            Some("L1.BIK"),
            Some("P1.bik"),
            Some("M1.bik")
        ]
    );
    assert!(last.finale && last.skip_score && last.once);
    assert_eq!(last.par, [3605, 1200, 60]);
    assert_eq!(
        last.within_par,
        Verdict {
            title: "GUI:A".into(),
            message: "GUI:B".into()
        }
    );
    assert_eq!(
        last.over_par,
        Verdict {
            title: "GUI:C".into(),
            message: "GUI:D".into()
        }
    );
}

#[test]
fn the_progression_file_orders_each_side_on_its_own() {
    let ini = Ini::parse(
        b"[GDI]\nAnims=x\n1=T1\n2=A1\n3=A2\n[Nod]\n1=S1\n[Spare]\nScenario=spare.map\n9=A1\n\
          [T1]\nScenario=trn.MAP\n1=A1\n[A1]\nScenario=ALL01.MAP\nDescription=768\n3=S1\n2=A2\n\
          [A2]\nScenario=All02.map\n[S1]\nScenario=sov01.MAP\n1=Gone\n",
    )
    .unwrap();
    let next = |side, map| following(&ini, side, map);
    assert_eq!(next(0, "trn.map").as_deref(), Some("all01.map"));
    // The lowest number wins, whatever the order in the file.
    assert_eq!(next(0, "all01.map").as_deref(), Some("all02.map"));
    assert_eq!(next(0, "campaign/ALL01.map").as_deref(), Some("all02.map"));
    // The last stage, a stage without a section, another side's and an unlisted map.
    assert_eq!(next(0, "all02.map"), None);
    assert_eq!(next(1, "sov01.map"), None);
    assert_eq!(next(1, "all01.map"), None);
    assert_eq!(next(0, "spare.map"), None);
    assert_eq!(next(7, "all01.map"), None);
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
