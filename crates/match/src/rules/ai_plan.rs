//! Compile construction and prerequisite tables once, retaining INI list order.
use super::general::parse_difficulty_triple;
use super::{
    General, PrereqCategory, SectionIndex, Techno, map_get_normalized, parse_bool, parse_i32_floor,
};
use std::collections::BTreeMap;

/// INI mission names are shared by campaign and skirmish recruitment.
pub(crate) const RECRUIT_MISSIONS: [(&str, rera21_sim::battle::RecruitMission); 11] = {
    use rera21_sim::battle::RecruitMission::*;
    [
        ("Sleep", Sleep),
        ("Hunt", Hunt),
        ("Sticky", Sticky),
        ("Area Guard", AreaGuard),
        ("Guard", Guard),
        ("Enter", Enter),
        ("Move", Move),
        ("Attack", Attack),
        ("Unload", Unload),
        ("Harvest", Harvest),
        ("Capture", Capture),
    ]
};

pub(super) const GROUPS: [(&str, &str, &str); 6] = [
    ("POWER", "BuildPower", "PrerequisitePower"),
    ("FACTORY", "BuildWeapons", "PrerequisiteFactory"),
    ("BARRACKS", "BuildBarracks", "PrerequisiteBarracks"),
    ("RADAR", "BuildRadar", "PrerequisiteRadar"),
    ("TECH", "BuildTech", "PrerequisiteTech"),
    ("PROC", "BuildRefinery", "PrerequisiteProc"),
];

#[derive(Clone, Debug)]
enum Requirement {
    Type(u16),
    Group(usize),
    Missing,
}

#[derive(Clone, Debug, Default)]
struct Entry {
    side: Option<u8>,
    defense: [i32; 3],
    /// Computer players may ring a standing one with walls.
    walled: bool,
    extra_border: bool,
    mobile_base: bool,
    base_override: Option<bool>,
    prerequisites: Vec<Requirement>,
}

#[derive(Clone, Debug)]
pub(crate) struct PlanRules {
    entries: Vec<Entry>,
    pub(crate) programs: Programs,
    groups: [Vec<u16>; 6],
    production: [Option<Vec<u16>>; 6],
    pub(crate) ordered: Vec<u16>,
    pub(crate) yards: Vec<u16>,
    pub(crate) defenses: [Vec<u16>; 3],
    pub(crate) uniform_defense: bool,
    pub(crate) prediction_fudge: [i32; 3],
    pub(crate) defense_counts: [[u32; 3]; 3],
    /// Chance in percent that a defense slot becomes a ring of walls instead.
    pub(crate) wall_chance: [u32; 3],
    pub(crate) walls: Vec<u16>,
    pub(crate) extra_refineries: [u32; 3],
    pub(crate) generators: [Option<u16>; 3],
    pub(crate) advanced_power: Option<u16>,
    pub(crate) surplus: i32,
    pub(crate) spacing: i32,
    /// Largest distance in cells from the construction yard to a shipyard.
    pub(crate) dock_reach: i32,
    /// Ticks before a computer player offers a held product again.
    pub(crate) placement_delay: u32,
    /// Offers of a building that mobile units may block before its slot is dropped.
    pub(crate) placement_failures: u32,
}

/// The primary weapon rates the three domains against light, medium and
/// unarmored targets. Truncate output over 40 ticks before applying armor.
fn weapon_defense(t: &Techno, limit: i32) -> [i32; 3] {
    use rera21_sim::battle::{TARGETS_AIR, TARGETS_GROUND};
    let Some(gun) = t.primary.as_ref().filter(|g| g.rof > 0 && g.damage > 0) else {
        return [0; 3];
    };
    let output = i64::from(gun.damage) * 40 / i64::from(gun.rof);
    let value = |domain, armor: usize| {
        if gun.targets & domain == 0 {
            return 0;
        }
        let scale = gun.verses.get(armor).copied().unwrap_or(1000).max(0);
        (output.saturating_mul(i64::from(scale)) / 1000).min(i64::from(limit)) as i32
    };
    [
        value(TARGETS_AIR, 3),
        value(TARGETS_GROUND, 4),
        value(TARGETS_GROUND, 0),
    ]
}

impl PlanRules {
    pub(super) fn read(
        lookup: &SectionIndex<'_>,
        types: &BTreeMap<String, Techno>,
        general: &General,
    ) -> Option<Self> {
        let buildings = lookup.get("BuildingTypes")?;
        if lookup.value("AI", "BuildConst").is_none()
            && lookup.value("AI", "BuildPower").is_none()
            && !buildings
                .iter()
                .any(|(_, id)| lookup.value(id.trim(), "AIBuildThis").is_some())
        {
            return None;
        }
        let index = |id: &str| map_get_normalized(types, id.trim()).map(|t| t.index);
        let list = |raw: &str| raw.split(',').filter_map(index).collect::<Vec<_>>();
        let ai = |key: &str| list(lookup.value("AI", key).unwrap_or_default());
        let generator = |key: &str| lookup.value("General", key).and_then(index);
        let mut entries = vec![Entry::default(); types.len()];
        for t in types.values() {
            let e = &mut entries[usize::from(t.index)];
            e.defense = ["AntiAirValue", "AntiArmorValue", "AntiInfantryValue"].map(|key| {
                lookup
                    .value(&t.id, key)
                    .and_then(parse_i32_floor)
                    .unwrap_or(0)
            });
            e.side = lookup
                .value(&t.id, "AIBasePlanningSide")
                .and_then(parse_i32_floor)
                .and_then(|v| u8::try_from(v).ok());
            e.base_override = lookup
                .value(&t.id, "AIBaseNormal")
                .map(|v| parse_bool(v, true));
            e.mobile_base = lookup
                .value(&t.id, "UndeploysInto")
                .and_then(index)
                .is_some();
            let flag = |key| {
                lookup
                    .value(&t.id, key)
                    .is_some_and(|value| parse_bool(value, false))
            };
            e.walled = flag("ProtectWithWall");
            e.extra_border = e.walled || flag("WantsExtraSpace");
            e.prerequisites = t
                .prerequisites
                .iter()
                .map(|name| {
                    if let Some(group) = GROUPS
                        .iter()
                        .position(|(key, _, _)| key.eq_ignore_ascii_case(name))
                    {
                        Requirement::Group(group)
                    } else {
                        index(name).map_or(Requirement::Missing, Requirement::Type)
                    }
                })
                .collect();
        }
        let names = [
            "AlliedBaseDefenses",
            "SovietBaseDefenses",
            "ThirdBaseDefenses",
        ];
        let mut defenses = names.map(ai);
        // An authored list (even an empty one) selects the weighted format.
        // A catalog with only individual defense flags uses weapon ratings
        // and equal target shares, irrespective of the current enemy roster.
        let legacy = names.iter().all(|key| lookup.value("AI", key).is_none());
        let limit = lookup
            .value("AI", "MaximumBaseDefenseValue")
            .and_then(parse_i32_floor)
            .unwrap_or(60)
            .max(0);
        let mut ordered = Vec::new();
        let mut seen = vec![false; entries.len()];
        for (_, id) in buildings {
            let Some(i) = index(id) else { continue };
            if std::mem::replace(&mut seen[usize::from(i)], true) {
                continue;
            }
            let flag = |key| {
                lookup
                    .value(id.trim(), key)
                    .is_some_and(|v| parse_bool(v, false))
            };
            if flag("AIBuildThis") {
                ordered.push(i);
            }
            if !legacy || !flag("IsBaseDefense") {
                continue;
            }
            let e = &mut entries[usize::from(i)];
            if ["AntiAirValue", "AntiArmorValue", "AntiInfantryValue"]
                .iter()
                .all(|key| lookup.value(id.trim(), key).is_none())
            {
                e.defense = weapon_defense(map_get_normalized(types, id.trim())?, limit);
            }
            for (side, list) in defenses.iter_mut().enumerate() {
                if e.side.is_none_or(|owner| usize::from(owner) == side)
                    && e.defense.iter().any(|&v| v > 0)
                {
                    list.push(i);
                }
            }
        }
        Some(Self {
            entries,
            programs: Programs::read(lookup, types, general),
            ordered,
            groups: GROUPS.map(|(_, key, _)| ai(key)),
            production: PrereqCategory::ALL.map(|cat| {
                general.prereq_defined[cat as usize].then(|| {
                    general
                        .prereq_list(cat)
                        .iter()
                        .filter_map(|name| index(name))
                        .collect()
                })
            }),
            yards: ai("BuildConst"),
            defenses,
            uniform_defense: legacy,
            prediction_fudge: parse_difficulty_triple(
                lookup.value("AI", "AIForcePredictionFudge"),
                [0; 3],
            )
            .map(|v| i32::try_from(v).unwrap_or(i32::MAX)),
            defense_counts: [
                "AlliedBaseDefenseCounts",
                "SovietBaseDefenseCounts",
                "ThirdBaseDefenseCounts",
            ]
            .map(|key| parse_difficulty_triple(lookup.value("General", key), [0; 3])),
            wall_chance: parse_difficulty_triple(
                lookup.value("General", "AIPickWallDefensePercent"),
                [0; 3],
            ),
            walls: ai("ConcreteWalls"),
            extra_refineries: parse_difficulty_triple(
                lookup.value("General", "AIExtraRefineries"),
                [2, 1, 0],
            ),
            generators: ["GDIPowerPlant", "NodRegularPower", "ThirdPowerPlant"].map(generator),
            advanced_power: generator("NodAdvancedPower"),
            spacing: lookup
                .value("AI", "AIBaseSpacing")
                .and_then(parse_i32_floor)
                .unwrap_or(1)
                .max(0),
            dock_reach: lookup
                .value("General", "AINavalYardAdjacency")
                .and_then(parse_i32_floor)
                .unwrap_or(20),
            placement_delay: general.placement_delay,
            placement_failures: lookup
                .value("General", "MaximumBuildingPlacementFailures")
                .and_then(super::parse_u32_clamped)
                .unwrap_or(5),
            surplus: lookup
                .value("AI", "PowerSurplus")
                .and_then(parse_i32_floor)
                .unwrap_or(0),
        })
    }

    pub(crate) fn reserves_base(&self, index: u16, one_cell: bool, gatherer: bool) -> bool {
        self.entries.get(usize::from(index)).is_some_and(|entry| {
            entry
                .base_override
                .unwrap_or(!(entry.mobile_base && (one_cell || gatherer)))
        })
    }

    /// Air, armor and infantry coverage in the same order as the threat ledger.
    pub(crate) fn defense(&self, index: u16) -> [i32; 3] {
        self.entries[usize::from(index)].defense
    }

    pub(crate) fn walled(&self, index: u16) -> bool {
        self.entries
            .get(usize::from(index))
            .is_some_and(|e| e.walled)
    }

    pub(crate) fn extra_border(&self, index: u16) -> bool {
        self.entries
            .get(usize::from(index))
            .is_some_and(|e| e.extra_border)
    }

    pub(crate) fn group(&self, category: PrereqCategory) -> &[u16] {
        &self.groups[category as usize]
    }

    pub(crate) fn allows(&self, id: u16, faction: u8) -> bool {
        self.allows_side(id, Some(faction))
    }

    /// A country outside the three sides can only plan types without a side.
    pub(crate) fn allows_side(&self, id: u16, side: Option<u8>) -> bool {
        self.entries[usize::from(id)]
            .side
            .is_none_or(|planned| Some(planned) == side)
    }

    /// Planning only considers the house's own progression. Production may
    /// also use captured factories and alternate power sources.
    pub(crate) fn prerequisites(
        &self,
        id: u16,
        planning: bool,
        mut has: impl FnMut(u16) -> bool,
    ) -> bool {
        self.entries[usize::from(id)]
            .prerequisites
            .iter()
            .all(|req| match *req {
                Requirement::Missing => false,
                Requirement::Type(id) => has(id),
                Requirement::Group(group) => {
                    let members = if planning {
                        &self.groups[group]
                    } else {
                        self.production[group]
                            .as_ref()
                            .unwrap_or(&self.groups[group])
                    };
                    members.iter().copied().any(&mut has)
                }
            })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct TeamRecipe {
    pub capture_decision: u8,
    pub script: Option<usize>,
    pub members: Vec<super::SkirmishMember>,
    pub house: Option<String>,
    pub max: i32,
    pub tech: i32,
    pub defending: bool,
    pub aggressive: bool,
    pub restrict_to_rival: bool,
    pub reinforce: bool,
}

/// Numerical change-script and change-team arguments address directory slots.
/// Keep the positions even if an individual body cannot be resolved.
#[derive(Clone, Debug)]
pub(crate) struct Programs {
    pub actions: Vec<Vec<crate::mission::TeamAction>>,
    pub teams: Vec<TeamRecipe>,
    ids: BTreeMap<String, usize>,
    pub buildings: Vec<Option<u16>>,
    pub safe_distance: u32,
    pub stray_256: u32,
    pub relaxed_stray_256: u32,
    pub dissolve_delay: u32,
    pub blocked_missions: u32,
}

impl Programs {
    fn read(
        lookup: &SectionIndex<'_>,
        types: &BTreeMap<String, Techno>,
        general: &General,
    ) -> Self {
        let mut actions = Vec::new();
        let mut scripts = BTreeMap::new();
        for (_, id) in lookup.get("ScriptTypes").unwrap_or_default() {
            scripts
                .entry(super::normalize_key(id))
                .or_insert(actions.len());
            actions.push(
                lookup
                    .get(id.trim())
                    .map(crate::mission::read_script_actions)
                    .unwrap_or_default(),
            );
        }
        let mut teams = Vec::new();
        let mut ids = BTreeMap::new();
        for (_, id) in lookup.get("TeamTypes").unwrap_or_default() {
            let name = id.trim();
            let key = |field: &str| lookup.value(name, field).map(str::trim);
            ids.entry(super::normalize_key(name)).or_insert(teams.len());
            teams.push(TeamRecipe {
                capture_decision: key("MindControlDecision")
                    .and_then(|v| v.trim().parse().ok())
                    .unwrap_or(0),
                script: key("Script")
                    .and_then(|id| map_get_normalized(&scripts, id))
                    .copied()
                    .filter(|&i| !actions[i].is_empty()),
                members: key("TaskForce")
                    .and_then(|tf| super::teams::task_members(lookup, types, tf))
                    .unwrap_or_default(),
                house: key("House")
                    .filter(|id| {
                        !id.is_empty()
                            && !id.eq_ignore_ascii_case("<none>")
                            && !id.eq_ignore_ascii_case("<all>")
                    })
                    .map(str::to_owned),
                max: key("Max").and_then(parse_i32_floor).unwrap_or(-1),
                tech: key("TechLevel").and_then(parse_i32_floor).unwrap_or(0),
                reinforce: key("Reinforce").is_some_and(|v| parse_bool(v, false)),
                aggressive: key("Aggressive").is_some_and(|v| parse_bool(v, false)),
                restrict_to_rival: key("OnlyTargetHouseEnemy")
                    .is_some_and(|v| parse_bool(v, false)),
                defending: key("IsBaseDefense").is_some_and(|v| parse_bool(v, false)),
            });
        }
        Self {
            blocked_missions: RECRUIT_MISSIONS
                .iter()
                .filter(|(name, _)| {
                    lookup
                        .value(name, "Recruitable")
                        .is_some_and(|v| !parse_bool(v, true))
                })
                .fold(0, |mask, (_, mission)| mask | 1 << *mission as u32),
            stray_256: general.stray_256,
            relaxed_stray_256: general.relaxed_stray_256,
            actions,
            teams,
            ids,
            buildings: lookup
                .get("BuildingTypes")
                .unwrap_or_default()
                .iter()
                .map(|(_, id)| map_get_normalized(types, id).map(|t| t.index))
                .collect(),
            safe_distance: general.safe_distance,
            dissolve_delay: lookup
                .value("General", "DissolveUnfilledTeamDelay")
                .and_then(super::parse_u32_clamped)
                .unwrap_or(0),
        }
    }
    pub(crate) fn team(&self, id: &str) -> Option<usize> {
        map_get_normalized(&self.ids, id).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Rules, Sections};

    #[test]
    fn campaign_team_distances_do_not_require_a_build_plan() {
        let mut sections = Sections::from([
            ("BuildingTypes".into(), vec![("0".into(), "YARD".into())]),
            (
                "General".into(),
                vec![
                    ("AISafeDistance".into(), "11".into()),
                    ("Stray".into(), "1.75".into()),
                    ("RelaxedStray".into(), "3.125".into()),
                ],
            ),
        ]);
        let campaign = Rules::for_session(&sections, true, false);
        assert!(campaign.ai_plan.is_none());
        let general = &campaign.general;
        assert_eq!(general.safe_distance, 11);
        assert_eq!(general.stray_256, 448);
        assert_eq!(general.relaxed_stray_256, 800);

        sections.insert("AI".into(), vec![("BuildConst".into(), "YARD".into())]);
        let programs = Rules::new(&sections).ai_plan.unwrap().programs;
        assert_eq!(programs.safe_distance, general.safe_distance);
        assert_eq!(programs.stray_256, general.stray_256);
        assert_eq!(programs.relaxed_stray_256, general.relaxed_stray_256);
    }

    #[test]
    fn team_distances_keep_their_defaults_and_clamp_invalid_ranges() {
        let defaults = Rules::new(&Sections::new()).general;
        assert_eq!(defaults.safe_distance, 0);
        assert_eq!(defaults.stray_256, 512);
        assert_eq!(defaults.relaxed_stray_256, 768);

        let sections = Sections::from([(
            "General".into(),
            vec![
                ("AISafeDistance".into(), "invalid".into()),
                ("Stray".into(), "-1.5".into()),
                ("RelaxedStray".into(), "20000000".into()),
            ],
        )]);
        let general = Rules::new(&sections).general;
        assert_eq!(general.safe_distance, defaults.safe_distance);
        assert_eq!(general.stray_256, 0);
        assert_eq!(general.relaxed_stray_256, u32::MAX);
    }
}
