//! Campaign AI base rebuild from mission `BasePlan` nodes.
//! Also mirrors house preferred-target cells and dynamic allies onto [`Battle`]
//! diplomacy so auto-acquire / hostility see MakeAlly and SetPreferredTargetCell.
//!
//! After base plans, drains house-ordered recruit fill rows into same-house
//! factory fills: pay from plan credits, track under-construction jobs, exit and
//! register so the recruiter can attach living members. Rows are read by index
//! ([`Mission::recruit_production_row`]) — no whole-table scratch copy.

use std::collections::{HashMap, HashSet};
use std::mem;

use super::super::factory;
use super::{create_building, create_mobile};
use super::{Battle, Rules, UnitMeta};
use crate::mission::{BaseNode, Mission, UnitProdJob};

const KIND_BUILDING: u8 = 2;
const FACTORY_BUILDING: &str = "BuildingType";
const RETRY_TICKS: u32 = 15;

/// Advance enabled non-player base plans once per tick (including tick 0).
pub(super) fn update(
    battle: &mut Battle,
    rules: Option<&Rules>,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    mission: &mut Mission,
    registered: &mut HashSet<u32>,
) {
    sync_house_diplomacy(battle, mission);
    // Mineral growth flags live on Mission (actions 85/86). Session Harvest must
    // call `mission.tiberium_growth()` / `vein_growth()` each tick — battle.rs gap.
    let _ = (mission.tiberium_growth(), mission.vein_growth());
    let tick = battle.tick_count();
    // Action 44/45: when ion duration elapses, snap lighting back (baseline onTick).
    mission.expire_ion_storm_lighting(tick, battle);
    // Actions 71–73 / 142–144: rate/step + ambient/RGB targets → field.
    mission.apply_pending_lighting(battle);
    crate::battle::houses::advance(battle, mission, rules);
    let Some(rules) = rules else {
        return;
    };
    update_base_plans(battle, rules, meta, next_id, mission, registered, tick);
    update_recruit_production(battle, rules, meta, next_id, mission, registered, tick);
}

fn update_base_plans(
    battle: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    mission: &mut Mission,
    registered: &mut HashSet<u32>,
    tick: u32,
) {
    let mut plans = mem::take(&mut mission.plans);
    for plan in &mut plans {
        // Inactive / player plans: no unit scan.
        if !plan.enabled || plan.side == 0 {
            continue;
        }

        if let Some((node_idx, producer_id, done_tick)) = plan.job {
            if !building_producer_ok(battle, meta, mission, &plan.owner, producer_id, rules) {
                plan.job = None;
                plan.retry = tick.saturating_add(RETRY_TICKS);
                continue;
            }
            // Pending construction: only the producer check above.
            if tick < done_tick {
                continue;
            }
            if plan.retry > tick {
                continue;
            }
            let Some(node) = plan.nodes.get(node_idx).cloned() else {
                plan.job = None;
                continue;
            };
            if node_present(battle, meta, mission, &plan.owner, &node) {
                plan.job = None;
                continue;
            }
            let Some(techno) = rules.get(&node.type_id) else {
                plan.job = None;
                continue;
            };
            if techno.kind != KIND_BUILDING {
                plan.job = None;
                continue;
            }
            let cost = techno.cost;
            if plan.credits < cost {
                plan.retry = tick.saturating_add(RETRY_TICKS);
                continue;
            }
            let placed = create_building(
                battle,
                Some(rules),
                meta,
                next_id,
                mission,
                registered,
                &node.type_id,
                &plan.owner,
                plan.side,
                node.x,
                node.y,
            );
            if placed {
                plan.credits = plan.credits.saturating_sub(cost);
                plan.job = None;
            } else {
                plan.retry = tick.saturating_add(RETRY_TICKS);
            }
            continue;
        }

        if plan.retry > tick {
            continue;
        }

        let mut missing = false;
        let mut started = false;
        for (idx, node) in plan.nodes.iter().enumerate() {
            let Some(techno) = rules.get(&node.type_id) else {
                continue;
            };
            if techno.kind != KIND_BUILDING {
                continue;
            }
            if node_present(battle, meta, mission, &plan.owner, node) {
                continue;
            }
            missing = true;
            let Some(producer_id) = find_producer(battle, meta, mission, &plan.owner, rules) else {
                plan.retry = tick.saturating_add(RETRY_TICKS);
                break;
            };
            let cost = techno.cost;
            if plan.credits < cost {
                plan.retry = tick.saturating_add(RETRY_TICKS);
                break;
            }
            let (w, h) = factory::techno_foundation(techno);
            if !battle.can_build(node.x, node.y, w, h) {
                plan.retry = tick.saturating_add(RETRY_TICKS);
                break;
            }
            let done = tick.saturating_add(factory::ticks_for(cost));
            plan.job = Some((idx, producer_id, done));
            started = true;
            break;
        }
        if !started && !missing {
            plan.retry = tick.saturating_add(RETRY_TICKS);
        }
    }
    mission.plans = plans;
}

/// Complete due recruit factory jobs, then enqueue missing TaskForce fills.
/// House order and request order come from indexed [`Mission::recruit_production_row`].
fn update_recruit_production(
    battle: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    mission: &mut Mission,
    registered: &mut HashSet<u32>,
    tick: u32,
) {
    complete_recruit_jobs(battle, rules, meta, next_id, mission, registered, tick);
    enqueue_recruit_needs(battle, rules, meta, mission, tick);
}

fn complete_recruit_jobs(
    battle: &mut Battle,
    rules: &Rules,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    mission: &mut Mission,
    registered: &mut HashSet<u32>,
    tick: u32,
) {
    let mut jobs = mem::take(&mut mission.recruit_jobs);
    let mut keep = Vec::with_capacity(jobs.len());
    for job in jobs.drain(..) {
        if tick < job.done_tick {
            keep.push(job);
            continue;
        }
        if !owned_building_alive(battle, mission, &job.owner, job.producer_id) {
            // Producer lost: credits were never charged until exit; drop the job.
            continue;
        }
        let Some(techno) = rules.get(&job.type_id) else {
            continue;
        };
        if techno.kind == KIND_BUILDING {
            continue;
        }
        let side = mission
            .plans
            .iter()
            .find(|p| p.owner.eq_ignore_ascii_case(&job.owner))
            .map(|p| p.side)
            .unwrap_or_else(|| mission.house_effect_side(&job.owner));
        let cost = job.cost;
        let plan_credits = mission
            .plans
            .iter()
            .find(|p| p.owner.eq_ignore_ascii_case(&job.owner))
            .map(|p| p.credits);
        if plan_credits.is_some_and(|c| c < cost) {
            // Retry later when the house can pay.
            keep.push(UnitProdJob {
                done_tick: tick.saturating_add(RETRY_TICKS),
                ..job
            });
            continue;
        }
        let Some(producer) = battle.units().iter().find(|u| u.id == job.producer_id) else {
            continue;
        };
        let (px, py) = (producer.x, producer.y);
        let spawned = create_mobile(
            battle,
            Some(rules),
            meta,
            next_id,
            mission,
            registered,
            &job.type_id,
            &job.owner,
            side,
            px,
            py,
        );
        if spawned.is_some() {
            if let Some(plan) = mission
                .plans
                .iter_mut()
                .find(|p| p.owner.eq_ignore_ascii_case(&job.owner))
            {
                plan.credits = plan.credits.saturating_sub(cost);
            }
        } else {
            keep.push(UnitProdJob {
                done_tick: tick.saturating_add(RETRY_TICKS),
                ..job
            });
        }
    }
    mission.recruit_jobs = keep;
}

fn enqueue_recruit_needs(
    battle: &Battle,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    mission: &mut Mission,
    tick: u32,
) {
    // Index walk: copy one Copy row per step (short borrow). Never whole-table
    // extend_from_slice into recruit_row_scratch (E0502 vs production_rows).
    let n_rows = mission.recruit_production_row_count();
    if n_rows == 0 {
        return;
    }
    // Soft budget by plan index — ledger stays until exit; same-tick enqueue
    // cannot over-commit across rows / quantities without String map clones.
    let n_plans = mission.plans.len();
    if mission.recruit_budget_scratch.len() < n_plans {
        mission.recruit_budget_scratch.resize(n_plans, 0);
    }
    for i in 0..n_plans {
        mission.recruit_budget_scratch[i] = mission.plans[i].credits;
    }
    for job in &mission.recruit_jobs {
        if let Some(i) = plan_index_of(mission, &job.owner) {
            mission.recruit_budget_scratch[i] =
                mission.recruit_budget_scratch[i].saturating_sub(job.cost);
        }
    }
    // Factories already holding an in-flight exit stay busy (ordered lane).
    mission.recruit_busy_scratch.clear();
    for job in &mission.recruit_jobs {
        if !mission.recruit_busy_scratch.contains(&job.producer_id) {
            mission.recruit_busy_scratch.push(job.producer_id);
        }
    }
    for ri in 0..n_rows {
        let ri = mission.houses.production_row(ri);
        let Some((house_slot, type_idx, count)) = mission.recruit_production_row(ri) else {
            break;
        };
        if count == 0 {
            continue;
        }
        // Name borrow ends inside and_then; techno lives on Rules.
        let Some(techno) = mission
            .recruit_type_name(type_idx)
            .and_then(|name| rules.get(name))
        else {
            continue;
        };
        if techno.kind == KIND_BUILDING {
            continue;
        }
        let cost = techno.cost;
        let queued = {
            let Some(owner) = mission.recruit_house_for_slot(house_slot) else {
                continue;
            };
            mission
                .recruit_jobs
                .iter()
                .filter(|j| j.type_idx == type_idx && j.owner.eq_ignore_ascii_case(owner))
                .count()
        };
        let missing = usize::from(count).saturating_sub(queued);
        for _ in 0..missing {
            let Some(plan_i) = ({
                let Some(owner) = mission.recruit_house_for_slot(house_slot) else {
                    break;
                };
                plan_index_of(mission, owner)
            }) else {
                break;
            };
            let budget = mission.recruit_budget_scratch.get(plan_i).copied().unwrap_or(0);
            if cost > 0 && budget < cost {
                break;
            }
            // Same-house factory only; skip producers already waiting to exit.
            // Take busy buffer so find_* can shared-borrow mission + house key.
            let mut busy = std::mem::take(&mut mission.recruit_busy_scratch);
            let producer = {
                let Some(owner) = mission.recruit_house_for_slot(house_slot) else {
                    mission.recruit_busy_scratch = busy;
                    break;
                };
                find_product_producer_free(
                    battle,
                    meta,
                    mission,
                    owner,
                    rules,
                    techno,
                    &busy,
                )
            };
            let Some(producer_id) = producer else {
                mission.recruit_busy_scratch = busy;
                break;
            };
            // Own names only for a real enqueue; fail closed before committing lane.
            let Some(owner) = mission.recruit_house_for_slot(house_slot).map(str::to_owned) else {
                mission.recruit_busy_scratch = busy;
                break;
            };
            let Some(type_id) = mission.recruit_type_name(type_idx).map(str::to_owned) else {
                mission.recruit_busy_scratch = busy;
                break;
            };
            busy.push(producer_id);
            mission.recruit_busy_scratch = busy;
            mission.recruit_budget_scratch[plan_i] = budget.saturating_sub(cost);
            let done = tick.saturating_add(factory::ticks_for(cost));
            mission.houses.started(house_slot, type_idx);
            mission.recruit_jobs.push(UnitProdJob {
                owner,
                type_id,
                type_idx,
                producer_id,
                done_tick: done,
                cost,
            });
        }
    }
}

fn plan_index_of(mission: &Mission, owner: &str) -> Option<usize> {
    mission
        .plans
        .iter()
        .position(|p| p.owner.eq_ignore_ascii_case(owner))
}

/// Push mission preferred cells / quarry type + house alliances into sim diplomacy.
/// Cell packing is always `y * 1000 + x` (CellTags), never map width.
fn sync_house_diplomacy(battle: &mut Battle, mission: &Mission) {
    let houses = mission.diplomacy_sync_houses();
    for (owner, side) in &houses {
        sync_house_preferred(battle, mission, owner, *side);
    }
    // Dynamic allies among scripted houses (MakeAlly / MakeEnemy).
    let n = houses.len();
    for i in 0..n {
        for j in (i + 1)..n {
            let (ref a_owner, a_side) = houses[i];
            let (ref b_owner, b_side) = houses[j];
            if a_side == b_side {
                continue;
            }
            let want = mission.houses_allied(a_owner, b_owner);
            let have = battle.allied(a_side, b_side);
            if want && !have {
                let _ = battle.set_campaign_alliance(a_side, b_side, true);
            } else if !want && have {
                // Do not break legacy player↔ally (sides 0/2) without an overlay pair.
                let _ = battle.set_campaign_alliance(a_side, b_side, false);
            }
        }
    }
}

fn sync_house_preferred(battle: &mut Battle, mission: &Mission, owner: &str, side: u8) {
    // Action 35 PreferredTarget quarry type.
    battle.set_preferred_target(side, mission.preferred_target_type(owner));
    // Actions 135 / 136: preferred cell only — never fall back to base center.
    match mission.preferred_target_cell(owner) {
        Some(cell) => {
            let (x, y) = Mission::preferred_cell_xy(cell);
            battle.set_preferred_target_cell(side, Some((x, y)));
        }
        None => {
            battle.set_preferred_target_cell(side, None);
        }
    }
    // Action 137: alternate base center, stored separately from preferred cell.
    match mission.base_center_cell(owner) {
        Some(cell) => {
            let (x, y) = Mission::preferred_cell_xy(cell);
            battle.set_base_center_cell(side, Some((x, y)));
        }
        None => {
            battle.set_base_center_cell(side, None);
        }
    }
}

fn node_present(
    battle: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    mission: &Mission,
    owner: &str,
    node: &BaseNode,
) -> bool {
    for unit in battle.units() {
        if unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        if unit.x != node.x || unit.y != node.y {
            continue;
        }
        if !mission.owns(unit.id, owner) {
            continue;
        }
        let Some(tid) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        if tid.eq_ignore_ascii_case(&node.type_id) {
            return true;
        }
    }
    false
}

fn find_producer(
    battle: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    mission: &Mission,
    owner: &str,
    rules: &Rules,
) -> Option<u32> {
    for unit in battle.units() {
        if unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        if !mission.owns(unit.id, owner) {
            continue;
        }
        let Some(tid) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        if rules
            .get(tid)
            .is_some_and(|t| t.factory.eq_ignore_ascii_case(FACTORY_BUILDING))
        {
            return Some(unit.id);
        }
    }
    None
}

/// Same-house factory whose `Factory=` class matches the product's required class.
fn find_product_producer(
    battle: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    mission: &Mission,
    owner: &str,
    rules: &Rules,
    product: &crate::rules::Techno,
) -> Option<u32> {
    find_product_producer_free(battle, meta, mission, owner, rules, product, &[])
}

/// Like [`find_product_producer`], skipping producers already holding an exit job.
fn find_product_producer_free(
    battle: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    mission: &Mission,
    owner: &str,
    rules: &Rules,
    product: &crate::rules::Techno,
    busy: &[u32],
) -> Option<u32> {
    let need = product.factory.as_str();
    if need.is_empty() {
        return None;
    }
    let mut best: Option<u32> = None;
    for unit in battle.units() {
        if unit.hp <= 0 || unit.kind != KIND_BUILDING {
            continue;
        }
        if busy.iter().any(|&id| id == unit.id) {
            continue;
        }
        if !mission.owns(unit.id, owner) {
            continue;
        }
        let Some(tid) = meta.get(&unit.id).and_then(|m| m.type_id.as_deref()) else {
            continue;
        };
        let Some(producer) = rules.get(tid) else {
            continue;
        };
        if !producer.factory.eq_ignore_ascii_case(need) {
            continue;
        }
        // Lowest id wins — stable lane order; no foreign fallback.
        best = Some(match best {
            Some(id) if id < unit.id => id,
            _ => unit.id,
        });
    }
    best
}

fn building_producer_ok(
    battle: &Battle,
    meta: &HashMap<u32, UnitMeta>,
    mission: &Mission,
    owner: &str,
    producer_id: u32,
    rules: &Rules,
) -> bool {
    if !owned_building_alive(battle, mission, owner, producer_id) {
        return false;
    }
    let Some(tid) = meta.get(&producer_id).and_then(|m| m.type_id.as_deref()) else {
        return false;
    };
    rules
        .get(tid)
        .is_some_and(|t| t.factory.eq_ignore_ascii_case(FACTORY_BUILDING))
}

fn owned_building_alive(
    battle: &Battle,
    mission: &Mission,
    owner: &str,
    producer_id: u32,
) -> bool {
    let Some(unit) = battle.units().iter().find(|u| u.id == producer_id) else {
        return false;
    };
    if unit.hp <= 0 || unit.kind != KIND_BUILDING {
        return false;
    }
    mission.owns(producer_id, owner)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};

    use rera21_sim::battle::{KIND_BASE, Unit, default_hp};

    use super::super::{Battle, Rules, UnitMeta};
    use super::{find_product_producer, find_product_producer_free};
    use crate::mission::{Mission, Sections};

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

    fn unit(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: default_hp(kind),
            kind,
        }
    }

    fn dual_house_mission() -> Mission {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            (
                "Greece",
                &[
                    ("Country", "Greeks"),
                    ("Allies", "Greece"),
                    ("Credits", "50"),
                    ("NodeCount", "1"),
                    ("000", "GAPOWR,1,1"),
                ],
            ),
            (
                "Soviets",
                &[
                    ("Country", "Russians"),
                    ("Allies", "Soviets"),
                    ("Credits", "50"),
                    ("NodeCount", "1"),
                    ("000", "NAPOWR,8,8"),
                ],
            ),
            ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,13,0,99")]),
            ("Actions", &[("trig", "1,0,0,0,0,0,0,0,0")]),
        ]);
        let mut mission = Mission::new(&secs);
        mission.configure_world(None, &BTreeMap::new());
        mission
    }

    fn barracks_rules() -> Rules {
        Rules::new(&sections(&[
            ("InfantryTypes", &[("0", "E1")]),
            (
                "E1",
                &[
                    ("Strength", "100"),
                    ("Cost", "200"),
                    ("Sight", "5"),
                    ("Factory", "InfantryType"),
                ],
            ),
            ("BuildingTypes", &[("0", "GAPILE"), ("1", "NAHAND")]),
            (
                "GAPILE",
                &[
                    ("Strength", "500"),
                    ("Cost", "500"),
                    ("Sight", "4"),
                    ("Factory", "InfantryType"),
                ],
            ),
            (
                "NAHAND",
                &[
                    ("Strength", "500"),
                    ("Cost", "500"),
                    ("Sight", "4"),
                    ("Factory", "InfantryType"),
                ],
            ),
        ]))
    }

    #[test]
    fn cross_faction_factory_is_not_borrowed() {
        let mut mission = dual_house_mission();
        mission.register_owner(1, "Greece");
        mission.register_owner(2, "Soviets");
        let mut battle = Battle::new(
            16,
            16,
            vec![
                unit(1, 0, KIND_BASE, 2, 2), // Allied barracks
                unit(2, 1, KIND_BASE, 9, 9), // Soviet barracks
            ],
            vec![false; 256],
        );
        battle.set_campaign(true);
        let rules = barracks_rules();
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("GAPILE".into()),
                max_hp: Some(500),
                sight: Some(4),
            },
        );
        meta.insert(
            2,
            UnitMeta {
                type_id: Some("NAHAND".into()),
                max_hp: Some(500),
                sight: Some(4),
            },
        );
        let e1 = rules.get("E1").expect("E1");
        // Soviets must use NAHAND (id 2), never Greece GAPILE (id 1).
        let got = find_product_producer(&battle, &meta, &mission, "Soviets", &rules, e1);
        assert_eq!(got, Some(2));
        let allied = find_product_producer(&battle, &meta, &mission, "Greece", &rules, e1);
        assert_eq!(allied, Some(1));
        assert_ne!(got, allied);
    }

    #[test]
    fn ledger_without_nodes_keeps_credits_for_recruit_pay() {
        let secs = sections(&[
            ("Basic", &[("Player", "Greece")]),
            (
                "Greece",
                &[("Country", "Greeks"), ("Allies", "Greece"), ("Credits", "10")],
            ),
            (
                "Soviets",
                &[
                    ("Country", "Russians"),
                    ("Allies", "Soviets"),
                    ("Credits", "80"),
                    // No NodeCount — ledger-only plan funds factory exits.
                ],
            ),
            ("Houses", &[("0", "Greece"), ("1", "Soviets")]),
            ("Triggers", &[("trig", "Greece,<none>,n,0,1,1,1,0")]),
            ("Events", &[("trig", "1,13,0,99")]),
            ("Actions", &[("trig", "1,0,0,0,0,0,0,0,0")]),
        ]);
        let mission = Mission::new(&secs);
        let soviet = mission
            .plans
            .iter()
            .find(|p| p.owner == "SOVIETS")
            .expect("NodeCount-less AI must still have a ledger plan");
        assert!(soviet.nodes.is_empty());
        assert_eq!(soviet.credits, 8000);
        assert!(!soviet.enabled);
    }

    #[test]
    fn busy_factory_is_skipped_for_second_exit() {
        let mut mission = dual_house_mission();
        mission.register_owner(2, "Soviets");
        mission.register_owner(5, "Soviets");
        let mut battle = Battle::new(
            16,
            16,
            vec![
                unit(2, 1, KIND_BASE, 9, 9),
                unit(5, 1, KIND_BASE, 10, 10),
            ],
            vec![false; 256],
        );
        battle.set_campaign(true);
        let rules = barracks_rules();
        let mut meta = HashMap::new();
        meta.insert(
            2,
            UnitMeta {
                type_id: Some("NAHAND".into()),
                max_hp: Some(500),
                sight: Some(4),
            },
        );
        meta.insert(
            5,
            UnitMeta {
                type_id: Some("NAHAND".into()),
                max_hp: Some(500),
                sight: Some(4),
            },
        );
        let e1 = rules.get("E1").expect("E1");
        let first = find_product_producer(&battle, &meta, &mission, "Soviets", &rules, e1);
        assert_eq!(first, Some(2));
        let second =
            find_product_producer_free(&battle, &meta, &mission, "Soviets", &rules, e1, &[2]);
        assert_eq!(second, Some(5), "free lane must take the next same-house factory");
        let none =
            find_product_producer_free(&battle, &meta, &mission, "Soviets", &rules, e1, &[2, 5]);
        assert!(none.is_none());
    }
}
