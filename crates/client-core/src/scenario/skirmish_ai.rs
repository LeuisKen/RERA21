//! Load the skirmish recruitment graph without importing map triggers or game rules.

use super::{Ini, Library, Sections, merge_section_entries, merge_type_list_entries};
use std::collections::{HashSet, VecDeque};

const TRIGGERS: &str = "AITriggerTypes";
const SWITCHES: &str = "AITriggerTypesEnable";
const TEAM: usize = 0;
const FORCE: usize = 1;
const SCRIPT: usize = 2;
const LISTS: [&str; 3] = ["TeamTypes", "TaskForces", "ScriptTypes"];
type Rows = Vec<(String, String)>;

pub(super) fn attach(lib: &Library, profile: &str, map: &Ini, rules: &mut Sections) {
    let ai = catalog(profile, |name| lib.read(name).ok());
    import(&ai, map, rules);
}

fn catalog(profile: &str, mut read: impl FnMut(&str) -> Option<Vec<u8>>) -> Ini {
    let names = if profile == "ra2" {
        ["ai.ini", "aimd.ini"]
    } else {
        ["aimd.ini", "ai.ini"]
    };
    for name in names {
        let Some(ini) = read(name).and_then(|bytes| Ini::parse(&bytes).ok()) else {
            continue;
        };
        if ini.section(TRIGGERS).is_some() || LISTS.iter().any(|name| ini.section(name).is_some()) {
            return ini;
        }
    }
    Ini::default()
}

fn merged(ai: &Ini, map: &Ini, name: &str) -> Rows {
    let mut rows = ai.section(name).unwrap_or_default().to_vec();
    if let Some(overrides) = map.section(name) {
        merge_section_entries(name, &mut rows, overrides);
    }
    rows
}

struct Directory {
    rows: Rows,
    reached: HashSet<String>,
    direct: Rows,
    indexed: bool,
}

impl Directory {
    fn new(ai: &Ini, map: &Ini, name: &str) -> Self {
        let mut rows = ai.section(name).unwrap_or_default().to_vec();
        if let Some(local) = map.section(name) {
            // Numeric list keys can be reused by a map to add different ids.
            merge_type_list_entries(&mut rows, local);
        }
        Self {
            rows,
            reached: HashSet::new(),
            direct: vec![],
            indexed: false,
        }
    }

    fn export(mut self) -> Rows {
        // Numeric script actions address list positions. Preserve directory
        // positions in that case, but only import bodies of reachable entries.
        if !self.indexed {
            self.rows
                .retain(|(_, id)| self.reached.contains(&id.trim().to_ascii_lowercase()));
        }
        merge_type_list_entries(&mut self.rows, &self.direct);
        self.rows
    }
}

fn import(ai: &Ini, map: &Ini, rules: &mut Sections) {
    let local = map.section(TRIGGERS);
    let ignore_global = map.get("Basic", "IgnoreGlobalAITriggers").is_some_and(|v| {
        matches!(
            v.trim().as_bytes().first().copied(),
            Some(b'1' | b't' | b'T' | b'y' | b'Y')
        )
    });
    if !ignore_global && local.is_none() && ai.section(TRIGGERS).is_none() {
        return;
    }

    // Trigger keys are ids. A map replacement keeps the existing slot, while
    // a newly added trigger follows all the original rows.
    let mut triggers = merged(ai, map, TRIGGERS);
    if ignore_global {
        let ids: HashSet<_> = local
            .unwrap_or_default()
            .iter()
            .map(|(id, _)| id.to_ascii_lowercase())
            .collect();
        triggers.retain(|(id, _)| ids.contains(&id.to_ascii_lowercase()));
    }
    let mut switches = merged(ai, map, SWITCHES);
    if !switches.is_empty() {
        let ids: HashSet<_> = triggers
            .iter()
            .map(|(id, _)| id.to_ascii_lowercase())
            .collect();
        switches.retain(|(id, _)| ids.contains(&id.to_ascii_lowercase()));
    }

    let mut queue = VecDeque::new();
    for (_, csv) in &triggers {
        // Primary and optional secondary teams are separate references.
        for (i, id) in csv.split(',').enumerate().take(15) {
            if i == 1 || i == 14 {
                queue.push_back((TEAM, id.trim().to_owned()));
            }
        }
    }
    // Empty explicit tables also carry meaning when a map excludes global AI.
    rules.insert(TRIGGERS.into(), triggers);
    if !switches.is_empty() {
        rules.insert(SWITCHES.into(), switches);
    }

    let mut dirs = LISTS.map(|name| Directory::new(ai, map, name));
    let mut reserved: HashSet<_> = rules.keys().map(|key| key.to_ascii_lowercase()).collect();
    reserved.extend(LISTS.map(|name| name.to_ascii_lowercase()));
    while let Some((kind, id)) = queue.pop_front() {
        let key = id.to_ascii_lowercase();
        if matches!(key.as_str(), "" | "none" | "<none>") || !reserved.insert(key.clone()) {
            continue;
        }
        let rows = merged(ai, map, &id);
        if kind == TEAM {
            let mut linked = false;
            for (field, child) in &rows {
                let child_kind = if field.eq_ignore_ascii_case("TaskForce") {
                    FORCE
                } else if field.eq_ignore_ascii_case("Script") {
                    SCRIPT
                } else {
                    continue;
                };
                linked = true;
                queue.push_back((child_kind, child.trim().to_owned()));
            }
            if !linked {
                continue;
            }
        } else {
            let mut numbered = false;
            for (slot, row) in &rows {
                if slot.parse::<usize>().is_err() {
                    continue;
                }
                let Some((first, second)) = row.split_once(',') else {
                    continue;
                };
                numbered = true;
                if kind != SCRIPT {
                    continue;
                }
                let target = match first.trim() {
                    "17" => SCRIPT,
                    "18" => TEAM,
                    _ => continue,
                };
                if let Ok(index) = second.trim().parse::<usize>() {
                    dirs[target].indexed = true;
                    if let Some((_, name)) = dirs[target].rows.get(index) {
                        queue.push_back((target, name.trim().to_owned()));
                    }
                }
            }
            if !numbered {
                continue;
            }
        }
        dirs[kind].reached.insert(key);
        // Some maps supply definitions by id without a numbered list row.
        dirs[kind].direct.push((String::new(), id.clone()));
        rules.insert(id, rows);
    }
    for (name, dir) in LISTS.into_iter().zip(dirs) {
        let rows = dir.export();
        if !rows.is_empty() {
            rules.insert(name.into(), rows);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(team: &str, second: &str) -> String {
        format!(
            "test,{team},<all>,1,-1,<none>,{},70,10,90,1,0,1,0,{second},1,1,1",
            "0".repeat(64)
        )
    }

    fn parse(text: &str) -> Ini {
        Ini::parse(text.as_bytes()).unwrap()
    }

    #[test]
    fn skirmish_catalog_prefers_the_active_profile_and_supports_map_only_games() {
        let read = |name: &str| Some(format!("[AITriggerTypes]\nsource={name}\n").into_bytes());
        assert_eq!(catalog("ra2", read).get(TRIGGERS, "source"), Some("ai.ini"));
        assert_eq!(
            catalog("yuri", read).get(TRIGGERS, "source"),
            Some("aimd.ini")
        );
        let fallback = catalog("yuri", |name| {
            (name == "ai.ini").then(|| read(name).unwrap())
        });
        assert_eq!(fallback.get(TRIGGERS, "source"), Some("ai.ini"));

        let empty = catalog("ra2", |_| None);
        let mut rules = Sections::new();
        import(&empty, &Ini::default(), &mut rules);
        assert!(rules.is_empty());
        let map = parse(&format!(
            "[AITriggerTypes]\nlocal={}\n[guard]\nTaskForce=patrol\n[patrol]\n0=2,Scout",
            row("guard", "<none>")
        ));
        import(&empty, &map, &mut rules);
        assert_eq!(rules["TeamTypes"][0].1, "guard");
        assert_eq!(rules["TaskForces"][0].1, "patrol");
        assert_eq!(rules["patrol"][0].1, "2,Scout");
    }

    #[test]
    fn skirmish_map_replaces_rows_and_follows_both_teams_without_leaking_other_sections() {
        let ai = parse(&format!(
            "[AITriggerTypes]\nfirst={}\nsecond={}\n\
             [AITriggerTypesEnable]\nfirst=yes\nsecond=no\n\
             [TeamTypes]\n0=old\n1=main\n2=stay\n[old]\nTaskForce=discard\n\
             [main]\nTaskForce=troops\nScript=route\nPriority=2\n\
             [stay]\nTaskForce=troops\n[TaskForces]\n0=troops\n1=discard\n\
             [troops]\n0=2,Scout\n1=1,Medic\n[discard]\n0=7,Unused\n\
             [ScriptTypes]\n0=route\n[route]\n0=3,2\n\
             [General]\nBuildSpeed=900\n[Unused]\nCost=50",
            row("old", "<none>"),
            row("stay", "<none>")
        ));
        let replacement = row("main", "extra");
        let map = parse(&format!(
            "[aitriggertypes]\nFIRST={replacement}\nadded={}\n\
             [AITriggerTypesEnable]\nFIRST=no\nadded=yes\nunknown=yes\n\
             [TeamTypes]\n0=extra\n[EXTRA]\nTaskForce=reserve\nIsBaseDefense=yes\n\
             [MAIN]\npriority=6\n[Troops]\n0=3,Scout\n[reserve]\n0=1,Sentry\n\
             [Tags]\nunused=invalid\n[Actions]\nunrelated=0",
            row("stay", "GENERAL")
        ));
        let mut rules =
            Sections::from([("General".into(), vec![("BuildSpeed".into(), "1".into())])]);
        import(&ai, &map, &mut rules);
        assert_eq!(
            rules[TRIGGERS]
                .iter()
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>(),
            ["first", "second", "added"]
        );
        assert_eq!(rules[TRIGGERS][0].1, replacement);
        assert_eq!(rules[SWITCHES].len(), 3);
        assert_eq!(rules[SWITCHES][0].1, "no");
        assert_eq!(rules[SWITCHES][1].1, "no");
        assert_eq!(rules[SWITCHES][2].1, "yes");
        assert_eq!(rules["TeamTypes"].len(), 3);
        assert_eq!(rules["TaskForces"].len(), 2);
        assert_eq!(rules["main"][2].1, "6");
        assert_eq!(rules["troops"][0].1, "3,Scout");
        assert_eq!(rules["troops"][1].1, "1,Medic");
        assert_eq!(rules["extra"][1].1, "yes");
        assert_eq!(rules["reserve"][0].1, "1,Sentry");
        assert_eq!(rules["route"][0].1, "3,2");
        assert_eq!(rules["General"][0].1, "1");
        for absent in ["old", "discard", "Unused", "Tags", "Actions", "GENERAL"] {
            assert!(!rules.contains_key(absent), "{absent}");
        }
    }

    #[test]
    fn skirmish_ignore_global_keeps_only_map_roots_and_their_dependencies() {
        let ai = parse(&format!(
            "[AITriggerTypes]\na={}\nb={}\n[unit]\nTaskForce=crew\n[crew]\n0=3,Guard",
            row("unit", "<none>"),
            row("unit", "<none>")
        ));
        let mut rules = Sections::new();
        let map = parse("[Basic]\nIgnoreGlobalAITriggers=yes\n[AITriggerTypesEnable]\na=yes");
        import(&ai, &map, &mut rules);
        assert!(rules[TRIGGERS].is_empty());
        assert_eq!(rules.len(), 1);

        let map = parse(&format!(
            "[Basic]\nIgnoreGlobalAITriggers=1\n[AITriggerTypes]\nB={}",
            row("unit", "<none>")
        ));
        import(&ai, &map, &mut rules);
        assert_eq!(rules[TRIGGERS].len(), 1);
        assert_eq!(rules[TRIGGERS][0].0, "b");
        assert_eq!(rules["crew"][0].1, "3,Guard");
    }

    #[test]
    fn skirmish_script_handoffs_keep_indices_and_stop_on_cycles() {
        let map = parse(&format!(
            "[AITriggerTypes]\nstart={}\n[TeamTypes]\n0=a\n1=b\n2=c\n\
             [a]\nScript=unused\n[b]\nScript=begin\n[c]\nScript=begin\nTaskForce=unit\n\
             [ScriptTypes]\n0=unused\n1=begin\n2=next\n[unused]\n0=1,0\n\
             [begin]\n0=17,2\n[next]\n0=18,2\n[unit]\n0=1,Guard",
            row("b", "<none>")
        ));
        let mut rules = Sections::new();
        import(&Ini::default(), &map, &mut rules);
        assert_eq!(rules["ScriptTypes"][2].1, "next");
        assert_eq!(rules["TeamTypes"][2].1, "c");
        assert_eq!(rules["unit"][0].1, "1,Guard");
        assert!(!rules.contains_key("unused") && !rules.contains_key("a"));
    }
}
