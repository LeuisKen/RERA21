//! A building samples its damage band on its own visit. One random first
//! type rotates through the authored list. Every socket then owns an
//! independent initial frame and an animation in the shared visit order.
use super::{Battle, KIND_BASE};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, Default)]
pub struct DamageFireClip {
    /// Number of visible cels, with any shadow bank excluded.
    pub frames: u32,
    pub ticks_per_frame: u32,
    pub loop_start: u32,
    pub loop_end: u32,
    /// Negative means keep looping until repair or removal.
    pub loops: i32,
}

impl DamageFireClip {
    /// An animation starting at its first cel. The prefix and tail run once,
    /// while the authored loop between them may run indefinitely.
    pub fn frame_at(self, age: u32) -> Option<usize> {
        let frame = self.frame(0, age);
        (frame < self.frames).then_some(frame as usize)
    }

    fn cycle(self) -> (u32, u32) {
        let end = self.loop_end.min(self.frames);
        if self.loop_start < end {
            (self.loop_start, end)
        } else {
            (0, self.frames)
        }
    }

    fn duration(self, first: u32) -> u32 {
        let (start, end) = self.cycle();
        if self.loops < 0 && first < end {
            return u32::MAX;
        }
        let extra = if first < end {
            self.loops.max(1) as u32 - 1
        } else {
            0
        };
        (self.frames - first)
            .saturating_add(extra.saturating_mul(end - start))
            .saturating_mul(self.ticks_per_frame.max(1))
    }

    fn frame(self, first: u32, age: u32) -> u32 {
        let (start, end) = self.cycle();
        let current = first.saturating_add(age / self.ticks_per_frame.max(1));
        if first >= end || current < end {
            return current;
        }
        let width = end - start;
        if self.loops >= 0 {
            let extra = (self.loops.max(1) as u32 - 1).saturating_mul(width);
            if current - end >= extra {
                return current - extra;
            }
        }
        start + (current - end) % width
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DamageFireSample {
    pub animation: u64,
    pub style: usize,
    pub frame: u32,
    pub offset: (i32, i32),
}

struct Layout {
    threshold: u16,
    offsets: Box<[(i32, i32)]>,
}

struct Burning {
    kind: u16,
    /// The stored frame is the initial phase. Rendering reads a copy.
    flames: Vec<DamageFireSample>,
}

#[derive(Default)]
pub(super) struct DamageFires {
    clips: Vec<DamageFireClip>,
    layouts: Vec<Option<Layout>>,
    active: BTreeMap<u32, Burning>,
    pending: Vec<(u64, u32, u16)>,
}

impl Battle {
    /// Loaded once for the scenario alongside the other art-driven timers.
    /// Missing art retains its type slot so later sockets keep their order.
    pub fn set_damage_fire_clips(&mut self, clips: Vec<DamageFireClip>) {
        for (_, site) in core::mem::take(&mut self.damage_fires.active) {
            self.extinguish(&site);
        }
        self.damage_fires = DamageFires {
            clips,
            ..Default::default()
        };
    }

    pub fn bind_damage_fires(&mut self, key: u16, threshold: u16, offsets: Vec<(i32, i32)>) {
        if key == 0 || self.damage_fires.clips.is_empty() {
            return;
        }
        let layouts = &mut self.damage_fires.layouts;
        let index = usize::from(key);
        if layouts.len() <= index {
            layouts.resize_with(index + 1, || None);
        }
        layouts[index] = Some(Layout {
            threshold,
            offsets: offsets.into_boxed_slice(),
        });
    }

    pub(super) fn observe_building_fire(&mut self, ui: usize) {
        if self.damage_fires.layouts.is_empty() {
            return;
        }
        let unit = self.units[ui];
        let Some(kind) = self.abilities.rows.get(ui).map(|row| row.type_key) else {
            return;
        };
        let damaged = unit.hp > 0
            && self
                .damage_fires
                .layouts
                .get(usize::from(kind))
                .and_then(Option::as_ref)
                .is_some_and(|layout| {
                    i64::from(unit.hp) * 1000
                        <= i64::from(self.unit_max_hp(ui)) * i64::from(layout.threshold)
                });
        if let Some(site) = self.damage_fires.active.get(&unit.id) {
            if damaged && site.kind == kind {
                return;
            }
            if let Some(site) = self.damage_fires.active.remove(&unit.id) {
                self.extinguish(&site);
            }
        }
        if damaged {
            self.damage_fires
                .pending
                .push((self.agents[ui].activation, unit.id, kind));
        }
    }

    pub(super) fn ignite_buildings(&mut self) {
        if self.damage_fires.pending.is_empty() {
            return;
        }
        // The roster is sorted by id. Only simultaneous changes need restoring
        // to object activation order before touching the scenario stream.
        self.damage_fires.pending.sort_unstable();
        let count = self.damage_fires.clips.len();
        for i in 0..self.damage_fires.pending.len() {
            let (_, id, kind) = self.damage_fires.pending[i];
            let key = usize::from(kind);
            let Some(layout) = &self.damage_fires.layouts[key] else {
                continue;
            };
            // The type is chosen before inspecting the first offset, even on
            // a building without sockets. Its damage band remains latched.
            let first = self.scenario_rng.range(0..=(count - 1) as u32) as usize;
            let sockets = layout.offsets.len();
            let mut flames = Vec::with_capacity(sockets);
            for socket in 0..sockets {
                let style = (first + socket) % count;
                let clip = self.damage_fires.clips[style];
                let frame = self.scenario_rng.range(0..=clip.frames.saturating_sub(1));
                let offset = self.damage_fires.layouts[key].as_ref().unwrap().offsets[socket];
                let animation =
                    self.admit_timed_animation(clip.duration(frame).max(1), clip.ticks_per_frame);
                flames.push(DamageFireSample {
                    animation,
                    style,
                    frame,
                    offset,
                });
            }
            self.damage_fires
                .active
                .insert(id, Burning { kind, flames });
        }
        self.damage_fires.pending.clear();
    }

    fn extinguish(&mut self, site: &Burning) {
        for flame in &site.flames {
            self.detach_animation(flame.animation);
        }
    }

    pub(super) fn prune_building_fires(&mut self) {
        if self.damage_fires.active.is_empty() {
            return;
        }
        // Selling and scripted removal can cull a building between visits.
        let mut active = core::mem::take(&mut self.damage_fires.active);
        active.retain(|&id, site| {
            let live = self.index_of(id).is_some_and(|ui| {
                self.units[ui].kind == KIND_BASE
                    && self.units[ui].hp > 0
                    && self
                        .abilities
                        .rows
                        .get(ui)
                        .is_some_and(|r| r.type_key == site.kind)
            });
            if !live {
                self.extinguish(site);
            }
            live
        });
        self.damage_fires.active = active;
    }

    pub fn damage_fires(&self, id: u32) -> impl Iterator<Item = DamageFireSample> + '_ {
        self.damage_fires
            .active
            .get(&id)
            .into_iter()
            .flat_map(|site| &site.flames)
            .filter_map(|&flame| {
                let age = self.impact_age(flame.animation)?;
                let clip = self.damage_fires.clips[flame.style];
                if clip.frames == 0 {
                    return None;
                }
                let frame = clip.frame(flame.frame, age);
                Some(DamageFireSample { frame, ..flame })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::battle::{SIDE_ENEMY, SIDE_PLAYER, Unit, UnitAbilityBind, default_hp};
    use alloc::vec;

    fn building() -> Battle {
        let unit = Unit {
            id: 1,
            side: SIDE_PLAYER,
            kind: KIND_BASE,
            x: 1,
            y: 1,
            hp: default_hp(KIND_BASE),
        };
        let enemy = Unit {
            id: 2,
            side: SIDE_ENEMY,
            x: 3,
            ..unit
        };
        let mut battle = Battle::new(4, 4, vec![unit, enemy], vec![false; 16]);
        battle.seed_scenario(3);
        assert!(battle.configure_abilities(
            1,
            UnitAbilityBind {
                type_key: 1,
                ..Default::default()
            }
        ));
        let clip = DamageFireClip {
            frames: 30,
            ticks_per_frame: 2,
            loop_start: 0,
            loop_end: 30,
            loops: -1,
        };
        battle.set_damage_fire_clips(vec![clip; 3]);
        battle.bind_damage_fires(1, 500, vec![(-20, 32), (3, 12)]);
        battle
    }

    fn visit(b: &mut Battle) {
        b.tick += 1;
        b.tick_cooldowns();
        b.ignite_buildings();
        b.visit_projectiles(0);
    }

    #[test]
    fn lightning_selects_a_cycle_and_each_fire_gets_its_own_visited_phase() {
        let mut b = building();
        let mut expected = b.scenario_rng.clone();
        let half = default_hp(KIND_BASE) / 2;
        assert_eq!(b.power_damage(1, half, 0, SIDE_ENEMY, true), half);
        assert_eq!(b.scenario_rng, expected);
        let style = expected.range(0..=2) as usize;
        let phases = [expected.range(0..=29), expected.range(0..=29)];
        // Expire the predecessor exactly when the two-step frame is due.
        b.admit_animation(2);
        visit(&mut b);
        let first: Vec<_> = b.damage_fires(1).collect();
        assert_eq!(first.len(), 2);
        assert_eq!((first[0].style, first[1].style), (style, (style + 1) % 3));
        assert_eq!([first[0].frame, first[1].frame], phases);
        assert_eq!((first[0].offset, first[1].offset), ((-20, 32), (3, 12)));
        assert_ne!(first[0].animation, first[1].animation);
        assert_eq!(b.scenario_rng, expected);
        visit(&mut b);
        assert_eq!(b.damage_fires(1).collect::<Vec<_>>(), first);
        visit(&mut b);
        let frames: Vec<_> = b.damage_fires(1).map(|f| f.frame).collect();
        assert_eq!(frames, [phases[0], (phases[1] + 1) % 30]);
        assert_eq!(b.scenario_rng, expected);
        b.units[0].hp = half + 1;
        visit(&mut b);
        assert!(b.damage_fires(1).next().is_none());
        assert_eq!(b.impact_age(first[0].animation), None);
        b.units[0].hp = half - 1;
        visit(&mut b);
        let next = b.damage_fires(1).next().unwrap();
        assert_ne!(next.animation, first[0].animation);
        assert!(b.remove_structure(1));
        assert!(b.damage_fires(1).next().is_none());
        assert_eq!(b.impact_age(next.animation), None);
    }

    #[test]
    fn red_band_and_empty_offsets_latch_once_but_lethal_damage_never_ignites() {
        let mut b = building();
        b.bind_damage_fires(1, 250, vec![]);
        let mut expected = b.scenario_rng.clone();
        b.units[0].hp = default_hp(KIND_BASE) / 4 + 1;
        visit(&mut b);
        assert_eq!(b.scenario_rng, expected);
        b.units[0].hp -= 1;
        expected.range(0..=2);
        visit(&mut b);
        visit(&mut b);
        assert_eq!(b.scenario_rng, expected);
        assert!(b.damage_fires(1).next().is_none());
        b.units[0].hp = default_hp(KIND_BASE);
        visit(&mut b);
        b.units[0].hp = 0;
        visit(&mut b);
        assert_eq!(b.scenario_rng, expected);
        assert!(b.damage_fires.active.is_empty());
    }

    #[test]
    fn finite_flame_finishes_its_loop_and_outro_from_the_random_start() {
        let clip = DamageFireClip {
            frames: 7,
            ticks_per_frame: 2,
            loop_start: 2,
            loop_end: 5,
            loops: 2,
        };
        assert_eq!(clip.duration(3), 14);
        let sequence: Vec<_> = (0..14).step_by(2).map(|age| clip.frame(3, age)).collect();
        assert_eq!(sequence, [3, 4, 2, 3, 4, 5, 6]);
        assert_eq!(clip.duration(5), 4);
        assert_eq!(clip.frame(5, 2), 6);
    }
}
