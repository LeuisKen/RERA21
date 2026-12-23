//! Assemble preloaded flights before placing their carriers on the map.

use super::{
    Arrival, Battle, HashMap, HashSet, KIND_BASE, MOBILITY_FLY, Mission, Rules, Unit, UnitMeta,
    advance_next_id, bindings, configure_techno, techno_spawn_mobility,
};
use rera21_sim::battle::KIND_TANK;

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_loaded(
    battle: &mut Battle,
    rules: &Rules,
    unit_meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    mission: &mut Mission,
    mut registered: Option<&mut HashSet<u32>>,
    bindings: &mut bindings::SessionBindings,
    lines: &[Arrival],
) -> bool {
    let Some(first) = lines.first() else {
        return false;
    };
    // A Full team with ground transports, other flyers or surplus ground
    // members keeps the normal mixed-team placement and boarding rules.
    let mut carrier = None;
    let mut seats = 0u32;
    let mut largest = 0;
    for line in lines {
        let Some(t) = rules.get(&line.type_id) else {
            return false;
        };
        if t.strength <= 0
            || t.kind == KIND_BASE
            || line.side != first.side
            || line.owner != first.owner
            || line.count == 0
        {
            return false;
        }
        if techno_spawn_mobility(t) == MOBILITY_FLY {
            if t.kind != KIND_TANK
                || t.passengers == 0
                || !t
                    .jumpjet
                    .is_some_and(|j| !j.balloon_hover && !j.deploy_to_land)
            {
                return false;
            }
            carrier = Some(t);
        } else {
            if t.passengers != 0 || t.size == 0 {
                return false;
            }
            largest = largest.max(t.size);
            seats = seats.saturating_add(u32::from(line.count) * u32::from(t.size));
        }
    }
    let Some(host) = carrier else {
        return false;
    };
    if seats == 0 || largest > host.size_limit || seats > u32::from(host.passengers) {
        return false;
    }

    // Object IDs and voice choices follow task-force order even when the
    // carrier precedes its riders. No row may consume another member's ID.
    let mut cursor = *next_id;
    let mut members = Vec::new();
    let mut types = Vec::new();
    for line in lines {
        let t = rules.get(&line.type_id).expect("checked task force member");
        for _ in 0..line.count {
            if !advance_next_id(battle, unit_meta, &mut cursor) {
                return false;
            }
            let unit = Unit {
                id: cursor,
                side: line.side,
                kind: t.kind,
                x: line.x,
                y: line.y,
                hp: t.strength,
            };
            members.push((unit, techno_spawn_mobility(t)));
            types.push(t);
            cursor += 1;
        }
    }
    let spawned = battle.reinforce_loaded_flight(&members, |battle, index| {
        let (unit, mobility) = members[index];
        let t = types[index];
        unit_meta.insert(
            unit.id,
            UnitMeta {
                type_id: Some(t.id.clone()),
                max_hp: Some(t.strength),
                sight: Some(t.sight),
            },
        );
        let _ = configure_techno(battle, unit.id, t);
        if !first.owner.is_empty() {
            mission.bind_battle_owner(battle, unit.id, &first.owner);
            if let Some(registered) = registered.as_deref_mut() {
                registered.insert(unit.id);
            }
        }
        // Roster synchronization only sees the aircraft. Complete the
        // passenger's ability row here before moving it into the hold.
        if mobility != MOBILITY_FLY && bindings.is_live() {
            let _ = bindings.bind_unit(battle, Some(rules), unit_meta, unit.id);
        }
    });
    if spawned {
        for (unit, _) in members {
            mission.bind_arrival(first.group, unit.id);
        }
        *next_id = cursor;
    }
    spawned
}
