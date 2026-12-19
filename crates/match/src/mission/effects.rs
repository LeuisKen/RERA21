//! Queued campaign world mutations from trigger actions
//! 3 / 6 / 9 / 14 / 32 / 33 / 34 / 36 / 37 / 38 / 42 / 44 / 45 / 60..=63 /
//! 81 / 90 / 95 / 102 / 106 / 108 / 109 / 111 / 113 / 118 / 119..=122 /
//! 125 / 128..=130 / 132 / 133.
//! Decode only; battle apply is elsewhere. Action 3 / 30 enable an existing
//! base plan in place (no `WorldEffect` for the plan toggle itself).

use std::mem;

use super::{
    Mission, TriggerAction, is_none, normalize, parse_alpha_waypoint, parse_i64,
    parse_waypoint_number,
};

const MAX_EFFECTS_PER_ADVANCE: usize = 512;
const APPLY_DAMAGE_AMOUNT: i32 = 100;
const TRIGGER_OWNER_HOUSE_ID: i64 = 8997;
/// Non-enemy side used for Neutral / Special house targets.
const SIDE_NON_ENEMY: u8 = 2;

/// One deferred map mutation produced while firing triggers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WorldEffect {
    Destroy(Vec<u32>),
    Transfer {
        ids: Vec<u32>,
        owner: String,
        side: u8,
    },
    Purge {
        owner: String,
        kind: u32,
    },
    TransferHouse {
        from: String,
        owner: String,
        side: u8,
    },
    Damage {
        x: i32,
        y: i32,
        amount: i32,
    },
    Create {
        type_id: String,
        owner: String,
        side: u8,
        x: i32,
        y: i32,
    },
    /// Chrono-teleport all movable units of the trigger owner near (x, y).
    Teleport {
        owner: String,
        x: i32,
        y: i32,
    },
    /// Heal or rebuild the named house's starting buildings.
    Restore {
        owner: String,
        side: u8,
    },
    /// Clear Sleep / Harmless on tagged units (action 81).
    Wake(Vec<u32>),
    /// Arm Hunt for all non-building units of the named house (action 6).
    Hunt {
        owner: String,
    },
    /// Sell tagged living buildings (action 60); ids are trigger tags only.
    Sell(Vec<u32>),
    /// Sell all living buildings of the named house (action 9); owner only.
    FireSale {
        owner: String,
    },
    /// Evict garrison from tagged living buildings (action 111); tags only.
    Evict(Vec<u32>),
    /// Set session TechLevel for an existing techno id (action 106).
    /// `type_id` is the raw P2 name; `level` is the signed P7 integer.
    SetObjectTechLevel {
        type_id: String,
        level: i32,
    },
    /// Superweapon charge / recharge overlay (actions 129 / 132 / 133).
    /// `rule_index` is the SuperWeaponTypes list index (P2); `value` is P7
    /// (percent for 129, ticks for 132; ignored for 133). `side` is the
    /// trigger owner's resolved house side.
    SuperWeaponCharge {
        kind: u32,
        rule_index: u32,
        value: i32,
        side: u8,
    },
    /// Toggle powered state on tagged buildings (actions 61 / 62).
    TurnPower {
        ids: Vec<u32>,
        on: bool,
    },
    /// Gift a superweapon by rules index (actions 33 / 34).
    AddSuperWeapon {
        rule_index: u32,
        side: u8,
        one_time: bool,
    },
    /// Detonate a rules weapon warhead at a cell (action 42).
    DetonateWarhead {
        weapon_id: i32,
        x: i32,
        y: i32,
    },
    /// Force-fire support strike at a cell (90 / 95 / 102 / 109).
    /// `kind` is the trigger action id; battle maps it onto Support.
    Strike {
        kind: u32,
        side: u8,
        x: i32,
        y: i32,
    },
    /// Spawn a powerup crate (action 108).
    CreateCrate {
        crate_type: i32,
        x: i32,
        y: i32,
    },
    /// Idle infantry cheer for the named house (action 113).
    Cheer {
        owner: String,
    },
    /// Form or break a scenario alliance (actions 37 / 38).
    Alliance {
        owner: String,
        other: String,
        form: bool,
    },
    /// Ion storm start / stop (actions 44 / 45); `duration` ticks when starting.
    IonStorm {
        active: bool,
        duration: u32,
        side: u8,
    },
    /// Remove every map smudge (action 118).
    ClearSmudges,
}

impl Mission {
    /// Decode a scripted effect action into `effects` (capped per advance).
    /// Action 3 activates an existing plan and does not consume the effects cap.
    pub(super) fn queue_effect(&mut self, idx: usize, action: &TriggerAction) {
        if !matches!(action.kind, 3 | 30) && self.effects.len() >= MAX_EFFECTS_PER_ADVANCE {
            return;
        }
        match action.kind {
            3 | 30 => {
                // ProductionBegins (3): house id in P2. AutoBaseBuilding (30): trigger house.
                let resolved = if action.kind == 3 {
                    self.resolve_house_target(&action.params[1])
                } else {
                    let enabled = parse_i64(&action.params[1]).unwrap_or(0) != 0;
                    if !enabled {
                        None
                    } else {
                        match self.triggers.get(idx) {
                            Some(t)
                                if !t.owner_name.trim().is_empty() && !is_none(&t.owner_name) =>
                            {
                                let name = t.owner_name.clone();
                                let side = self.effect_side(&name);
                                Some((name, side))
                            }
                            _ => None,
                        }
                    }
                };
                let Some((owner, side)) = resolved else {
                    return;
                };
                // Enable AI base plan for the named house; player (side 0) ignored.
                if side == 0 {
                    return;
                }
                if action.kind == 3 {
                    // Mirror ProductionBegins onto House AI when this decode path runs.
                    self.recruits.set_production(&normalize(&owner), true);
                }
                for plan in &mut self.plans {
                    if plan.owner.eq_ignore_ascii_case(&owner) {
                        plan.enabled = true;
                        plan.side = side;
                    }
                }
            }
            6 => {
                // Hunt: P2 numeric house (purge-owner rules; unknown must not match).
                let Some(owner) = self.resolve_purge_owner(idx, &action.params[1]) else {
                    return;
                };
                self.effects.push(WorldEffect::Hunt { owner });
            }
            9 => {
                // FireSale: P2 house via purge-owner (-1 / unknown skip; 8997 = trigger owner).
                let Some(owner) = self.resolve_purge_owner(idx, &action.params[1]) else {
                    return;
                };
                self.effects.push(WorldEffect::FireSale { owner });
            }
            14 => {
                let Some((owner, side)) = self.resolve_house_target(&action.params[1]) else {
                    return;
                };
                let ids = self.world.tagged_ids(idx);
                if ids.is_empty() {
                    return;
                }
                self.effects
                    .push(WorldEffect::Transfer { ids, owner, side });
            }
            32 => {
                let ids = self.world.tagged_ids(idx);
                if ids.is_empty() {
                    return;
                }
                self.effects.push(WorldEffect::Destroy(ids));
            }
            60 => {
                // SellBuilding: tagged ids only; empty tag set does not queue.
                let ids = self.world.tagged_ids(idx);
                if ids.is_empty() {
                    return;
                }
                self.effects.push(WorldEffect::Sell(ids));
            }
            81 => {
                // Wake: tagged units only; empty tag set does not queue.
                let ids = self.world.tagged_ids(idx);
                if ids.is_empty() {
                    return;
                }
                self.effects.push(WorldEffect::Wake(ids));
            }
            111 => {
                // EvictOccupiers: tagged ids only; empty tag set does not queue.
                let ids = self.world.tagged_ids(idx);
                if ids.is_empty() {
                    return;
                }
                self.effects.push(WorldEffect::Evict(ids));
            }
            36 => {
                let Some((owner, side)) = self.resolve_house_target(&action.params[1]) else {
                    return;
                };
                let from = match self.triggers.get(idx) {
                    Some(t) if !t.owner_name.trim().is_empty() && !is_none(&t.owner_name) => {
                        t.owner_name.clone()
                    }
                    _ => return,
                };
                self.effects
                    .push(WorldEffect::TransferHouse { from, owner, side });
            }
            63 => {
                let Some(wp) = parse_waypoint_number(&action.params[1]) else {
                    return;
                };
                let Some(&(x, y)) = self.waypoints.get(&wp) else {
                    return;
                };
                self.effects.push(WorldEffect::Damage {
                    x,
                    y,
                    amount: APPLY_DAMAGE_AMOUNT,
                });
            }
            119..=122 => {
                let Some(owner) = self.resolve_purge_owner(idx, &action.params[1]) else {
                    return;
                };
                self.effects.push(WorldEffect::Purge {
                    owner,
                    kind: action.kind,
                });
            }
            125 => {
                let type_raw = action.params[1].trim();
                if type_raw.is_empty() || is_none(type_raw) {
                    return;
                }
                let Some(wp) = parse_alpha_waypoint(&action.params[6])
                    .or_else(|| parse_waypoint_number(&action.params[6]))
                else {
                    return;
                };
                let Some(&(x, y)) = self.waypoints.get(&wp) else {
                    return;
                };
                let owner = match self.triggers.get(idx) {
                    Some(t) if !t.owner_name.trim().is_empty() && !is_none(&t.owner_name) => {
                        t.owner_name.clone()
                    }
                    _ => return,
                };
                let side = self.effect_side(&owner);
                self.effects.push(WorldEffect::Create {
                    type_id: type_raw.to_string(),
                    owner,
                    side,
                    x,
                    y,
                });
            }
            128 => {
                // TeleportAll: trigger owner_name + P7 waypoint only (ignore P2).
                let Some(wp) = parse_alpha_waypoint(&action.params[6])
                    .or_else(|| parse_waypoint_number(&action.params[6]))
                else {
                    return;
                };
                let Some(&(x, y)) = self.waypoints.get(&wp) else {
                    return;
                };
                let owner = match self.triggers.get(idx) {
                    Some(t) if !t.owner_name.trim().is_empty() && !is_none(&t.owner_name) => {
                        t.owner_name.clone()
                    }
                    _ => return,
                };
                self.effects.push(WorldEffect::Teleport { owner, x, y });
            }
            130 => {
                // RestoreStartingBuildings: house id in P2.
                let Some((owner, side)) = self.resolve_house_target(&action.params[1]) else {
                    return;
                };
                self.effects.push(WorldEffect::Restore { owner, side });
            }
            106 => {
                // SetObjectTechLevel: P2 object name + P7 signed level.
                // Missing / <none> name or non-integer P7 → no effect (illegal / absent).
                let type_raw = action.params[1].trim();
                if type_raw.is_empty() || is_none(type_raw) {
                    return;
                }
                let Some(level) = parse_tech_level_param(&action.params[6]) else {
                    return;
                };
                self.effects.push(WorldEffect::SetObjectTechLevel {
                    type_id: type_raw.to_string(),
                    level,
                });
            }
            129 | 132 | 133 => {
                // P2 = SuperWeaponTypes index; P7 = percent (129) / ticks (132).
                // 133 ignores P7. Owner is the trigger house (not a param).
                let Some(rule_index) = parse_rule_index_param(&action.params[1]) else {
                    return;
                };
                let value = if action.kind == 133 {
                    0
                } else {
                    let Some(v) = parse_tech_level_param(&action.params[6]) else {
                        return;
                    };
                    v
                };
                let owner = match self.triggers.get(idx) {
                    Some(t) if !t.owner_name.trim().is_empty() && !is_none(&t.owner_name) => {
                        t.owner_name.clone()
                    }
                    _ => return,
                };
                let side = self.effect_side(&owner);
                self.effects.push(WorldEffect::SuperWeaponCharge {
                    kind: action.kind,
                    rule_index,
                    value,
                    side,
                });
            }
            61 | 62 => {
                let ids = self.world.tagged_ids(idx);
                if ids.is_empty() {
                    return;
                }
                self.effects.push(WorldEffect::TurnPower {
                    ids,
                    on: action.kind == 62,
                });
            }
            33 | 34 => {
                let Some(rule_index) = parse_rule_index_param(&action.params[1]) else {
                    return;
                };
                let owner = match self.triggers.get(idx) {
                    Some(t) if !t.owner_name.trim().is_empty() && !is_none(&t.owner_name) => {
                        t.owner_name.clone()
                    }
                    _ => return,
                };
                let side = self.effect_side(&owner);
                self.effects.push(WorldEffect::AddSuperWeapon {
                    rule_index,
                    side,
                    one_time: action.kind == 33,
                });
            }
            42 => {
                let Some(weapon_id) = parse_i64(&action.params[1]) else {
                    return;
                };
                let Some(wp) = parse_alpha_waypoint(&action.params[6])
                    .or_else(|| parse_waypoint_number(&action.params[6]))
                else {
                    return;
                };
                let Some(&(x, y)) = self.waypoints.get(&wp) else {
                    return;
                };
                self.effects.push(WorldEffect::DetonateWarhead {
                    weapon_id: weapon_id.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
                    x,
                    y,
                });
            }
            90 | 95 | 102 | 109 => {
                let Some(wp) = parse_alpha_waypoint(&action.params[6])
                    .or_else(|| parse_waypoint_number(&action.params[6]))
                else {
                    return;
                };
                let Some(&(x, y)) = self.waypoints.get(&wp) else {
                    return;
                };
                let owner = match self.triggers.get(idx) {
                    Some(t) if !t.owner_name.trim().is_empty() && !is_none(&t.owner_name) => {
                        t.owner_name.clone()
                    }
                    _ => return,
                };
                let side = self.effect_side(&owner);
                self.effects.push(WorldEffect::Strike {
                    kind: action.kind,
                    side,
                    x,
                    y,
                });
            }
            108 => {
                let crate_type = parse_i64(&action.params[1]).unwrap_or(-1) as i32;
                let Some(wp) = parse_alpha_waypoint(&action.params[6])
                    .or_else(|| parse_waypoint_number(&action.params[6]))
                else {
                    return;
                };
                let Some(&(x, y)) = self.waypoints.get(&wp) else {
                    return;
                };
                self.effects.push(WorldEffect::CreateCrate { crate_type, x, y });
            }
            113 => {
                let Some(owner) = self.resolve_cheer_owner(idx, &action.params[1]) else {
                    return;
                };
                self.effects.push(WorldEffect::Cheer { owner });
            }
            37 | 38 => {
                // Real entry is `apply_alliance` (actions 37/38). Decode-only path
                // still emits Alliance for battle diplomacy consumers.
                let Some(owner) = self.triggers.get(idx).and_then(|t| {
                    let name = t.owner_name.trim();
                    if name.is_empty() || is_none(name) {
                        None
                    } else {
                        Some(name.to_string())
                    }
                }) else {
                    return;
                };
                let Some(id) = parse_i64(&action.params[1]) else {
                    return;
                };
                let Some(other) = self.house_by_id.get(&id).cloned() else {
                    return;
                };
                if normalize(&owner) == normalize(&other) {
                    return;
                }
                self.effects.push(WorldEffect::Alliance {
                    owner,
                    other,
                    form: action.kind == 37,
                });
            }
            44 | 45 => {
                // Lighting snap is applied in battle/effects (MapLightingTrait.setLighting
                // — not ambient-step retint 71–73 / 142–144). Duration on Mission acts.
                let owner = match self.triggers.get(idx) {
                    Some(t) if !t.owner_name.trim().is_empty() && !is_none(&t.owner_name) => {
                        t.owner_name.clone()
                    }
                    _ => return,
                };
                let side = self.effect_side(&owner);
                let active = action.kind == 44;
                let duration = if active {
                    parse_i64(&action.params[1]).unwrap_or(0).max(0) as u32
                } else {
                    0
                };
                self.effects.push(WorldEffect::IonStorm {
                    active,
                    duration: if active { duration.max(1) } else { 0 },
                    side,
                });
            }
            118 => {
                self.effects.push(WorldEffect::ClearSmudges);
            }
            _ => {}
        }
    }

    fn resolve_cheer_owner(&self, idx: usize, raw: &str) -> Option<String> {
        let id = parse_i64(raw)?;
        if id == -1 {
            return self.triggers.get(idx).and_then(|t| {
                let name = t.owner_name.trim();
                if name.is_empty() || is_none(name) {
                    None
                } else {
                    Some(name.to_string())
                }
            });
        }
        self.house_by_id.get(&id).cloned()
    }

    /// Take and clear effects queued during the last advance / force chain.
    pub(crate) fn drain_effects(&mut self) -> Vec<WorldEffect> {
        mem::take(&mut self.effects)
    }

    /// Test inject for battle `apply` coverage (decode is covered via `queue_effect`).
    #[cfg(test)]
    pub(crate) fn push_effect_for_test(&mut self, effect: WorldEffect) {
        if self.effects.len() >= MAX_EFFECTS_PER_ADVANCE {
            return;
        }
        self.effects.push(effect);
    }

    /// True when unit `id` is registered under the named house (alias-aware).
    pub(crate) fn owns(&self, id: u32, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() || is_none(name) {
            return false;
        }
        let Some(&want) = self.house_pop_index.get(&normalize(name)) else {
            return false;
        };
        self.owner_by_unit.get(&id).copied() == Some(want)
    }

    fn resolve_house_target(&self, raw: &str) -> Option<(String, u8)> {
        let id = parse_i64(raw)?;
        let owner = self.house_by_id.get(&id)?.clone();
        let side = self.effect_side(&owner);
        Some((owner, side))
    }

    fn resolve_purge_owner(&self, idx: usize, raw: &str) -> Option<String> {
        let id = parse_i64(raw)?;
        if id == -1 {
            return None;
        }
        if id == TRIGGER_OWNER_HOUSE_ID {
            let name = self.triggers.get(idx)?.owner_name.clone();
            if name.trim().is_empty() || is_none(&name) {
                return None;
            }
            return Some(name);
        }
        self.house_by_id.get(&id).cloned()
    }

    fn effect_side(&self, owner: &str) -> u8 {
        let key = normalize(owner);
        if key == "NEUTRAL" || key == "SPECIAL" {
            SIDE_NON_ENEMY
        } else {
            self.side_of(owner)
        }
    }

    /// Public house → battle side for Alliance / transfer consumers.
    pub(crate) fn house_effect_side(&self, owner: &str) -> u8 {
        self.effect_side(owner)
    }
}

/// P7 signed TechLevel: trim, exact i64 parse, clamp to i32. Empty / non-integer → None.
fn parse_tech_level_param(raw: &str) -> Option<i32> {
    let n = parse_i64(raw)?;
    Some(n.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
}

/// P2 SuperWeaponTypes index: non-negative integer only.
fn parse_rule_index_param(raw: &str) -> Option<u32> {
    let n = parse_i64(raw)?;
    u32::try_from(n).ok()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::super::{Mission, Sections, TriggerAction};
    use super::*;

    fn sections(rows: &[(&str, &[(&str, &str)])]) -> Sections {
        let mut map = Sections::new();
        for (name, entries) in rows {
            map.insert(
                (*name).to_string(),
                entries
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            );
        }
        map
    }

    fn action(kind: u32, p2: &str, p7: &str) -> TriggerAction {
        let mut params = std::array::from_fn(|_| String::new());
        params[1] = p2.to_string();
        params[6] = p7.to_string();
        TriggerAction { kind, params }
    }

    fn mission_with_tags() -> Mission {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Soviets", &[("Country", "Russians"), ("Allies", "Soviets")]),
            ("Neutral", &[("Country", "Neutral"), ("Allies", "Neutral")]),
            (
                "Houses",
                &[("0", "Greece"), ("1", "Soviets"), ("2", "Neutral")],
            ),
            ("Waypoints", &[("0", "1001"), ("5", "7008")]),
            ("Tags", &[("obj", "0,n,trig")]),
            ("Triggers", &[("trig", "Soviets,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,13,0,99")]),
            ("Actions", &[("trig", "1,0,0,0,0,0,0,0,0")]),
        ]);
        let mut mission = Mission::new(&secs);
        let mut tags = BTreeMap::new();
        tags.insert("10".into(), "obj".into());
        tags.insert("3".into(), "obj".into());
        tags.insert("99".into(), "other".into());
        mission.configure_world(None, &tags);
        mission
    }

    #[test]
    fn destroy_and_transfer_use_sorted_tagged_ids() {
        let mut mission = mission_with_tags();
        mission.queue_effect(0, &action(32, "0", "0"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::Destroy(vec![3, 10])]
        );

        mission.queue_effect(0, &action(14, "0", "0"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::Transfer {
                ids: vec![3, 10],
                owner: "GREECE".into(),
                side: 0,
            }]
        );
    }

    #[test]
    fn transfer_house_purge_damage_create_and_neutral_side() {
        let mut mission = mission_with_tags();

        mission.queue_effect(0, &action(36, "0", "0"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::TransferHouse {
                from: "Soviets".into(),
                owner: "GREECE".into(),
                side: 0,
            }]
        );

        mission.queue_effect(0, &action(36, "2", "0"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::TransferHouse {
                from: "Soviets".into(),
                owner: "NEUTRAL".into(),
                side: SIDE_NON_ENEMY,
            }]
        );

        mission.queue_effect(0, &action(119, "8997", "0"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::Purge {
                owner: "Soviets".into(),
                kind: 119,
            }]
        );

        mission.queue_effect(0, &action(120, "1", "0"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::Purge {
                owner: "SOVIETS".into(),
                kind: 120,
            }]
        );

        mission.queue_effect(0, &action(63, "5", "0"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::Damage {
                x: 8,
                y: 7,
                amount: 100,
            }]
        );

        mission.queue_effect(0, &action(125, "GAPI", "A"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::Create {
                type_id: "GAPI".into(),
                owner: "Soviets".into(),
                side: 1,
                x: 1,
                y: 1,
            }]
        );
    }

    #[test]
    fn unknown_house_empty_tag_and_owns_edges() {
        let mut mission = mission_with_tags();
        mission.queue_effect(0, &action(14, "99", "0"));
        mission.queue_effect(0, &action(63, "AA", "0"));
        mission.queue_effect(0, &action(119, "-1", "0"));
        assert!(mission.drain_effects().is_empty());

        // Trigger without inherited tag yields no destroy/transfer ids.
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("Triggers", &[("orphan", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("orphan", "1,13,0,99")]),
            ("Actions", &[("orphan", "1,0,0,0,0,0,0,0,0")]),
        ]);
        let mut orphan = Mission::new(&secs);
        orphan.configure_world(None, &BTreeMap::new());
        orphan.queue_effect(0, &action(32, "0", "0"));
        assert!(orphan.drain_effects().is_empty());

        mission.register_owner(3, "Soviets");
        mission.register_owner(10, "Greece");
        assert!(mission.owns(3, "Soviets"));
        assert!(mission.owns(3, "soviets"));
        assert!(!mission.owns(3, "Greece"));
        assert!(!mission.owns(10, "Soviets"));
        assert!(!mission.owns(99, "Greece"));
        assert!(!mission.owns(3, "<none>"));
    }

    #[test]
    fn effect_queue_caps_at_512_and_drain_clears() {
        let mut mission = mission_with_tags();
        for _ in 0..520 {
            mission.queue_effect(0, &action(63, "5", "0"));
        }
        let got = mission.drain_effects();
        assert_eq!(got.len(), 512);
        assert!(mission.drain_effects().is_empty());
        assert!(matches!(
            got[0],
            WorldEffect::Damage {
                x: 8,
                y: 7,
                amount: 100
            }
        ));
    }

    #[test]
    fn teleport_uses_owner_and_p7_waypoint_ignores_p2() {
        let mut mission = mission_with_tags();

        // Letter P7 "A" -> waypoint 0 -> (1,1); P2 is ignored even if nonsense.
        mission.queue_effect(0, &action(128, "99", "A"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::Teleport {
                owner: "Soviets".into(),
                x: 1,
                y: 1,
            }]
        );

        // Numeric P7 "5" -> (8,7).
        mission.queue_effect(0, &action(128, "0", "5"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::Teleport {
                owner: "Soviets".into(),
                x: 8,
                y: 7,
            }]
        );
    }

    #[test]
    fn restore_resolves_p2_house_and_neutral_side() {
        let mut mission = mission_with_tags();

        mission.queue_effect(0, &action(130, "1", "0"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::Restore {
                owner: "SOVIETS".into(),
                side: 1,
            }]
        );

        mission.queue_effect(0, &action(130, "2", "A"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::Restore {
                owner: "NEUTRAL".into(),
                side: SIDE_NON_ENEMY,
            }]
        );
    }

    #[test]
    fn teleport_restore_reject_unknown_waypoint_house_and_owner() {
        let mut mission = mission_with_tags();

        // Unknown / unmapped P7 waypoints.
        mission.queue_effect(0, &action(128, "0", "ZZ"));
        mission.queue_effect(0, &action(128, "0", "99"));
        // Unknown house id for Restore.
        mission.queue_effect(0, &action(130, "99", "0"));
        mission.queue_effect(0, &action(130, "AA", "0"));
        assert!(mission.drain_effects().is_empty());

        // Empty / <none> trigger owner refuses Teleport.
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("Triggers", &[("orphan", "<none>,<none>,n,0,1,1,1,0")]),
            ("Events", &[("orphan", "1,13,0,99")]),
            ("Actions", &[("orphan", "1,0,0,0,0,0,0,0,0")]),
        ]);
        let mut orphan = Mission::new(&secs);
        orphan.configure_world(None, &BTreeMap::new());
        orphan.queue_effect(0, &action(128, "0", "A"));
        assert!(orphan.drain_effects().is_empty());
    }

    #[test]
    fn wake_and_hunt_decode_tag_ids_and_purge_owner() {
        let mut mission = mission_with_tags();

        // Action 81: sorted tagged ids; empty tag set must not queue.
        mission.queue_effect(0, &action(81, "0", "0"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::Wake(vec![3, 10])]
        );

        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("Triggers", &[("orphan", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("orphan", "1,13,0,99")]),
            ("Actions", &[("orphan", "1,0,0,0,0,0,0,0,0")]),
        ]);
        let mut orphan = Mission::new(&secs);
        orphan.configure_world(None, &BTreeMap::new());
        orphan.queue_effect(0, &action(81, "0", "0"));
        assert!(orphan.drain_effects().is_empty());

        // Action 6: numeric house via purge-owner rules (id / 8997).
        mission.queue_effect(0, &action(6, "1", "0"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::Hunt {
                owner: "SOVIETS".into(),
            }]
        );

        mission.queue_effect(0, &action(6, "8997", "0"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::Hunt {
                owner: "Soviets".into(),
            }]
        );

        // Unknown / invalid P2 must not false-match.
        mission.queue_effect(0, &action(6, "99", "0"));
        mission.queue_effect(0, &action(6, "-1", "0"));
        mission.queue_effect(0, &action(6, "AA", "0"));
        assert!(mission.drain_effects().is_empty());
    }

    #[test]
    fn sell_firesale_evict_decode_tags_and_purge_owner() {
        let mut mission = mission_with_tags();

        // Action 60: sorted tagged ids; empty tag set must not queue.
        mission.queue_effect(0, &action(60, "0", "0"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::Sell(vec![3, 10])]
        );

        // Action 111: same tag filter as sell / destroy.
        mission.queue_effect(0, &action(111, "0", "0"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::Evict(vec![3, 10])]
        );

        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Waypoints", &[("0", "1001")]),
            ("Triggers", &[("orphan", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("orphan", "1,13,0,99")]),
            ("Actions", &[("orphan", "1,0,0,0,0,0,0,0,0")]),
        ]);
        let mut orphan = Mission::new(&secs);
        orphan.configure_world(None, &BTreeMap::new());
        orphan.queue_effect(0, &action(60, "0", "0"));
        orphan.queue_effect(0, &action(111, "0", "0"));
        assert!(orphan.drain_effects().is_empty());

        // Action 9: numeric house via purge-owner (id / 8997); -1 / unknown skip.
        mission.queue_effect(0, &action(9, "1", "0"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::FireSale {
                owner: "SOVIETS".into(),
            }]
        );

        mission.queue_effect(0, &action(9, "8997", "0"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::FireSale {
                owner: "Soviets".into(),
            }]
        );

        mission.queue_effect(0, &action(9, "99", "0"));
        mission.queue_effect(0, &action(9, "-1", "0"));
        mission.queue_effect(0, &action(9, "AA", "0"));
        assert!(mission.drain_effects().is_empty());
    }

    #[test]
    fn set_object_tech_level_decodes_name_and_signed_level() {
        let mut mission = mission_with_tags();

        // Negative disable, unlock, and i32-clamped extremes keep the raw P2 name.
        mission.queue_effect(0, &action(106, "GAPILL", "-1"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::SetObjectTechLevel {
                type_id: "GAPILL".into(),
                level: -1,
            }]
        );
        mission.queue_effect(0, &action(106, "E1", "2"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::SetObjectTechLevel {
                type_id: "E1".into(),
                level: 2,
            }]
        );
        mission.queue_effect(0, &action(106, "MTNK", &i32::MIN.to_string()));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::SetObjectTechLevel {
                type_id: "MTNK".into(),
                level: i32::MIN,
            }]
        );

        // Missing / <none> name or non-integer P7 must not queue.
        mission.queue_effect(0, &action(106, "", "1"));
        mission.queue_effect(0, &action(106, "<none>", "1"));
        mission.queue_effect(0, &action(106, "E1", ""));
        mission.queue_effect(0, &action(106, "E1", "AA"));
        mission.queue_effect(0, &action(106, "E1", "1.5"));
        assert!(mission.drain_effects().is_empty());
    }

    #[test]
    fn superweapon_charge_decodes_index_value_and_trigger_side() {
        let mut mission = mission_with_tags();
        // Trigger owner is Soviets → enemy side 1.
        mission.queue_effect(0, &action(129, "7", "90"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::SuperWeaponCharge {
                kind: 129,
                rule_index: 7,
                value: 90,
                side: 1,
            }]
        );
        mission.queue_effect(0, &action(132, "0", "4500"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::SuperWeaponCharge {
                kind: 132,
                rule_index: 0,
                value: 4500,
                side: 1,
            }]
        );
        // 133 ignores P7 (even garbage) once the index parses.
        mission.queue_effect(0, &action(133, "3", "AA"));
        assert_eq!(
            mission.drain_effects(),
            vec![WorldEffect::SuperWeaponCharge {
                kind: 133,
                rule_index: 3,
                value: 0,
                side: 1,
            }]
        );

        // Invalid index / non-integer value (129/132) / missing owner → no queue.
        mission.queue_effect(0, &action(129, "-1", "50"));
        mission.queue_effect(0, &action(129, "AA", "50"));
        mission.queue_effect(0, &action(129, "1", "1.5"));
        mission.queue_effect(0, &action(132, "1", ""));
        let mut orphan = Mission::new(&sections(&[
            ("Basic", &[("Player", "Greece")]),
            ("Greece", &[("Country", "Greeks"), ("Allies", "Greece")]),
            ("Houses", &[("0", "Greece")]),
            ("Triggers", &[("trig", "<none>,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,13,0,99")]),
            ("Actions", &[("trig", "1,0,0,0,0,0,0,0,0")]),
        ]));
        orphan.configure_world(None, &BTreeMap::new());
        orphan.queue_effect(0, &action(129, "0", "50"));
        assert!(mission.drain_effects().is_empty());
        assert!(orphan.drain_effects().is_empty());
    }
}
