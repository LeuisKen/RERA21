//! Resolve transfers in discharge order, before any house issues fresh orders.
use super::{
    Battle, Factory, HashMap, KIND_BASE, Mission, Rules, SIDE_PLAYER, UnitMeta, facilities,
    opponent::Opponent,
};
use rera21_sim::battle::{BuildingUse, ControlChange};

pub(super) fn advance(
    battle: &mut Battle,
    rules: &Rules,
    mut mission: Option<&mut Mission>,
    opponents: &[Opponent],
    factory: &Factory,
    grid: &facilities::Facilities,
    meta: &HashMap<u32, UnitMeta>,
) {
    while let Some(change) = battle.next_control_change() {
        if let Some(mission) = mission.as_deref_mut() {
            mission.detach_orders(&[change.unit]);
        }
        let Some(roll) = change.roll else { continue };
        let units = battle.units();
        let Ok(i) = units.binary_search_by_key(&change.unit, |u| u.id) else {
            continue;
        };
        let unit = units[i];
        if unit.hp <= 0 || unit.side != change.side || unit.kind == KIND_BASE {
            continue;
        }
        // A released unit draws against the former controller's house,
        // even when the receiving house has a different treasury.
        let controller = opponents
            .iter()
            .find(|o| o.side() == change.controller_side);
        let (money, powered) = if change.controller_side == SIDE_PLAYER {
            (battle.credits(), factory.power_balance() >= 0)
        } else if let Some(mission) = mission.as_deref() {
            campaign_resources(battle, mission, rules, meta, grid, change)
        } else if let Some(owner) = controller {
            (owner.credits(), owner.grid_online())
        } else {
            (0, true)
        };
        let team = if let Some(mission) = mission.as_deref() {
            mission.capture_decision(change.controller)
        } else {
            controller.map_or(0, |o| o.capture_decision(change.controller, rules))
        };
        let Some(choice) = rules.general.capture_policy.decide(
            money,
            powered,
            change.hp,
            change.strength,
            roll,
            team,
        ) else {
            continue;
        };
        // Joining the controlling team requires the same owner. These
        // notifications are actual changes of house, so it cannot accept.
        let destination = match choice {
            2 => Some(BuildingUse::Grinder),
            3 => Some(BuildingUse::BioReactor),
            5 => continue,
            _ => None,
        };
        if let Some(kind) = destination
            && battle.seek_control_facility(unit.id, kind)
        {
            continue;
        }
        battle.hunt_after_control(unit.id);
    }
}

/// Campaign ledgers are separate even when two houses share a tactical side.
/// Inspect generators only at a transfer, after casualties and ownership changes.
fn campaign_resources(
    battle: &Battle,
    mission: &Mission,
    rules: &Rules,
    meta: &HashMap<u32, UnitMeta>,
    grid: &facilities::Facilities,
    change: ControlChange,
) -> (u32, bool) {
    let slot = change.controller_house;
    let funds = mission
        .plans
        .iter()
        .find(|p| {
            slot.map_or(p.side == change.controller_side, |i| {
                mission.production_house_slot(&p.owner) == Some(i as usize)
            })
        })
        .map_or(0, |p| p.credits);
    let mut balance = 0i64;
    for (ui, u) in battle.units().iter().enumerate() {
        if u.side != change.controller_side
            || u.kind != KIND_BASE
            || u.hp <= 0
            || slot.is_some_and(|i| battle.mission_house(u.id) != Some(i))
            || !battle.is_building_turned_on(u.id)
        {
            continue;
        }
        let Some(unit) = meta.get(&u.id) else {
            continue;
        };
        let Some(kind) = unit.type_id.as_deref().and_then(|id| rules.get(id)) else {
            continue;
        };
        let net = if kind.power > 0 {
            if grid.absorber_loaded(u.id, meta).is_some() {
                grid.absorb_power_output(battle, meta, u.id)
            } else {
                facilities::facility_scaled_power(
                    kind.power,
                    0,
                    battle.grid_health(ui),
                    unit.max_hp.unwrap_or(u.hp),
                )
            }
        } else {
            kind.power
        };
        balance += i64::from(net);
    }
    (funds, balance >= 0)
}
