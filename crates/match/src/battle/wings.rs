//! Carrier wing sortie queue: launch, ammo via real shots, return, dock, reload, regen.
//! Hangar is a compact queue — sortie pops the front pad (takeoff frees a slot),
//! dock appends at the rear (return reclaim). Zero-ammo head blocks later pads.
//! Non-missile hangar uses one host-shared reload countdown (+1 ammo per cycle).
//! Host loss starts crash descent on live craft (sim `begin_crash`); missile
//! pause/tilt/raise live on craft via `begin_missile_stage`.

use std::collections::{BTreeMap, HashMap, btree_map::Entry};

use rera21_sim::battle::{AirLaunch, Battle, MOBILITY_FLY, Unit};

use super::{MAX_UNITS, UnitMeta, advance_next_id, configure_techno};
use crate::rules::{Rules, WingRules};

/// Hard cap on simultaneous craft per host.
const MAX_WING_SLOTS: u8 = 8;
const MAX_WING: usize = MAX_WING_SLOTS as usize;
/// Re-issue `sortie_attack` toward the carrier target this often while outbound.
const TARGET_REFRESH: u32 = 8;
/// Force return if a craft stays out this long (stuck / unreachable).
const SORTIE_TIMEOUT: u32 = 300;
/// Force dock + regen if still returning this long after launch (blocked path home).
const RETURN_FORCE_RECOVER: u32 = 1800;

/// Per-session wing lifecycle. Caller runs this immediately after each `Battle::tick`.
#[derive(Default)]
pub(super) struct Wings {
    /// Living carriers keyed by host id (BTree for stable launch / scan order).
    carriers: BTreeMap<u32, Carrier>,
    /// Craft mid crash descent after host loss; meta cleared when they die.
    crashing: Vec<u32>,
    /// Test-only launch injection (combat `air_launches` remain the production path).
    #[cfg(test)]
    test_launches: Vec<AirLaunch>,
}

struct Carrier {
    aircraft: String,
    ammo_max: u8,
    reload: u16,
    regen: u16,
    /// Host-shared hangar reload countdown; `None` while empty.
    next_reload: Option<u16>,
    /// Docked hangar queue ammo (index 0 = sortie head).
    hangar: [u8; MAX_WING],
    hangar_len: u8,
    air: [Airborne; MAX_WING],
    air_len: u8,
    regen_left: [u16; MAX_WING],
    regen_len: u8,
    capacity: u8,
    /// Latest AirLaunch target for refresh / validity checks.
    target: u32,
}

#[derive(Clone, Copy, Debug)]
struct Airborne {
    craft: u32,
    ammo: u8,
    launched: u32,
    returning: bool,
    last_refresh: u32,
    /// True while pause/tilt/raise staging blocks Attack.
    staging: bool,
}

impl Wings {
    /// Advance reload/regen, honour launch requests, drive airborne craft, dock, and reap.
    pub(super) fn tick(
        &mut self,
        battle: &mut Battle,
        rules: Option<&Rules>,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
    ) {
        let tick = battle.tick_count();
        #[cfg(test)]
        let has_launch = !battle.air_launches().is_empty() || !self.test_launches.is_empty();
        #[cfg(not(test))]
        let has_launch = !battle.air_launches().is_empty();
        if !has_launch && self.carriers.is_empty() && self.crashing.is_empty() {
            return;
        }

        self.reap_crashing(battle, meta);
        self.decay_cooldowns();
        self.reap_hosts(battle, meta);

        #[cfg(test)]
        {
            if has_launch {
                let mut launches = battle.air_launches().to_vec();
                launches.append(&mut self.test_launches);
                for launch in launches {
                    self.handle_launch(battle, rules, meta, next_id, launch, tick);
                }
            }
        }
        #[cfg(not(test))]
        {
            if has_launch {
                let launches = battle.air_launches().to_vec();
                for launch in launches {
                    self.handle_launch(battle, rules, meta, next_id, launch, tick);
                }
            }
        }

        self.drive_airborne(battle, meta, tick);
    }

    fn decay_cooldowns(&mut self) {
        for carrier in self.carriers.values_mut() {
            let ammo_max = carrier.ammo_max;
            let reload_rate = carrier.reload;

            // Regen clocks: finished pads append full ammo at hangar rear.
            let mut keep = 0u8;
            for i in 0..carrier.regen_len {
                let left = carrier.regen_left[i as usize].saturating_sub(1);
                if left == 0 {
                    hangar_push(carrier, ammo_max);
                } else {
                    carrier.regen_left[keep as usize] = left;
                    keep = keep.saturating_add(1);
                }
            }
            carrier.regen_len = keep;

            // Non-missile hangar: one shared countdown; +1 each non-full docked craft.
            if carrier.hangar_len > 0 {
                let left = {
                    let ticks = carrier.next_reload.get_or_insert(reload_rate);
                    if *ticks > 0 {
                        *ticks = ticks.saturating_sub(1);
                    }
                    *ticks
                };
                if left == 0 {
                    for i in 0..carrier.hangar_len as usize {
                        if carrier.hangar[i] < ammo_max {
                            carrier.hangar[i] = carrier.hangar[i].saturating_add(1);
                        }
                    }
                    carrier.next_reload = Some(reload_rate);
                }
            } else {
                carrier.next_reload = None;
            }
        }
    }

    fn reap_crashing(&mut self, battle: &Battle, meta: &mut HashMap<u32, UnitMeta>) {
        if self.crashing.is_empty() {
            return;
        }
        let mut keep = Vec::new();
        for id in self.crashing.drain(..) {
            if unit_alive(battle, id) {
                keep.push(id);
            } else {
                meta.remove(&id);
            }
        }
        self.crashing = keep;
    }

    fn reap_hosts(&mut self, battle: &mut Battle, meta: &mut HashMap<u32, UnitMeta>) {
        let mut drop_hosts = Vec::new();
        for (&host, carrier) in &self.carriers {
            if host_usable(battle, host) {
                continue;
            }
            // Mother-ship lost: airborne craft crash-descend; dock only if crash refused.
            let mut dock = Vec::new();
            for slot in &carrier.air[..carrier.air_len as usize] {
                let craft = slot.craft;
                if !unit_alive(battle, craft) {
                    meta.remove(&craft);
                    continue;
                }
                if battle.is_crashing(craft) {
                    self.crashing.push(craft);
                    continue;
                }
                if battle.begin_crash(craft, 0) {
                    self.crashing.push(craft);
                    continue;
                }
                dock.push(craft);
            }
            if !dock.is_empty() {
                battle.dock_sorties(&dock);
                for id in &dock {
                    meta.remove(id);
                }
            }
            drop_hosts.push(host);
        }
        for host in drop_hosts {
            self.carriers.remove(&host);
        }
    }

    fn handle_launch(
        &mut self,
        battle: &mut Battle,
        rules: Option<&Rules>,
        meta: &mut HashMap<u32, UnitMeta>,
        next_id: &mut u32,
        launch: AirLaunch,
        tick: u32,
    ) {
        if !host_usable(battle, launch.host) {
            return;
        }
        if let Entry::Vacant(slot) = self.carriers.entry(launch.host) {
            let Some(wing) = wing_rules(rules, meta, launch.host) else {
                return;
            };
            let Some(carrier) = Carrier::from_wing(&wing, launch.target) else {
                return;
            };
            let _ = battle.configure_wing(launch.host, wing.slots);
            slot.insert(carrier);
        }
        let Some(carrier) = self.carriers.get_mut(&launch.host) else {
            return;
        };
        carrier.target = launch.target;

        // Hangar queue: front is head; zero ammo does not skip past it.
        if carrier.hangar_len == 0 || carrier.hangar[0] == 0 {
            return;
        }

        let Some(host_pos) = unit_pos(battle, launch.host) else {
            return;
        };
        let Some(side) = unit_side(battle, launch.host) else {
            return;
        };
        let aircraft = carrier.aircraft.clone();
        let ammo_max = carrier.ammo_max;

        while carrier.hangar_len > 0 && carrier.hangar[0] > 0 {
            let occupied = battle.units().len().saturating_add(battle.carried_count());
            if occupied >= MAX_UNITS {
                break;
            }
            let Some(ammo) = hangar_pop_front(carrier) else {
                break;
            };
            let Some(craft) = spawn_craft(battle, rules, meta, next_id, &aircraft, side, host_pos)
            else {
                // Spawn failed — restore pad at hangar front so ammo is not lost.
                hangar_push_front(carrier, ammo);
                break;
            };
            // Bind before Attack so a failed engage still has sortie_home for dock.
            if !battle.bind_sortie(craft, launch.host) {
                meta.remove(&craft);
                hangar_push_front(carrier, ammo);
                continue;
            }
            let pad_ammo = ammo.clamp(1, ammo_max);
            // Crashable wingmen + sim ammo overlay (return / takeoff gates).
            let _ = battle.configure_craft(craft, pad_ammo, ammo_max, true);
            // MissileSpawn craft: pause → tilt → optional raise before Attack.
            let staging = if let Some((pause, tilt, raise)) =
                rules.and_then(|r| r.missile_staging_for(&aircraft))
            {
                battle.begin_missile_stage(craft, pause, tilt, raise)
            } else {
                false
            };
            if !staging {
                if !battle.sortie_may_takeoff(craft) {
                    battle.dock_sorties(&[craft]);
                    meta.remove(&craft);
                    hangar_push_front(carrier, ammo);
                    continue;
                }
                if !battle.sortie_attack(craft, launch.host, launch.target) {
                    battle.dock_sorties(&[craft]);
                    meta.remove(&craft);
                    hangar_push_front(carrier, ammo);
                    continue;
                }
            }
            if !air_push(
                carrier,
                Airborne {
                    craft,
                    ammo: pad_ammo,
                    launched: tick,
                    returning: false,
                    last_refresh: tick,
                    staging,
                },
            ) {
                battle.dock_sorties(&[craft]);
                meta.remove(&craft);
                hangar_push_front(carrier, ammo);
                break;
            }
        }
    }

    fn drive_airborne(
        &mut self,
        battle: &mut Battle,
        meta: &mut HashMap<u32, UnitMeta>,
        tick: u32,
    ) {
        if self.carriers.is_empty() {
            return;
        }
        debug_assert!(
            battle.shots().windows(2).all(|w| w[0].from <= w[1].from),
            "battle.shots() must stay ordered by launcher id"
        );

        let hosts: Vec<u32> = self.carriers.keys().copied().collect();
        for host in hosts {
            let Some(carrier) = self.carriers.get_mut(&host) else {
                continue;
            };
            let target = carrier.target;
            let regen = carrier.regen;
            let ammo_max = carrier.ammo_max;
            let host_pos = unit_pos(battle, host);
            let host_ok = host_usable(battle, host);

            let mut dock_ids = Vec::new();
            let mut clear_meta = Vec::new();
            // Stack buffers: docked ammo (hangar rear) and regen timers; compact air in place.
            let mut dock_ammo = [0u8; MAX_WING];
            let mut dock_ammo_len = 0usize;
            let mut to_regen = [0u16; MAX_WING];
            let mut to_regen_len = 0usize;
            let mut keep = [Airborne {
                craft: 0,
                ammo: 0,
                launched: 0,
                returning: false,
                last_refresh: 0,
                staging: false,
            }; MAX_WING];
            let mut keep_len = 0usize;

            for mut slot in carrier.air[..carrier.air_len as usize].iter().copied() {
                let craft_id = slot.craft;

                if !unit_alive(battle, craft_id) || battle.is_controlled(craft_id) {
                    if unit_alive(battle, craft_id) {
                        dock_ids.push(craft_id);
                    }
                    clear_meta.push(craft_id);
                    if to_regen_len < MAX_WING {
                        to_regen[to_regen_len] = regen;
                        to_regen_len += 1;
                    }
                    continue;
                }
                if !host_ok {
                    dock_ids.push(craft_id);
                    clear_meta.push(craft_id);
                    if to_regen_len < MAX_WING {
                        to_regen[to_regen_len] = regen;
                        to_regen_len += 1;
                    }
                    continue;
                }

                if battle.is_crashing(craft_id) {
                    // Crash descent owns the craft; drop from hangar tracking.
                    clear_meta.push(craft_id);
                    if to_regen_len < MAX_WING {
                        to_regen[to_regen_len] = regen;
                        to_regen_len += 1;
                    }
                    continue;
                }

                // Finish missile staging → first Attack.
                if slot.staging {
                    if battle.missile_ready(craft_id) {
                        let _ = battle.clear_missile_stage(craft_id);
                        slot.staging = false;
                        if battle.sortie_may_takeoff(craft_id)
                            && battle.sortie_attack(craft_id, host, target)
                        {
                            slot.last_refresh = tick;
                        } else {
                            slot.returning = true;
                            let _ = battle.sortie_return(craft_id);
                        }
                    } else if tick.saturating_sub(slot.launched) >= SORTIE_TIMEOUT {
                        slot.staging = false;
                        slot.returning = true;
                        let _ = battle.sortie_return(craft_id);
                    }
                    if keep_len < MAX_WING {
                        keep[keep_len] = slot;
                        keep_len += 1;
                    }
                    continue;
                }

                let n = shots_from_count(battle.shots(), craft_id);
                if n > 0 {
                    let spent = n.min(u32::from(u8::MAX)) as u8;
                    slot.ammo = slot.ammo.saturating_sub(spent);
                    let _ = battle.spend_craft_ammo(craft_id, spent);
                }

                let target_ok = target_attackable(battle, host, target);
                if !slot.returning {
                    if slot.ammo == 0
                        || !target_ok
                        || tick.saturating_sub(slot.launched) >= SORTIE_TIMEOUT
                    {
                        slot.returning = true;
                        let _ = battle.sortie_return(craft_id);
                    } else if tick.saturating_sub(slot.last_refresh) >= TARGET_REFRESH {
                        if battle.sortie_may_takeoff(craft_id)
                            && battle.sortie_attack(craft_id, host, target)
                        {
                            slot.last_refresh = tick;
                        } else {
                            slot.returning = true;
                            let _ = battle.sortie_return(craft_id);
                        }
                    }
                } else {
                    // Prefer explicit pad land when near home; else re-issue return Move.
                    if let (Some((hx, hy)), Some((cx, cy))) = (host_pos, unit_pos(battle, craft_id))
                    {
                        if chebyshev(hx, hy, cx, cy) > 1 {
                            let _ = battle.sortie_land(craft_id, hx, hy);
                        }
                    } else {
                        let _ = battle.sortie_return(craft_id);
                    }
                }

                if slot.returning {
                    if tick.saturating_sub(slot.launched) >= RETURN_FORCE_RECOVER {
                        dock_ids.push(craft_id);
                        clear_meta.push(craft_id);
                        if to_regen_len < MAX_WING {
                            to_regen[to_regen_len] = regen;
                            to_regen_len += 1;
                        }
                        continue;
                    }
                    if let (Some((hx, hy)), Some((cx, cy))) = (host_pos, unit_pos(battle, craft_id))
                    {
                        if chebyshev(hx, hy, cx, cy) <= 1 {
                            dock_ids.push(craft_id);
                            clear_meta.push(craft_id);
                            // Keep remaining ammo; push hangar rear (shared countdown resumes).
                            if dock_ammo_len < MAX_WING {
                                dock_ammo[dock_ammo_len] = slot.ammo;
                                dock_ammo_len += 1;
                            }
                            continue;
                        }
                    }
                }

                if keep_len < MAX_WING {
                    keep[keep_len] = slot;
                    keep_len += 1;
                }
            }

            carrier.air[..keep_len].copy_from_slice(&keep[..keep_len]);
            carrier.air_len = keep_len as u8;
            for &ammo in &dock_ammo[..dock_ammo_len] {
                hangar_push(carrier, ammo);
            }
            for &left in &to_regen[..to_regen_len] {
                if left == 0 {
                    hangar_push(carrier, ammo_max);
                } else if (carrier.regen_len as usize) < MAX_WING {
                    carrier.regen_left[carrier.regen_len as usize] = left;
                    carrier.regen_len = carrier.regen_len.saturating_add(1);
                }
            }
            debug_assert!(
                carrier
                    .hangar_len
                    .saturating_add(carrier.air_len)
                    .saturating_add(carrier.regen_len)
                    <= carrier.capacity
            );

            if !dock_ids.is_empty() {
                dock_ids.sort_unstable();
                dock_ids.dedup();
                battle.dock_sorties(&dock_ids);
            }
            for id in clear_meta {
                meta.remove(&id);
            }
        }
    }
}

impl Carrier {
    fn from_wing(wing: &WingRules, target: u32) -> Option<Self> {
        let count = wing.count.clamp(1, MAX_WING_SLOTS);
        let ammo_max = wing.ammo.clamp(1, MAX_WING_SLOTS);
        if wing.aircraft.trim().is_empty() {
            return None;
        }
        let mut hangar = [0u8; MAX_WING];
        hangar[..count as usize].fill(ammo_max);
        Some(Self {
            aircraft: wing.aircraft.clone(),
            ammo_max,
            reload: wing.reload,
            regen: wing.regen,
            next_reload: None,
            hangar,
            hangar_len: count,
            air: [Airborne {
                craft: 0,
                ammo: 0,
                launched: 0,
                returning: false,
                last_refresh: 0,
                staging: false,
            }; MAX_WING],
            air_len: 0,
            regen_left: [0u16; MAX_WING],
            regen_len: 0,
            capacity: count,
            target,
        })
    }
}

fn hangar_pop_front(carrier: &mut Carrier) -> Option<u8> {
    if carrier.hangar_len == 0 {
        return None;
    }
    let ammo = carrier.hangar[0];
    let n = carrier.hangar_len as usize;
    for i in 1..n {
        carrier.hangar[i - 1] = carrier.hangar[i];
    }
    carrier.hangar_len -= 1;
    Some(ammo)
}

fn hangar_push_front(carrier: &mut Carrier, ammo: u8) {
    let n = carrier.hangar_len as usize;
    if n >= MAX_WING {
        return;
    }
    for i in (0..n).rev() {
        carrier.hangar[i + 1] = carrier.hangar[i];
    }
    carrier.hangar[0] = ammo;
    carrier.hangar_len += 1;
}

fn hangar_push(carrier: &mut Carrier, ammo: u8) {
    let i = carrier.hangar_len as usize;
    if i >= MAX_WING {
        return;
    }
    carrier.hangar[i] = ammo;
    carrier.hangar_len += 1;
}

fn air_push(carrier: &mut Carrier, slot: Airborne) -> bool {
    let i = carrier.air_len as usize;
    if i >= MAX_WING {
        return false;
    }
    carrier.air[i] = slot;
    carrier.air_len += 1;
    true
}

fn wing_rules(
    rules: Option<&Rules>,
    meta: &HashMap<u32, UnitMeta>,
    host: u32,
) -> Option<WingRules> {
    let type_id = meta.get(&host)?.type_id.as_ref()?;
    rules?.get(type_id)?.wing.clone()
}

fn spawn_craft(
    battle: &mut Battle,
    rules: Option<&Rules>,
    meta: &mut HashMap<u32, UnitMeta>,
    next_id: &mut u32,
    aircraft: &str,
    side: u8,
    at: (i32, i32),
) -> Option<u32> {
    let techno = rules?.get(aircraft)?;
    if !advance_next_id(battle, meta, next_id) {
        return None;
    }
    let id = *next_id;
    let hp = techno.strength.max(1);
    let unit = Unit {
        id,
        side,
        x: at.0,
        y: at.1,
        hp,
        kind: techno.kind.min(2),
    };
    if !battle.reinforce_as(unit, MOBILITY_FLY) {
        return None;
    }
    meta.insert(
        id,
        UnitMeta {
            type_id: Some(techno.id.clone()),
            max_hp: Some(hp),
            sight: Some(techno.sight),
        },
    );
    let _ = configure_techno(battle, id, techno);
    *next_id = next_id.saturating_add(1);
    Some(id)
}

fn host_usable(battle: &Battle, host: u32) -> bool {
    unit_alive(battle, host) && !battle.is_controlled(host)
}

fn unit_alive(battle: &Battle, id: u32) -> bool {
    matches!(super::unit_by_sorted_id(battle.units(), id), Some(u) if u.hp > 0)
}

fn unit_pos(battle: &Battle, id: u32) -> Option<(i32, i32)> {
    super::unit_by_sorted_id(battle.units(), id)
        .filter(|u| u.hp > 0)
        .map(|u| (u.x, u.y))
}

fn unit_side(battle: &Battle, id: u32) -> Option<u8> {
    super::unit_by_sorted_id(battle.units(), id)
        .filter(|u| u.hp > 0)
        .map(|u| u.side)
}

fn target_attackable(battle: &Battle, host: u32, target: u32) -> bool {
    use rera21_sim::battle::{SIDE_ALLY, SIDE_NEUTRAL, SIDE_PLAYER};

    if target == 0 || target == host {
        return false;
    }
    let Some(t) = super::unit_by_sorted_id(battle.units(), target).filter(|u| u.hp > 0) else {
        return false;
    };
    let Some(h) = super::unit_by_sorted_id(battle.units(), host).filter(|u| u.hp > 0) else {
        return false;
    };
    // Configured skirmish: hostile rejects self / same team; legal enemy #4 is attackable.
    if battle.skirmish_configured() {
        return battle.hostile(h.side, t.side);
    }
    // Legacy campaign / unconfigured: keep same-owner + ally / neutral gates.
    if t.side == h.side || t.side == SIDE_NEUTRAL {
        return false;
    }
    if h.side == SIDE_PLAYER && t.side == SIDE_ALLY {
        return false;
    }
    true
}

/// Count shots whose `from` equals `craft` via binary search on id-ordered `shots`.
fn shots_from_count(shots: &[rera21_sim::battle::Shot], craft: u32) -> u32 {
    let start = shots.partition_point(|s| s.from < craft);
    let mut n = 0u32;
    for s in shots[start..].iter() {
        if s.from != craft {
            break;
        }
        n = n.saturating_add(1);
    }
    n
}

fn chebyshev(ax: i32, ay: i32, bx: i32, by: i32) -> i32 {
    (ax - bx).abs().max((ay - by).abs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Sections;

    impl Wings {
        fn push_test_launch(&mut self, launch: AirLaunch) {
            self.test_launches.push(launch);
        }
    }

    fn sections(entries: &[(&str, &[(&str, &str)])]) -> Sections {
        let mut map = Sections::new();
        for (name, pairs) in entries {
            map.insert(
                (*name).to_string(),
                pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            );
        }
        map
    }

    fn battle_host_target() -> (Battle, HashMap<u32, UnitMeta>, u32) {
        let battle = Battle::new(
            12,
            12,
            vec![
                Unit {
                    id: 1,
                    side: 0,
                    x: 2,
                    y: 2,
                    hp: 400,
                    kind: 1,
                },
                Unit {
                    id: 2,
                    side: 1,
                    x: 10,
                    y: 10,
                    hp: 200,
                    kind: 1,
                },
            ],
            vec![false; 144],
        );
        let mut meta = HashMap::new();
        meta.insert(
            1,
            UnitMeta {
                type_id: Some("CARRIER".into()),
                max_hp: Some(400),
                sight: Some(8),
            },
        );
        meta.insert(
            2,
            UnitMeta {
                type_id: Some("TARGET".into()),
                max_hp: Some(200),
                sight: Some(5),
            },
        );
        (battle, meta, 3)
    }

    fn seed_carrier(wings: &mut Wings, host: u32, target: u32, slots: u8, ammo: u8) {
        let count = slots.clamp(1, MAX_WING_SLOTS);
        let ammo_max = ammo.clamp(1, MAX_WING_SLOTS);
        let mut hangar = [0u8; MAX_WING];
        hangar[..count as usize].fill(ammo_max);
        wings.carriers.insert(
            host,
            Carrier {
                aircraft: "ORCA".into(),
                ammo_max,
                reload: 5,
                regen: 7,
                next_reload: None,
                hangar,
                hangar_len: count,
                air: [Airborne {
                    craft: 0,
                    ammo: 0,
                    launched: 0,
                    returning: false,
                    last_refresh: 0,
                    staging: false,
                }; MAX_WING],
                air_len: 0,
                regen_left: [0u16; MAX_WING],
                regen_len: 0,
                capacity: count,
                target,
            },
        );
    }

    fn hangar_ammos(carrier: &Carrier) -> Vec<u8> {
        carrier.hangar[..carrier.hangar_len as usize].to_vec()
    }

    fn spawn_bound_flyer(
        battle: &mut Battle,
        meta: &mut HashMap<u32, UnitMeta>,
        id: u32,
        host: u32,
        target: u32,
        x: i32,
        y: i32,
    ) {
        let craft = Unit {
            id,
            side: 0,
            x,
            y,
            hp: 100,
            kind: 1,
        };
        assert!(battle.reinforce_as(craft, MOBILITY_FLY));
        assert!(battle.sortie_attack(id, host, target));
        meta.insert(
            id,
            UnitMeta {
                type_id: Some("ORCA".into()),
                max_hp: Some(100),
                sight: Some(5),
            },
        );
    }

    #[test]
    fn dock_near_home_clears_meta_and_starts_reload() {
        let (mut battle, mut meta, _) = battle_host_target();
        let mut next_id = 10;
        spawn_bound_flyer(&mut battle, &mut meta, 9, 1, 2, 2, 3);

        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 1, 2);
        {
            let carrier = wings.carriers.get_mut(&1).unwrap();
            carrier.hangar_len = 0;
            assert!(air_push(
                carrier,
                Airborne {
                    craft: 9,
                    ammo: 0,
                    launched: 0,
                    returning: true,
                    last_refresh: 0,
                    staging: false,
                },
            ));
        }

        wings.tick(&mut battle, None, &mut meta, &mut next_id);

        assert!(
            battle.sortie_home(9).is_none(),
            "docked craft must leave sortie state"
        );
        assert!(!meta.contains_key(&9), "dock must clear unit meta");
        assert_eq!(hangar_ammos(wings.carriers.get(&1).unwrap()), vec![0]);
        assert_eq!(wings.carriers.get(&1).unwrap().air_len, 0);
    }

    #[test]
    fn reload_elapses_to_ready_with_full_ammo() {
        let (mut battle, mut meta, mut next_id) = battle_host_target();
        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 1, 3);
        // One round short of full — shared countdown elapses to a full-ammo Ready.
        let carrier = wings.carriers.get_mut(&1).unwrap();
        carrier.hangar[0] = 2;
        carrier.next_reload = Some(1);

        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(hangar_ammos(wings.carriers.get(&1).unwrap()), vec![3]);
    }

    #[test]
    fn shared_reload_steps_ammo_zero_to_full_capacity_three() {
        let (mut battle, mut meta, mut next_id) = battle_host_target();
        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 1, 3);
        let carrier = wings.carriers.get_mut(&1).unwrap();
        carrier.reload = 2;
        carrier.hangar[0] = 0;
        carrier.next_reload = None;

        let mut seen = Vec::new();
        for _ in 0..8 {
            wings.tick(&mut battle, None, &mut meta, &mut next_id);
            let ammo = wings.carriers.get(&1).unwrap().hangar[0];
            if seen.last().copied() != Some(ammo) {
                seen.push(ammo);
            }
        }
        assert_eq!(
            seen,
            vec![0, 1, 2, 3],
            "shared rate must +1 per cycle, not one-shot fill"
        );
        assert_eq!(
            wings.carriers.get(&1).unwrap().next_reload,
            Some(2),
            "countdown keeps running while hangar occupied"
        );
    }

    #[test]
    fn staggered_return_shares_one_countdown_each_cycle() {
        let (mut battle, mut meta, mut next_id) = battle_host_target();
        battle.set_campaign(true);
        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 2, 3);
        // Real same-side flyer with 1 remaining ammo; docks via recycle, not hand-filled Ready.
        spawn_bound_flyer(&mut battle, &mut meta, 9, 1, 2, 2, 3);
        {
            let carrier = wings.carriers.get_mut(&1).unwrap();
            carrier.reload = 3;
            carrier.hangar[0] = 0;
            carrier.hangar_len = 1;
            carrier.air_len = 0;
            assert!(air_push(
                carrier,
                Airborne {
                    craft: 9,
                    ammo: 1,
                    launched: 0,
                    returning: false,
                    last_refresh: 0,
                    staging: false,
                },
            ));
            carrier.next_reload = Some(1);
        }

        // First elapse: only pad 0 is docked → +1 for pad 0 only; craft still outbound.
        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(hangar_ammos(&wings.carriers[&1]), vec![1]);
        assert_eq!(wings.carriers[&1].air_len, 1);
        assert!(!wings.carriers[&1].air[0].returning);
        assert_eq!(wings.carriers[&1].next_reload, Some(3));

        // Next tick: become returning (target lost), then real near-home dock mid-cycle.
        battle.scenario_destroy(&[2]);
        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(
            hangar_ammos(&wings.carriers[&1]),
            vec![1, 1],
            "dock appends remaining ammo at hangar rear"
        );
        assert_eq!(wings.carriers[&1].air_len, 0);
        assert_eq!(wings.carriers[&1].next_reload, Some(2));

        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(wings.carriers[&1].next_reload, Some(1));
        wings.tick(&mut battle, None, &mut meta, &mut next_id);

        assert_eq!(
            hangar_ammos(&wings.carriers[&1]),
            vec![2, 2],
            "one shared pulse adds one round to each non-full pad"
        );
        let _ = next_id;
    }

    #[test]
    fn reverse_return_only_one_armed_queues_ammo_at_head() {
        let (mut battle, mut meta, mut next_id) = battle_host_target();
        // Launch order A then B; both near home. B returns first (armed); A later docks empty.
        spawn_bound_flyer(&mut battle, &mut meta, 9, 1, 2, 2, 3);
        spawn_bound_flyer(&mut battle, &mut meta, 10, 1, 2, 3, 2);

        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 2, 3);
        {
            let carrier = wings.carriers.get_mut(&1).unwrap();
            carrier.hangar_len = 0;
            // A still outbound (has ammo, target live) so it does not dock this tick.
            assert!(air_push(
                carrier,
                Airborne {
                    craft: 9,
                    ammo: 2,
                    launched: 0,
                    returning: false,
                    last_refresh: 0,
                    staging: false,
                },
            ));
            assert!(air_push(
                carrier,
                Airborne {
                    craft: 10,
                    ammo: 1,
                    launched: 0,
                    returning: true,
                    last_refresh: 0,
                    staging: false,
                },
            ));
        }

        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(hangar_ammos(&wings.carriers[&1]), vec![1]);
        assert_eq!(wings.carriers[&1].air_len, 1);
        assert_eq!(wings.carriers[&1].air[0].craft, 9);

        // Only one craft still has ammo in the hangar; A returns empty via real recycle.
        wings.carriers.get_mut(&1).unwrap().air[0].ammo = 0;
        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(
            hangar_ammos(&wings.carriers[&1]),
            vec![1, 0],
            "reverse dock must queue armed pad ahead of empty (not fixed-slot restore)"
        );
        assert_eq!(wings.carriers[&1].air_len, 0);

        // Front has ammo — sortie head is not blocked by the empty rear pad.
        let ini = sections(&[
            ("AircraftTypes", &[("0", "ORCA")]),
            (
                "ORCA",
                &[
                    ("Strength", "120"),
                    ("Speed", "12"),
                    ("Primary", "Gun"),
                    ("Spawned", "yes"),
                ],
            ),
            (
                "Gun",
                &[
                    ("Damage", "20"),
                    ("ROF", "20"),
                    ("Range", "3"),
                    ("Projectile", "Invisible"),
                    ("Warhead", "SA"),
                ],
            ),
            ("Invisible", &[("AG", "yes"), ("AA", "no")]),
            ("SA", &[("Verses", "100%,100%,100%,100%,100%,100%")]),
        ]);
        let rules = Rules::new(&ini);
        let before = battle.units().len();
        wings.push_test_launch(AirLaunch { host: 1, target: 2 });
        wings.tick(&mut battle, Some(&rules), &mut meta, &mut next_id);
        assert!(
            battle.units().len() > before,
            "armed hangar head must sortie despite empty rear"
        );
        assert_eq!(
            hangar_ammos(&wings.carriers[&1]),
            vec![0],
            "empty rear remains and becomes the new head"
        );
        let _ = next_id;
    }

    #[test]
    fn regen_distinct_and_empty_hangar_clears_reload_clock() {
        let (mut battle, mut meta, mut next_id) = battle_host_target();
        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 2, 2);
        {
            let carrier = wings.carriers.get_mut(&1).unwrap();
            carrier.reload = 4;
            carrier.regen = 3;
            carrier.hangar[0] = 1;
            carrier.hangar_len = 1;
            carrier.regen_left[0] = 3;
            carrier.regen_len = 1;
            carrier.next_reload = Some(2);
        }

        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(wings.carriers[&1].next_reload, Some(1));
        assert_eq!(wings.carriers[&1].regen_len, 1);
        assert_eq!(wings.carriers[&1].regen_left[0], 2);

        // Empty hangar (no Ready) must drop the shared reload clock.
        {
            let c = wings.carriers.get_mut(&1).unwrap();
            c.hangar_len = 0;
            c.regen_left[0] = 5;
            c.regen_left[1] = 2;
            c.regen_len = 2;
        }
        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert!(
            wings.carriers[&1].next_reload.is_none(),
            "empty hangar resets shared reload"
        );
        assert_eq!(wings.carriers[&1].regen_left[0], 4);
        assert_eq!(wings.carriers[&1].regen_left[1], 1);

        // Regen pad completes to a full hangar entry and restarts the shared countdown.
        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(hangar_ammos(&wings.carriers[&1]), vec![2]);
        assert_eq!(wings.carriers[&1].regen_len, 1);
        assert_eq!(wings.carriers[&1].regen_left[0], 3);
        assert_eq!(
            wings.carriers[&1].next_reload,
            Some(3),
            "occupied hangar restarts countdown from reload rate"
        );
        let _ = next_id;
    }

    #[test]
    fn remaining_ammo_sortie_and_zero_head_blocks_queue() {
        let ini = sections(&[
            ("AircraftTypes", &[("0", "ORCA")]),
            (
                "ORCA",
                &[
                    ("Strength", "120"),
                    ("Speed", "12"),
                    ("Primary", "Gun"),
                    ("Spawned", "yes"),
                ],
            ),
            (
                "Gun",
                &[
                    ("Damage", "20"),
                    ("ROF", "20"),
                    ("Range", "3"),
                    ("Projectile", "Invisible"),
                    ("Warhead", "SA"),
                ],
            ),
            ("Invisible", &[("AG", "yes"), ("AA", "no")]),
            ("SA", &[("Verses", "100%,100%,100%,100%,100%,100%")]),
        ]);
        let rules = Rules::new(&ini);
        let (mut battle, mut meta, mut next_id) = battle_host_target();
        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 2, 3);
        {
            let carrier = wings.carriers.get_mut(&1).unwrap();
            // Returned with leftover rounds — may sortie again without waiting for full.
            carrier.hangar[0] = 2;
            carrier.hangar[1] = 3;
            carrier.hangar_len = 2;
        }
        wings.push_test_launch(AirLaunch { host: 1, target: 2 });
        wings.tick(&mut battle, Some(&rules), &mut meta, &mut next_id);
        assert_eq!(wings.carriers[&1].hangar_len, 0);
        assert_eq!(wings.carriers[&1].air_len, 2);
        assert_eq!(wings.carriers[&1].air[0].ammo, 2);
        assert_eq!(wings.carriers[&1].air[1].ammo, 3);

        // Zero-ammo head must not be skipped for a later loaded pad.
        let (mut battle2, mut meta2, mut next_id2) = battle_host_target();
        let mut wings2 = Wings::default();
        seed_carrier(&mut wings2, 1, 2, 2, 3);
        {
            let carrier = wings2.carriers.get_mut(&1).unwrap();
            carrier.hangar[0] = 0;
            carrier.hangar[1] = 3;
            carrier.hangar_len = 2;
        }
        let before = battle2.units().len();
        wings2.push_test_launch(AirLaunch { host: 1, target: 2 });
        wings2.tick(&mut battle2, Some(&rules), &mut meta2, &mut next_id2);
        assert_eq!(
            battle2.units().len(),
            before,
            "zero-ammo head blocks the queue"
        );
        assert_eq!(hangar_ammos(&wings2.carriers[&1]), vec![0, 3]);
        assert_eq!(wings2.carriers[&1].air_len, 0);
        let _ = (next_id, next_id2);
    }

    #[test]
    fn lost_craft_starts_regen_not_idle_spawn() {
        let (mut battle, mut meta, mut next_id) = battle_host_target();
        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 1, 2);
        {
            let carrier = wings.carriers.get_mut(&1).unwrap();
            carrier.hangar_len = 0;
            assert!(air_push(
                carrier,
                Airborne {
                    craft: 99,
                    ammo: 2,
                    launched: 0,
                    returning: false,
                    last_refresh: 0,
                    staging: false,
                },
            ));
        }
        let before = battle.units().len();
        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(battle.units().len(), before, "must not spawn idle pads");
        assert_eq!(wings.carriers.get(&1).unwrap().air_len, 0);
        assert_eq!(wings.carriers.get(&1).unwrap().regen_len, 1);
        assert_eq!(wings.carriers.get(&1).unwrap().regen_left[0], 7);
    }

    #[test]
    fn host_gone_removes_carrier_and_crashes_living_craft() {
        let (mut battle, mut meta, mut next_id) = battle_host_target();
        battle.set_campaign(true);
        spawn_bound_flyer(&mut battle, &mut meta, 9, 1, 2, 5, 5);

        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 1, 2);
        {
            let carrier = wings.carriers.get_mut(&1).unwrap();
            carrier.hangar_len = 0;
            assert!(air_push(
                carrier,
                Airborne {
                    craft: 9,
                    ammo: 2,
                    launched: 0,
                    returning: false,
                    last_refresh: 0,
                    staging: false,
                },
            ));
        }

        battle.scenario_destroy(&[1]);
        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert!(
            !wings.carriers.contains_key(&1),
            "dead host must drop carrier record"
        );
        assert!(
            battle.is_crashing(9),
            "orphan wingman must enter crash descent"
        );
        assert!(meta.contains_key(&9), "meta stays until crash finishes");
        // Drain crash via sim tick (cull_sorties → tick_crashes).
        for _ in 0..40 {
            battle.tick();
            wings.tick(&mut battle, None, &mut meta, &mut next_id);
            if battle.units().iter().all(|u| u.id != 9) {
                break;
            }
        }
        assert!(battle.units().iter().all(|u| u.id != 9));
        assert!(!meta.contains_key(&9));
        let _ = next_id;
    }

    #[test]
    fn timeout_forces_return() {
        let (mut battle, mut meta, mut next_id) = battle_host_target();
        battle.set_campaign(true);
        for _ in 0..SORTIE_TIMEOUT {
            battle.tick();
        }
        let tick = battle.tick_count();

        spawn_bound_flyer(&mut battle, &mut meta, 9, 1, 2, 8, 8);

        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 1, 2);
        {
            let carrier = wings.carriers.get_mut(&1).unwrap();
            carrier.hangar_len = 0;
            assert!(air_push(
                carrier,
                Airborne {
                    craft: 9,
                    ammo: 2,
                    launched: 0,
                    returning: false,
                    last_refresh: tick,
                    staging: false,
                },
            ));
        }

        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(wings.carriers.get(&1).unwrap().air_len, 1);
        let slot = wings.carriers.get(&1).unwrap().air[0];
        assert!(slot.returning);
        assert!(
            unit_alive(&battle, slot.craft),
            "isolated timeout must keep the craft alive"
        );
        let _ = next_id;
    }

    #[test]
    fn stuck_return_force_recovers_into_regen() {
        let (mut battle, mut meta, _) = battle_host_target();
        battle.set_campaign(true);
        for _ in 0..RETURN_FORCE_RECOVER {
            battle.tick();
        }
        let tick = battle.tick_count();
        let mut next_id = 10;
        spawn_bound_flyer(&mut battle, &mut meta, 9, 1, 2, 8, 8);

        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 1, 2);
        {
            let carrier = wings.carriers.get_mut(&1).unwrap();
            carrier.hangar_len = 0;
            assert!(air_push(
                carrier,
                Airborne {
                    craft: 9,
                    ammo: 2,
                    launched: 0,
                    returning: true,
                    last_refresh: tick,
                    staging: false,
                },
            ));
        }

        wings.tick(&mut battle, None, &mut meta, &mut next_id);
        assert_eq!(wings.carriers.get(&1).unwrap().regen_len, 1);
        assert_eq!(wings.carriers.get(&1).unwrap().regen_left[0], 7);
        assert!(!meta.contains_key(&9));
        assert!(battle.units().iter().all(|u| u.id != 9));
        let _ = next_id;
    }

    #[test]
    fn launch_request_spawns_all_ready_pads_once() {
        let ini = sections(&[
            ("AircraftTypes", &[("0", "ORCA")]),
            (
                "ORCA",
                &[
                    ("Strength", "120"),
                    ("Speed", "12"),
                    ("Primary", "Gun"),
                    ("Spawned", "yes"),
                ],
            ),
            (
                "Gun",
                &[
                    ("Damage", "20"),
                    ("ROF", "20"),
                    ("Range", "3"),
                    ("Projectile", "Invisible"),
                    ("Warhead", "SA"),
                ],
            ),
            ("Invisible", &[("AG", "yes"), ("AA", "no")]),
            ("SA", &[("Verses", "100%,100%,100%,100%,100%,100%")]),
        ]);
        let rules = Rules::new(&ini);
        assert!(rules.get("ORCA").is_some());

        let (mut battle, mut meta, mut next_id) = battle_host_target();
        let _ = battle.configure_wing(1, 1);
        let mut wings = Wings::default();
        seed_carrier(&mut wings, 1, 2, 2, 2);
        wings.push_test_launch(AirLaunch { host: 1, target: 2 });

        wings.tick(&mut battle, Some(&rules), &mut meta, &mut next_id);

        assert_eq!(
            wings.carriers[&1].air_len, 2,
            "one launch must empty all ready pads"
        );
        assert_eq!(wings.carriers[&1].hangar_len, 0);
        for slot in &wings.carriers[&1].air[..2] {
            let id = slot.craft;
            assert_eq!(battle.sortie_home(id), Some(1));
            assert!(meta.contains_key(&id));
        }
        let units_after = battle.units().len();
        wings.push_test_launch(AirLaunch { host: 1, target: 2 });
        wings.tick(&mut battle, Some(&rules), &mut meta, &mut next_id);
        assert_eq!(battle.units().len(), units_after);
    }

    #[test]
    fn empty_aircraft_name_rejects_carrier() {
        let wing = WingRules {
            slots: 1,
            aircraft: String::new(),
            count: 2,
            ammo: 2,
            reload: 10,
            regen: 10,
        };
        assert!(Carrier::from_wing(&wing, 2).is_none());
    }

    #[test]
    fn chebyshev_dock_threshold() {
        assert_eq!(chebyshev(0, 0, 0, 0), 0);
        assert_eq!(chebyshev(2, 2, 2, 3), 1);
        assert_eq!(chebyshev(2, 2, 4, 2), 2);
    }

    #[test]
    fn target_same_side_is_invalid() {
        let battle = Battle::new(
            4,
            4,
            vec![
                Unit {
                    id: 1,
                    side: 0,
                    x: 0,
                    y: 0,
                    hp: 10,
                    kind: 1,
                },
                Unit {
                    id: 2,
                    side: 0,
                    x: 1,
                    y: 1,
                    hp: 10,
                    kind: 1,
                },
            ],
            vec![false; 16],
        );
        assert!(!target_attackable(&battle, 1, 2));
        assert!(!target_attackable(&battle, 1, 99));
    }

    #[test]
    fn skirmish_wing_rejects_ally_allows_side_four() {
        let mut battle = Battle::new(
            8,
            8,
            vec![
                Unit {
                    id: 1,
                    side: 0,
                    x: 0,
                    y: 0,
                    hp: 100,
                    kind: 1,
                },
                Unit {
                    id: 2,
                    side: 1,
                    x: 2,
                    y: 2,
                    hp: 100,
                    kind: 1,
                },
                Unit {
                    id: 3,
                    side: 4,
                    x: 5,
                    y: 5,
                    hp: 100,
                    kind: 1,
                },
            ],
            vec![false; 64],
        );
        assert!(battle.set_skirmish_teams(&[(0, 1), (1, 1), (4, 0)]));
        assert!(
            !target_attackable(&battle, 1, 2),
            "same-team seat must not stay wing-attackable"
        );
        assert!(
            target_attackable(&battle, 1, 3),
            "hostile side 4 must remain wing-attackable"
        );
        assert!(
            !target_attackable(&battle, 1, 1),
            "self target stays invalid"
        );
    }

    #[test]
    fn campaign_wing_keeps_legacy_ally_gate() {
        let mut battle = Battle::new(
            6,
            6,
            vec![
                Unit {
                    id: 1,
                    side: 0,
                    x: 0,
                    y: 0,
                    hp: 100,
                    kind: 1,
                },
                Unit {
                    id: 2,
                    side: 2,
                    x: 1,
                    y: 1,
                    hp: 100,
                    kind: 1,
                },
                Unit {
                    id: 3,
                    side: 1,
                    x: 4,
                    y: 4,
                    hp: 100,
                    kind: 1,
                },
            ],
            vec![false; 36],
        );
        battle.set_campaign(true);
        assert!(!battle.skirmish_configured());
        assert!(!target_attackable(&battle, 1, 2));
        assert!(target_attackable(&battle, 1, 3));
    }
}
