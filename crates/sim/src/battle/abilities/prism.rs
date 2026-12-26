//! Weapon optics are resolved once by the host. No per-tick section lookups.
use super::{Battle, KIND_BASE, Order, WeaponSpec};
use crate::battle::{Shot, ShotEffect};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LaserTrace {
    pub duration: u16,
    pub house: Option<u8>,
    pub width: u8,
    /// A tower-to-tower transfer uses elevated anchors on both ends.
    pub support_height: Option<u16>,
    /// The ray starts at the previous impact, without a second muzzle offset.
    pub reflected: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LaserProfile {
    pub duration: u16,
    pub house_color: bool,
    pub color: [u8; 3],
    pub split: Option<LaserSplit>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaserSplit {
    pub count: u16,
    pub inviso: bool,
    pub cluster: Option<u32>,
    pub weapon: WeaponSpec,
    pub minimum_256: u32,
    pub child: u32,
    pub impact_id: u32,
    pub anim: [u8; 16],
    pub payload_id: u32,
    pub infantry_death: u8,
    pub subject_to_walls: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrismSupport {
    pub type_key: u16,
    pub fire_up: u16,
    pub animated_fire: bool,
    pub range_256: u32,
    pub max: u16,
    pub delay: u16,
    pub duration: u16,
    pub height: u16,
    pub modifier_1000: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::battle) enum FireTarget {
    Unit(u32),
    Ground(i32, i32),
}

pub(super) struct Charge {
    target: FireTarget,
    side: u8,
    start: u32,
    last_aim: u32,
    helpers: Vec<u32>,
    delivered: u16,
}

/// The rotating head and its charge sequence exchange places in the same
/// ordered list as rounds. The render clock does not decide impact times.
pub(super) struct Head {
    tower: u32,
    animation: u64,
    charging: bool,
}

impl LaserProfile {
    pub(in crate::battle) fn trace(&self, side: u8) -> LaserTrace {
        LaserTrace {
            duration: self.duration,
            width: 2,
            house: self.house_color.then_some(side),
            ..LaserTrace::default()
        }
    }
}

impl Battle {
    pub fn set_laser_profiles(&mut self, lasers: &[LaserProfile], support: Option<PrismSupport>) {
        while let Some(head) = self.abilities.prism_heads.pop() {
            self.detach_animation(head.animation);
        }
        self.abilities.prism_charges.clear();
        self.abilities.prism_links.clear();
        self.abilities.lasers.clear();
        self.abilities.lasers.extend_from_slice(lasers);
        self.abilities.prism_support = support.filter(|p| p.type_key != 0);
    }

    pub(in crate::battle) fn laser_profile(&self, id: u32) -> Option<&LaserProfile> {
        self.abilities.lasers.get(id.checked_sub(1)? as usize)
    }

    /// Elapsed simulation time of this tower's current windup, including
    /// supporting towers. No presentation timer is advanced independently.
    pub fn prism_charge_elapsed(&self, id: u32) -> Option<u32> {
        let leader = self.abilities.prism_links.get(&id).copied().unwrap_or(id);
        let charge = self.abilities.prism_charges.get(&leader)?;
        let i = self.index_of(id)?;
        if self.units[i].hp <= 0 || self.units[i].side != charge.side || !self.weapon_powered(i) {
            return None;
        }
        let phase = if leader == id {
            charge.helpers.len()
        } else {
            charge.helpers.iter().position(|&helper| helper == id)?
        };
        self.tick
            .checked_sub(charge.start)?
            .checked_sub(phase as u32)
    }

    /// Clock of the active head when it is not replaced by a windup. The
    /// timestamp lives with the unit even after its ordered visit is detached.
    pub fn prism_rotation_elapsed(&self, id: u32) -> Option<u32> {
        let i = self.index_of(id)?;
        let unit = &self.units[i];
        let row = self.abilities.rows.get(i)?;
        let animated = self
            .abilities
            .prism_support
            .is_some_and(|rule| rule.animated_fire && row.type_key == rule.type_key)
            || self.agents[i]
                .quarters
                .as_deref()
                .is_some_and(|q| q.delayed_fire != 0);
        if !animated
            || unit.kind != KIND_BASE
            || unit.hp <= 0
            || self.building_up(i)
            || self.prism_charge_elapsed(id).is_some()
        {
            return None;
        }
        let mut start = row.active_since;
        if let Some((placed, duration)) = self.agents[i].buildup {
            start = start.max(placed.saturating_add(duration).saturating_add(1));
        }
        Some(self.tick.saturating_sub(start))
    }

    fn can_support_prism(&self, i: usize, side: u8, rule: PrismSupport) -> bool {
        let other = self.units[i];
        other.kind == KIND_BASE
            && other.side == side
            && other.hp > 0
            && self
                .abilities
                .rows
                .get(i)
                .is_some_and(|row| row.type_key == rule.type_key)
            && self.agents[i].cooldown == 0
            && !self.agents[i].sleeping
            && matches!(self.agents[i].order, Order::Idle | Order::Guard { .. })
            && self.weapon_powered(i)
            && !self.building_up(i)
            && self.unit_order_depth(other.id) == 0
            && self
                .laser_profile(self.agents[i].ballistics[1].laser_id)
                .is_some()
    }

    /// All delayed building weapons exchange their active layer for a
    /// charge layer. Only the optical primary reserves other emitters.
    pub(in crate::battle) fn prepare_building_fire(
        &mut self,
        ai: usize,
        target: FireTarget,
        slot: u8,
    ) -> bool {
        let support = self.abilities.prism_support.filter(|rule| {
            slot == 0
                && self
                    .abilities
                    .rows
                    .get(ai)
                    .is_some_and(|row| row.type_key == rule.type_key)
                && self
                    .laser_profile(self.agents[ai].ballistics[0].laser_id)
                    .is_some()
        });
        let rule = if let Some(rule) = support {
            rule
        } else {
            let delay = self.agents[ai]
                .quarters
                .as_deref()
                .map_or(0, |q| q.delayed_fire);
            if delay == 0 {
                return true;
            }
            PrismSupport {
                animated_fire: true,
                fire_up: delay,
                ..Default::default()
            }
        };
        let gun = self.units[ai];
        if self.abilities.prism_links.contains_key(&gun.id) {
            if matches!(self.agents[ai].order, Order::Attack { .. }) {
                self.abilities.prism_links.remove(&gun.id);
            } else {
                return false;
            }
        }
        if let Some(charge) = self.abilities.prism_charges.get_mut(&gun.id) {
            if charge.target == target && charge.side == gun.side {
                charge.last_aim = self.tick;
                return self.advance_prism_transfer(ai, rule);
            }
            self.abilities.prism_charges.remove(&gun.id);
            self.abilities
                .prism_links
                .retain(|_, leader| *leader != gun.id);
        }

        let mut candidates = core::mem::take(&mut self.abilities.prism_candidates);
        candidates.clear();
        if rule.max > 0 && rule.range_256 > 0 {
            let limit = u64::from(rule.range_256).pow(2) / (256 * 256);
            for (i, other) in self.units.iter().enumerate() {
                if i == ai
                    || !self.can_support_prism(i, gun.side, rule)
                    || self.abilities.prism_links.contains_key(&other.id)
                    || self.abilities.prism_charges.contains_key(&other.id)
                {
                    continue;
                }
                let dx = i64::from(gun.x) - i64::from(other.x);
                let dy = i64::from(gun.y) - i64::from(other.y);
                let d = dx * dx + dy * dy;
                if d as u64 <= limit {
                    candidates.push((d, other.id, i));
                }
            }
            candidates.sort_unstable();
        }
        let count = candidates.len().min(usize::from(rule.max));
        let mut helpers = Vec::with_capacity(count);
        for &(_, id, _) in &candidates[..count] {
            self.abilities.prism_links.insert(id, gun.id);
            helpers.push(id);
        }
        self.abilities.prism_candidates = candidates;
        self.abilities.prism_charges.insert(
            gun.id,
            Charge {
                target,
                side: gun.side,
                start: self.tick,
                last_aim: self.tick,
                helpers,
                delivered: 0,
            },
        );
        self.advance_prism_transfer(ai, rule)
    }

    /// Invalid aim, lost range, destroyed towers or a switched-off grid
    /// interrupt charging. A subsequent valid attack starts from zero.
    pub(in crate::battle) fn expire_prism_charges(&mut self) {
        if self.abilities.prism_charges.is_empty() && self.abilities.prism_heads.is_empty() {
            return;
        }
        let tick = self.tick;
        let active = &mut self.abilities.prism_charges;
        active.retain(|_, charge| charge.last_aim == tick);
        self.abilities
            .prism_links
            .retain(|_, leader| active.contains_key(leader));
        self.update_prism_heads();
    }

    fn update_prism_heads(&mut self) {
        let mut heads = core::mem::take(&mut self.abilities.prism_heads);
        heads.retain_mut(|head| {
            if head.charging && self.prism_charge_elapsed(head.tower).is_none() {
                self.retire_animation(head.animation);
                let Some(i) = self.index_of(head.tower).filter(|&i| self.units[i].hp > 0) else {
                    return false;
                };
                // The restored head follows the shot. It can receive the
                // skipped visit of another tower's retiring charge sequence.
                self.abilities.rows[i].active_since = self.tick;
                head.animation = self.admit_animation(u32::MAX);
                head.charging = false;
            }
            if !head.charging
                && (!self.animation_has_predecessor(head.animation)
                    || self
                        .index_of(head.tower)
                        .is_none_or(|i| self.units[i].hp <= 0))
            {
                self.detach_animation(head.animation);
                return false;
            }
            true
        });
        self.abilities.prism_heads = heads;
    }

    fn begin_prism_head(&mut self, tower: u32) {
        let heads = &mut self.abilities.prism_heads;
        if let Some(index) = heads.iter().position(|h| h.tower == tower) {
            let head = heads.remove(index);
            self.detach_animation(head.animation);
        }
        let animation = self.admit_animation(u32::MAX);
        self.abilities.prism_heads.push(Head {
            tower,
            animation,
            charging: true,
        });
    }

    /// Each helper begins one simulation step after the previous helper.
    /// Only a transfer actually emitted can amplify the following main pulse.
    fn advance_prism_transfer(&mut self, ai: usize, rule: PrismSupport) -> bool {
        let gun = self.units[ai];
        if rule.animated_fire && rule.fire_up > 0 {
            let charge = &self.abilities.prism_charges[&gun.id];
            let phase = self.tick.saturating_sub(charge.start) as usize;
            if phase <= charge.helpers.len() {
                let tower = charge.helpers.get(phase).copied().unwrap_or(gun.id);
                self.begin_prism_head(tower);
            }
        }
        loop {
            let charge = &self.abilities.prism_charges[&gun.id];
            let next = usize::from(charge.delivered);
            // The first firing visit both starts the animation and consumes
            // one delay tick. Each following tower starts one visit later.
            let delay = u32::from(rule.fire_up.saturating_sub(1));
            if self.tick.saturating_sub(charge.start) < delay + next as u32 {
                return false;
            }
            let Some(&id) = charge.helpers.get(next) else {
                return true;
            };
            let linked = self.abilities.prism_links.get(&id) == Some(&gun.id);
            if linked {
                self.abilities.prism_links.remove(&id);
            }
            let Some(i) = self
                .index_of(id)
                .filter(|&i| linked && self.can_support_prism(i, gun.side, rule))
            else {
                self.abilities
                    .prism_charges
                    .get_mut(&gun.id)
                    .unwrap()
                    .helpers
                    .remove(next);
                continue;
            };
            let other = self.units[i];
            let optics = self
                .laser_profile(self.agents[i].ballistics[1].laser_id)
                .unwrap();
            let mut support = optics.trace(other.side);
            support.support_height = Some(rule.height);
            support.duration = rule.duration;
            support.width = 3;
            let color = optics.color;
            self.agents[i].cooldown = rule.delay;
            self.shot_buf.push(Shot {
                from: id,
                to: gun.id,
                x: other.x,
                y: other.y,
                tx: gun.x,
                ty: gun.y,
                tick: self.tick,
                flight: 0,
                style: 0,
                anim: [0; 16],
                effect: ShotEffect {
                    report: Some((
                        self.abilities.rows[i].type_key,
                        self.agents[i].report_variant,
                    )),
                    laser: Some(support),
                    ..ShotEffect::default()
                },
                beam: Some(color),
                slot: 1,
                yaw32: 0,
                hull_yaw32: 0,
            });
            self.abilities
                .prism_charges
                .get_mut(&gun.id)
                .unwrap()
                .delivered += 1;
            return false;
        }
    }

    pub(in crate::battle) fn focus_laser(
        &mut self,
        ai: usize,
        laser_id: u32,
        slot: u8,
        damage: &mut i32,
    ) -> Option<LaserTrace> {
        let gun = self.units[ai];
        // A non-optical release also completes its charge immediately.
        let charge = if gun.kind == KIND_BASE && !self.abilities.prism_charges.is_empty() {
            self.abilities.prism_charges.remove(&gun.id)
        } else {
            None
        };
        let mut trace = self.laser_profile(laser_id)?.trace(gun.side);
        let Some(rule) = self.abilities.prism_support.filter(|p| {
            gun.kind == KIND_BASE
                && slot == 0
                && self
                    .abilities
                    .rows
                    .get(ai)
                    .is_some_and(|row| row.type_key == p.type_key)
        }) else {
            return Some(trace);
        };
        trace.width = 3;
        let count = charge?.delivered;
        if count != 0 {
            trace.width = 5;
            let multiplier = 1000 + count as i64 * i64::from(rule.modifier_1000);
            *damage = (i64::from(*damage).saturating_mul(multiplier) / 1000)
                .min(i64::from(i32::MAX)) as i32;
        }
        Some(trace)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{
        Ballistics, KIND_TANK, SIDE_ENEMY, SIDE_PLAYER, TARGETS_GROUND, Unit, UnitAbilityBind,
        UnitSpec,
    };
    use alloc::vec;

    fn unit(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            kind,
            x,
            y,
            hp: 400,
        }
    }

    fn spec(damage: i32, verses: i32) -> UnitSpec {
        UnitSpec {
            max_hp: 400,
            targets: TARGETS_GROUND,
            range_256: 8 * 256,
            damage,
            rof: 60,
            speed: 0,
            armor: 0,
            verses: [verses; 11],
            secondary: None,
        }
    }

    fn profiles() -> [LaserProfile; 2] {
        [LaserProfile {
            duration: 15,
            house_color: true,
            color: [255, 0, 0],
            split: None,
        }; 2]
    }

    fn setup_towers() -> Battle {
        let mut b = Battle::new(
            16,
            12,
            vec![
                unit(1, SIDE_PLAYER, KIND_BASE, 5, 4),
                unit(2, SIDE_PLAYER, KIND_BASE, 1, 5),
                unit(3, SIDE_PLAYER, KIND_BASE, 1, 3),
                unit(4, SIDE_ENEMY, KIND_TANK, 10, 4),
            ],
            vec![false; 192],
        );
        b.set_laser_profiles(
            &profiles(),
            Some(PrismSupport {
                type_key: 7,
                range_256: 8 * 256,
                fire_up: 3,
                animated_fire: false,
                max: 8,
                delay: 60,
                duration: 12,
                height: 420,
                modifier_1000: 1500,
            }),
        );
        for id in 1..=3 {
            assert!(b.configure(id, spec(120, 1000)));
            assert!(b.configure_abilities(
                id,
                UnitAbilityBind {
                    type_key: 7,
                    ..Default::default()
                }
            ));
            assert!(b.configure_ballistics(
                id,
                Ballistics {
                    laser_id: 1,
                    ..Default::default()
                },
                Ballistics {
                    laser_id: 2,
                    ..Default::default()
                }
            ));
        }
        assert!(b.configure(4, spec(0, 1000)));
        b.attack(&[1], 4);
        b
    }

    #[test]
    fn a_delayed_non_optical_head_uses_its_own_delay_and_no_helpers() {
        let mut b = setup_towers();
        b.set_laser_profiles(&[], None);
        for id in 1..=3 {
            assert!(b.configure_ballistics(id, Ballistics::default(), Ballistics::default()));
            assert!(b.configure_quarters(
                id,
                crate::battle::Quarters {
                    delayed_fire: 3,
                    ..Default::default()
                }
            ));
        }
        for phase in 0..2 {
            b.tick();
            assert!(!b.shots().iter().any(|shot| shot.from == 1));
            assert_eq!(b.prism_charge_elapsed(1), Some(phase));
            assert!(b.abilities.prism_links.is_empty());
        }
        b.tick();
        assert!(b.shots().iter().any(|shot| shot.from == 1 && shot.to == 4));
        assert_eq!(b.prism_charge_elapsed(1), None);
        assert_eq!(b.prism_rotation_elapsed(1), Some(0));
    }

    #[test]
    fn tower_windup_reserves_helpers_then_fires_one_amplified_hit() {
        let mut b = setup_towers();
        for elapsed in 0u32..2 {
            b.tick();
            assert!(b.shots().is_empty());
            assert_eq!(b.prism_charge_elapsed(2), Some(elapsed));
            assert_eq!(b.prism_charge_elapsed(3), elapsed.checked_sub(1));
            assert_eq!(b.prism_charge_elapsed(1), elapsed.checked_sub(2));
        }
        for id in [2, 3] {
            b.tick();
            assert_eq!(b.shots().len(), 1);
            let ray = b.shots()[0];
            let transfer = ray.effect.laser.unwrap();
            assert_eq!(
                (
                    ray.from,
                    ray.to,
                    ray.slot,
                    transfer.duration,
                    transfer.support_height
                ),
                (id, 1, 1, 12, Some(420))
            );
            assert_eq!(b.prism_charge_elapsed(id), None);
            assert_eq!(b.prism_charge_elapsed(1), Some(id - 2));
            assert_eq!(b.agents[b.index_of(id).unwrap()].cooldown, 60);
            assert_eq!(b.units[b.index_of(4).unwrap()].hp, 400);
        }
        b.tick();
        assert_eq!(b.prism_charge_elapsed(1), None);
        assert_eq!(b.shots().len(), 1);
        let primary = b.shots()[0];
        assert_eq!(
            (primary.from, primary.to, primary.effect.damage),
            (1, 4, 480)
        );
        assert_eq!(primary.effect.laser.unwrap().width, 5);
        assert!(b.index_of(4).is_none());
    }

    #[test]
    fn power_interruption_restarts_windup_and_cancels_unpowered_helpers() {
        let mut b = setup_towers();
        b.tick();
        b.abilities.rows[0].turned_on = false;
        b.tick();
        assert_eq!(b.prism_charge_elapsed(2), None);
        b.abilities.rows[0].turned_on = true;
        b.attack(&[1], 4);
        b.tick();
        assert_eq!(b.prism_charge_elapsed(2), Some(0));
        b.abilities.rows[1].turned_on = false;
        b.abilities.rows[2].turned_on = false;
        for _ in 0..2 {
            b.tick();
        }
        assert_eq!(b.shots().len(), 1);
        assert_eq!(b.shots()[0].effect.laser.unwrap().width, 3);
        assert_eq!(b.units[b.index_of(4).unwrap()].hp, 280);
    }

    #[test]
    fn charge_counts_the_start_visit_for_each_support_count() {
        for count in 0..=2 {
            let mut b = setup_towers();
            let support = b.abilities.prism_support.as_mut().unwrap();
            support.fire_up = 28;
            support.max = count;
            for visit in 1..=28 + u32::from(count) {
                b.tick();
                if visit < 28 {
                    assert!(b.shots().is_empty());
                } else {
                    assert_eq!(b.shots().len(), 1);
                    let ray = b.shots()[0];
                    let primary = visit == 28 + u32::from(count);
                    assert_eq!(ray.to, if primary { 4 } else { 1 });
                    assert_eq!(ray.from, if primary { 1 } else { 2 + visit - 28 });
                }
            }
        }
    }

    #[test]
    fn heads_restart_individually_and_keep_phase_after_detachment() {
        let mut b = setup_towers();
        b.set_campaign(true);
        let rule = b.abilities.prism_support.as_mut().unwrap();
        rule.animated_fire = true;
        rule.fire_up = 28;
        for tick in 0u32..=40 {
            if tick != 0 {
                b.tick();
            }
            for (id, start) in [(2, 1), (3, 2), (1, 3)] {
                let restored = start + 27;
                let charging = (start..restored).contains(&tick);
                let age = if tick < start {
                    tick.saturating_sub(1)
                } else {
                    tick.saturating_sub(restored)
                };
                assert_eq!(
                    b.prism_rotation_elapsed(id),
                    (!charging).then_some(age),
                    "tower {id} tick {tick}"
                );
                assert_eq!(
                    b.prism_charge_elapsed(id),
                    charging.then(|| tick - start),
                    "tower {id} tick {tick}"
                );
            }
        }
        assert!(b.abilities.prism_heads.is_empty());
    }

    #[test]
    fn first_visit_after_construction_and_rebinding_preserve_local_time() {
        let mut b = setup_towers();
        b.set_campaign(true);
        b.units[3].hp = 0;
        b.abilities.prism_support.as_mut().unwrap().animated_fire = true;
        assert!(b.begin_buildup(2, 3));
        for tick in 0u32..=12 {
            if tick != 0 {
                b.tick();
            }
            if tick == 7 {
                assert!(b.configure_abilities(
                    2,
                    UnitAbilityBind {
                        type_key: 7,
                        ..Default::default()
                    }
                ));
            }
            assert_eq!(b.prism_rotation_elapsed(1), Some(tick.saturating_sub(1)));
            assert_eq!(b.prism_rotation_elapsed(2), tick.checked_sub(4));
        }
        assert!(b.begin_buildup(2, 1));
        b.tick();
        assert_eq!(b.prism_rotation_elapsed(2), None);
        b.tick();
        assert_eq!(b.prism_rotation_elapsed(2), Some(0));
        assert_eq!(b.prism_rotation_elapsed(1), Some(13));
    }

    #[test]
    fn interrupted_charge_releases_the_head_before_winding_up_again() {
        let mut b = setup_towers();
        let rule = b.abilities.prism_support.as_mut().unwrap();
        rule.animated_fire = true;
        rule.fire_up = 28;
        rule.max = 0;
        b.tick();
        b.tick();
        assert_eq!(b.prism_charge_elapsed(1), Some(1));
        assert!(b.set_building_turned_on(1, false));
        b.tick();
        assert_eq!(b.prism_charge_elapsed(1), None);
        assert_eq!(b.prism_rotation_elapsed(1), Some(0));
        assert!(b.set_building_turned_on(1, true));
        b.attack(&[1], 4);
        b.tick();
        assert_eq!(b.prism_charge_elapsed(1), Some(0));
        assert_eq!(b.prism_rotation_elapsed(1), None);
    }

    #[test]
    fn retiring_charge_delays_only_the_immediate_successor() {
        for helpers in 0..=2 {
            let mut b = setup_towers();
            // Keep the visit loop running after the last target dies.
            b.set_campaign(true);
            let support = b.abilities.prism_support.as_mut().unwrap();
            support.fire_up = 28;
            support.animated_fire = true;
            support.max = helpers;
            for _ in 0..28 + helpers {
                b.tick();
            }
            assert_eq!(b.shots().len(), 1);
            assert_eq!(b.shots()[0].to, 4);
            let hp = |b: &Battle| b.index_of(4).map_or(0, |i| b.units[i].hp);
            assert_eq!(hp(&b), [400, 100, 0][helpers as usize]);
            b.tick();
            assert_eq!(hp(&b), [280, 100, 0][helpers as usize]);
            for _ in 0..4 {
                b.tick();
            }
            assert!(
                b.abilities.prism_heads.is_empty(),
                "{helpers} supporting towers"
            );
        }
    }

    #[test]
    fn reflected_rays_launch_at_impact_and_use_fragment_payload() {
        for kind in [KIND_TANK, KIND_BASE] {
            let mut b = Battle::new(
                12,
                10,
                vec![
                    unit(1, SIDE_PLAYER, KIND_TANK, 1, 4),
                    unit(2, SIDE_ENEMY, kind, 6, 4),
                    unit(3, SIDE_ENEMY, KIND_TANK, 7, 4),
                    unit(4, SIDE_ENEMY, KIND_TANK, 6, 5),
                    unit(5, SIDE_PLAYER, KIND_TANK, 5, 4),
                ],
                vec![false; 120],
            );
            let mut table = profiles();
            table[0].split = Some(LaserSplit {
                count: 5,
                inviso: true,
                cluster: Some(1),
                weapon: WeaponSpec {
                    targets: TARGETS_GROUND,
                    range_256: 768,
                    damage: 30,
                    rof: 120,
                    verses: [500; 11],
                },
                child: 2,
                impact_id: 7,
                anim: [0; 16],
                payload_id: 0,
                infantry_death: 4,
                minimum_256: 0,
                subject_to_walls: false,
            });
            b.set_laser_profiles(&table, None);
            assert!(b.configure(1, spec(100, 500)));
            for id in 2..=5 {
                assert!(b.configure(id, spec(0, 1000)));
            }
            assert!(b.configure_ballistics(
                1,
                Ballistics {
                    laser_id: 1,
                    ..Default::default()
                },
                Ballistics::default()
            ));
            b.attack(&[1], 2);
            // Reproduce the stream at the instant of contact, independently
            // of how long a guard takes to spot and turn to the target.
            b.scenario_rng = crate::time::scenario::ScenarioRng::new(3);
            for _ in 0..376 {
                b.scenario_rng.next_u32();
            }
            b.tick();
            assert_eq!(b.units[1].hp, 350);
            if kind == KIND_BASE {
                assert_eq!(b.shots().len(), 1);
                continue;
            }
            assert_eq!(b.shots().len(), 6);
            let rays: Vec<_> = b.shots()[1..].iter().map(|s| (s.to, s.tx, s.ty)).collect();
            assert_eq!(
                rays,
                [(3, 7, 4), (4, 6, 5), (0, 8, 5), (0, 5, 3), (0, 7, 2)]
            );
            let contacts = |world: &Battle| {
                world
                    .impacts()
                    .iter()
                    .map(|s| (s.tx, s.ty))
                    .collect::<Vec<_>>()
            };
            assert_eq!(contacts(&b), [(6, 4), (6, 5), (5, 3)]);
            for ray in &b.shots()[1..] {
                assert_eq!((ray.from, ray.x, ray.y, ray.effect.profile), (1, 6, 4, 7));
                assert!(ray.effect.laser.unwrap().reflected);
            }
            assert_eq!((b.units[2].hp, b.units[3].hp), (400, 385));
            b.tick();
            assert!(b.shots().is_empty());
            assert_eq!(contacts(&b), [(7, 4), (7, 2)]);
            b.tick();
            assert_eq!(contacts(&b), [(8, 5)]);
            assert_eq!(
                (b.units[2].hp, b.units[3].hp, b.units[4].hp),
                (385, 385, 400)
            );
        }
    }
}
