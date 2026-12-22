//! Resolve the skirmish trigger → primary team → task force links at rules load.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    MAX_NAME, MAX_VALUE, SectionIndex, SkirmishMember, Techno, eq_key, map_get_normalized,
    normalize_key, parse_bool, parse_i32_floor,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SkirmishTeam {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) primary_team: String,
    pub(crate) secondary_team: Option<String>,
    pub(crate) owner: String,
    pub(crate) tech_level: i32,
    pub(crate) condition: i32,
    pub(crate) object: Option<String>,
    pub(crate) operand: i32,
    pub(crate) comparator: i32,
    pub(crate) weight_current: i32,
    pub(crate) weight_min: i32,
    pub(crate) weight_max: i32,
    pub(crate) enabled: bool,
    pub(crate) skirmish: bool,
    pub(crate) side_index: i32,
    pub(crate) base_defense: bool,
    /// CSV order is easy, medium, hard.
    pub(crate) difficulties: [bool; 3],
    // TeamType properties are independent of the trigger's house and flags.
    pub(crate) house: String,
    pub(crate) max: i32,
    pub(crate) team_tech_level: i32,
    pub(crate) team_base_defense: bool,
    pub(crate) full: bool,
    pub(crate) recruiter: bool,
    pub(crate) autocreate: bool,
    pub(crate) script: Option<String>,
    pub(crate) task_force: String,
    pub(crate) members: Vec<SkirmishMember>,
}

pub(super) fn load(
    lookup: &SectionIndex<'_>,
    technos: &BTreeMap<String, Techno>,
) -> Vec<SkirmishTeam> {
    let Some(rows) = lookup.get("AITriggerTypes") else {
        return Vec::new();
    };
    // Global skirmish catalogs can omit the entire enable section. A map
    // ignoring global triggers needs explicit opt-ins instead.
    let default_enabled = !lookup
        .value("Basic", "IgnoreGlobalAITriggers")
        .is_some_and(|v| parse_bool(v, false));
    let switches: BTreeMap<_, _> = lookup
        .get("AITriggerTypesEnable")
        .unwrap_or_default()
        .iter()
        .map(|(id, value)| (normalize_key(id), parse_bool(value, false)))
        .collect();
    let mut catalog = Vec::with_capacity(rows.len());
    let mut seen = BTreeSet::new();
    for (key, raw) in rows {
        let Some(id) = reference(key) else { continue };
        let key = normalize_key(id);
        if seen.contains(&key) || raw.len() > MAX_VALUE {
            continue;
        }
        let enabled = switches.get(&key).copied().unwrap_or(default_enabled);
        if let Some(team) = resolve(lookup, technos, id, raw, enabled) {
            seen.insert(key);
            catalog.push(team);
        }
    }
    catalog
}

fn reference(raw: &str) -> Option<&str> {
    let name = raw.trim();
    (!name.is_empty() && name.len() <= MAX_NAME && !eq_key(name, "none") && !eq_key(name, "<none>"))
        .then_some(name)
}

fn resolve(
    lookup: &SectionIndex<'_>,
    technos: &BTreeMap<String, Techno>,
    id: &str,
    raw: &str,
    enabled: bool,
) -> Option<SkirmishTeam> {
    // Empty fields retain their column offsets, including unused column 11.
    let mut fields = [""; 18];
    let mut parts = raw.split(',').map(str::trim);
    for field in &mut fields {
        *field = parts.next()?;
    }
    if parts.next().is_some() {
        return None;
    }
    let primary = reference(fields[1])?;
    let team_value = |key| lookup.value(primary, key);
    let team_flag = |key| team_value(key).is_some_and(|v| parse_bool(v, false));
    let task_force = reference(team_value("TaskForce")?)?;
    let condition = fields[4].parse::<i32>().ok()?;
    let payload = fields[6];
    if payload.len() != 64 || !payload.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    // The first two signed words of the 32-byte condition are little endian.
    let word = |s: &str| {
        Some(i32::from_le_bytes(
            u32::from_str_radix(s, 16).ok()?.to_be_bytes(),
        ))
    };
    let operand = word(&payload[..8])?;
    let comparator = word(&payload[8..16])?;
    if matches!(condition, 0 | 1 | 4 | 7) && !(0..=5).contains(&comparator) {
        return None;
    }
    // The AI tables store integer weights in decimal notation, e.g. 70.000000.
    let weight_current = parse_i32_floor(fields[7])?;
    let weight_min = parse_i32_floor(fields[8])?;
    let weight_max = parse_i32_floor(fields[9])?;
    if weight_min > weight_max {
        return None;
    }
    let members = task_members(lookup, technos, task_force)?;
    Some(SkirmishTeam {
        id: id.to_owned(),
        name: fields[0].to_owned(),
        primary_team: primary.to_owned(),
        secondary_team: reference(fields[14]).map(str::to_owned),
        owner: reference(fields[2]).unwrap_or("<ALL>").to_owned(),
        tech_level: fields[3].parse().ok()?,
        condition,
        object: reference(fields[5]).map(str::to_owned),
        operand,
        comparator,
        weight_current,
        weight_min,
        weight_max,
        enabled,
        skirmish: parse_bool(fields[10], false),
        side_index: fields[12].parse().ok()?,
        base_defense: parse_bool(fields[13], false),
        difficulties: [fields[15], fields[16], fields[17]].map(|v| parse_bool(v, false)),
        house: team_value("House")
            .and_then(reference)
            .unwrap_or_default()
            .to_owned(),
        max: team_value("Max").and_then(parse_i32_floor).unwrap_or(-1),
        team_tech_level: team_value("TechLevel")
            .and_then(parse_i32_floor)
            .unwrap_or(0),
        team_base_defense: team_flag("IsBaseDefense"),
        full: team_flag("Full"),
        recruiter: team_flag("Recruiter"),
        autocreate: team_flag("Autocreate"),
        script: team_value("Script").and_then(reference).map(str::to_owned),
        task_force: task_force.to_owned(),
        members,
    })
}

pub(super) fn task_members(
    lookup: &SectionIndex<'_>,
    technos: &BTreeMap<String, Techno>,
    task_force: &str,
) -> Option<Vec<SkirmishMember>> {
    let mut slots = BTreeMap::new();
    for (key, value) in lookup.get(task_force)? {
        let Ok(slot) = key.trim().parse::<u32>() else {
            continue;
        };
        let (count, name) = value.split_once(',')?;
        let count = count.trim().parse::<i32>().ok()?;
        if count <= 0 {
            continue;
        }
        let Some(type_id) = reference(name) else {
            continue;
        };
        slots.insert(
            slot,
            SkirmishMember {
                slot,
                count: count as u32,
                type_id: type_id.to_owned(),
                index: map_get_normalized(technos, type_id).map(|t| t.index),
            },
        );
    }
    if slots.is_empty() {
        return None;
    }
    Some(slots.into_values().collect())
}

#[cfg(test)]
mod tests {
    use crate::rules::{Rules, Sections};

    fn row(operand: i32, comparator: i32) -> String {
        let payload = format!(
            "{:08x}{:08x}{}",
            operand.swap_bytes(),
            comparator.swap_bytes(),
            "00".repeat(24)
        );
        format!(
            "Patrol,Bravo,North,7,1,Scout,{payload},70.000000,10.000000,500.000000,1,0,2,0,Charlie,1,0,1"
        )
    }

    fn fixture() -> Sections {
        Sections::from([
            ("InfantryTypes".into(), vec![("0".into(), "Scout".into())]),
            ("Scout".into(), vec![("Strength".into(), "80".into())]),
            ("TeamTypes".into(), vec![("0".into(), "BRAVO".into())]),
            (
                "bravo".into(),
                vec![
                    ("TaskForce".into(), "PatrolForce".into()),
                    ("House".into(), "South".into()),
                    ("Script".into(), "PatrolRoute".into()),
                    ("Max".into(), "2".into()),
                    ("TechLevel".into(), "4".into()),
                    ("IsBaseDefense".into(), "yes".into()),
                    ("Recruiter".into(), "yes".into()),
                ],
            ),
            (
                "TaskForces".into(),
                vec![("0".into(), "PatrolForce".into())],
            ),
            (
                "PATROLFORCE".into(),
                vec![
                    ("Group".into(), "-1".into()),
                    ("9".into(), "2,UnknownCar".into()),
                    ("0".into(), "3, SCOUT".into()),
                    ("2".into(), "0,Nobody".into()),
                    ("4".into(), "1,Scout".into()),
                ],
            ),
            (
                "AITriggerTypes".into(),
                vec![("First".into(), row(-513, 3))],
            ),
        ])
    }

    #[test]
    fn resolves_primary_team_and_sparse_force_without_losing_restrictions() {
        let rules = Rules::new(&fixture());
        assert!(rules.has_skirmish_teams);
        assert_eq!(rules.skirmish_teams.len(), 1);
        let team = &rules.skirmish_teams[0];
        assert_eq!(team.id, "First");
        assert_eq!(team.primary_team, "Bravo");
        assert_eq!(team.secondary_team.as_deref(), Some("Charlie"));
        assert_eq!(team.owner, "North");
        assert_eq!(team.house, "South");
        assert_eq!(team.object.as_deref(), Some("Scout"));
        assert_eq!(
            (team.condition, team.operand, team.comparator),
            (1, -513, 3)
        );
        assert_eq!(
            (team.weight_current, team.weight_min, team.weight_max),
            (70, 10, 500)
        );
        assert_eq!(
            (
                team.tech_level,
                team.side_index,
                team.max,
                team.team_tech_level
            ),
            (7, 2, 2, 4)
        );
        assert_eq!(team.difficulties, [true, false, true]);
        assert!(team.enabled && team.skirmish && team.recruiter);
        assert!(!team.base_defense && team.team_base_defense);
        assert_eq!(team.script.as_deref(), Some("PatrolRoute"));
        assert_eq!(team.task_force, "PatrolForce");
        let slots: Vec<_> = team
            .members
            .iter()
            .map(|m| (m.slot, m.count, m.index))
            .collect();
        let scout = Some(rules.get("Scout").unwrap().index);
        assert_eq!(slots, [(0, 3, scout), (4, 1, scout), (9, 2, None)]);
        assert_eq!(team.members[2].type_id, "UnknownCar");
    }

    #[test]
    fn imports_every_trigger_in_source_order_with_map_overrides() {
        let mut input = fixture();
        input.insert(
            "AITriggerTypes".into(),
            (1..=165)
                .rev()
                .map(|i| (format!("Rule{i}"), row(i, 4)))
                .collect(),
        );
        input.insert(
            "AITriggerTypesEnable".into(),
            vec![
                ("rule165".into(), "no".into()),
                ("RULE1".into(), "yes".into()),
            ],
        );
        let rules = Rules::new(&input);
        let teams = &rules.skirmish_teams;
        assert_eq!(teams.len(), 165);
        assert_eq!(teams[0].id, "Rule165");
        assert!(!teams[0].enabled);
        assert!(teams[48].enabled);
        assert_eq!(teams[164].operand, 1);
        input.insert(
            "Basic".into(),
            vec![("IgnoreGlobalAITriggers".into(), "yes".into())],
        );
        let rules = Rules::new(&input);
        let enabled: Vec<_> = rules
            .skirmish_teams
            .iter()
            .filter(|t| t.enabled)
            .map(|t| t.id.as_str())
            .collect();
        assert_eq!(enabled, ["Rule1"]);
    }

    #[test]
    fn absent_empty_and_invalid_catalogs_are_distinct() {
        assert!(!Rules::default().has_skirmish_teams);
        assert!(!Rules::new(&Sections::new()).has_skirmish_teams);
        let mut input = fixture();
        input.insert("AITriggerTypes".into(), Vec::new());
        let empty = Rules::new(&input);
        assert!(empty.has_skirmish_teams && empty.skirmish_teams.is_empty());
        input.insert(
            "AITriggerTypes".into(),
            vec![
                ("Short".into(), "Patrol,Bravo".into()),
                ("BadOp".into(), row(1, 6)),
                ("MissingTeam".into(), row(1, 3).replace("Bravo", "Missing")),
                ("BadWeight".into(), row(1, 3).replace("70.000000", "NaN")),
                ("Valid".into(), row(3, 2).replace("North", "<none>")),
                ("valid".into(), row(4, 2)),
            ],
        );
        let rules = Rules::new(&input);
        assert_eq!(rules.skirmish_teams.len(), 1);
        assert_eq!(rules.skirmish_teams[0].owner, "<ALL>");
        assert_eq!(rules.skirmish_teams[0].operand, 3);
        input.remove("PATROLFORCE");
        let broken = Rules::new(&input);
        assert!(broken.has_skirmish_teams && broken.skirmish_teams.is_empty());
    }
}
