//! Persistent, cosmetic ground changes. Resolve the animation before shroud
//! filtering so the result is independent of the camera and presentation rate.
use super::{BattleSession, CombatVisualKind, FieldSmudge};
pub use rera21_sim::battle::GroundEffect;
use std::collections::HashMap;

#[derive(Clone, Copy)]
struct Pending {
    due: u32,
    animation_id: u64,
    x: i32,
    y: i32,
    effect: GroundEffect,
}

impl Pending {
    fn new(tick: u32, x: i32, y: i32, effect: GroundEffect, animation_id: u64) -> Option<Self> {
        (effect.crater || effect.scorch).then_some(Self {
            due: tick.saturating_add(effect.delay),
            animation_id,
            x,
            y,
            effect,
        })
    }

    // An impact that ended without reaching its middle cannot leave a mark.
    // Unclocked effects and immediate first-frame marks use their creation step.
    fn ready(&self, tick: u32, age: impl FnOnce(u64) -> Option<u32>) -> Option<bool> {
        if tick < self.due {
            return Some(false);
        }
        if self.animation_id == 0 || self.effect.delay == 0 {
            return Some(true);
        }
        Some(age(self.animation_id)? >= self.effect.delay)
    }
}

// Each source receives increasing animation ids from the same visit queue.
// Merge only new requests. An unclocked entry (id zero) keeps its position
// within its source and cannot hold up a later clocked entry in that source.
fn visit_order(
    impacts: impl Iterator<Item = Pending>,
    losses: impl Iterator<Item = Pending>,
    fragments: impl Iterator<Item = Pending>,
) -> impl Iterator<Item = Pending> {
    fn merge(
        left: impl Iterator<Item = Pending>,
        right: impl Iterator<Item = Pending>,
    ) -> impl Iterator<Item = Pending> {
        let mut left = left.peekable();
        let mut right = right.peekable();
        std::iter::from_fn(move || match (left.peek(), right.peek()) {
            (Some(a), Some(b)) if a.animation_id > b.animation_id => right.next(),
            (Some(_), _) => left.next(),
            _ => right.next(),
        })
    }
    merge(merge(impacts, losses), fragments)
}

#[derive(Default)]
pub struct GroundMarks {
    width: usize,
    allowed: Vec<bool>,
    types: Vec<FieldSmudge>,
    animations: HashMap<[u8; 16], GroundEffect>,
    infantry: Vec<Option<GroundEffect>>,
    losses: HashMap<String, Vec<GroundEffect>>,
    lightning: Option<GroundEffect>,
    pending: Vec<Pending>,
}

fn key(name: &str) -> [u8; 16] {
    let mut bytes = [0; 16];
    for (dst, c) in bytes.iter_mut().zip(name.trim().bytes()) {
        *dst = c.to_ascii_uppercase();
    }
    bytes
}

impl GroundMarks {
    pub fn new(width: usize, allowed: Vec<bool>, types: Vec<FieldSmudge>) -> Self {
        Self {
            width,
            allowed,
            types,
            ..Self::default()
        }
    }

    pub(super) fn lightning(&mut self, name: &str) {
        self.lightning = self.animations.get(&key(name)).copied();
    }

    pub fn animation(&mut self, name: &str, effect: GroundEffect) {
        if effect.crater || effect.scorch {
            self.animations.insert(key(name), effect);
        }
    }

    /// A death code names the same clip used for the sprite and particles.
    /// Only clips with a declared ground effect need a simulation slot.
    pub fn infantry(&mut self, code: u8, animation: &str) {
        let Some(&effect) = self.animations.get(&key(animation)) else {
            return;
        };
        let i = usize::from(code);
        if i >= self.infantry.len() {
            self.infantry.resize(i + 1, None);
        }
        self.infantry[i] = Some(effect);
    }

    pub fn vehicle<'a>(&mut self, name: &str, animations: impl Iterator<Item = &'a str>) {
        let choices: Vec<_> = animations
            .map(|s| self.animations.get(&key(s)).copied().unwrap_or_default())
            .collect();
        if choices.iter().any(|m| m.crater || m.scorch) {
            self.losses.insert(name.to_ascii_uppercase(), choices);
        }
    }

    /// Move the terrain mask and ordered catalog once. Structure losses need
    /// them during damage resolution, before the animation pass takes place.
    fn bind(&mut self, battle: &mut rera21_sim::battle::Battle) {
        battle.set_death_marks(std::mem::take(&mut self.infantry));
        battle.field_configure_marks(
            self.width,
            std::mem::take(&mut self.allowed),
            std::mem::take(&mut self.types),
        );
    }

    fn settle(&mut self, battle: &mut rera21_sim::battle::Battle, tick: u32) {
        // Stable iteration lets the first animation reaching its middle
        // claim the footprint. Later effects cannot overwrite the mark.
        self.pending.retain(|mark| {
            match mark.ready(tick, |id| battle.impact_logic_age(id)) {
                Some(false) if mark.animation_id != 0 && mark.effect.delay != 0 => {
                    // The clip is known now. Resolve its later middle in the
                    // same ordered pass as debris and smoke, even offscreen.
                    battle.schedule_ground_contact(
                        mark.animation_id,
                        mark.due,
                        mark.x,
                        mark.y,
                        mark.effect,
                    );
                    return false;
                }
                Some(false) => return true,
                None => return false,
                Some(true) => {}
            }
            let Pending { x, y, effect, .. } = *mark;
            // The animation resolves its family even on ground that rejects
            // all marks. The subsequent variant draw needs a placeable list.
            battle.field_apply_ground_effect(x, y, effect);
            false
        });
    }
}

impl BattleSession {
    pub fn configure_ground_marks(&mut self, mut marks: GroundMarks) {
        if let Some(battle) = self.battle.as_mut() {
            marks.bind(battle);
        }
        self.ground_marks = marks;
    }

    pub fn ground_marks(&self) -> &[FieldSmudge] {
        self.battle.as_ref().map_or(&[], |b| b.field_smudges())
    }

    pub(super) fn settle_ground_marks(&mut self) {
        let marks = &mut self.ground_marks;
        if marks.animations.is_empty() {
            return;
        }
        let Some(battle) = self.battle.as_mut() else {
            return;
        };
        let impacts = battle.impacts().iter().filter_map(|shot| {
            if shot.effect.target_air_height >= 30 || battle.unit_on_bridge(shot.to) {
                return None;
            }
            let anim = self
                .rules
                .as_ref()
                .map_or(shot.anim, |r| r.weapons.shot_art(shot).0);
            let effect = marks
                .animations
                .get(&anim.map(|b| b.to_ascii_uppercase()))
                .copied()?;
            Pending::new(
                shot.tick,
                shot.tx,
                shot.ty,
                effect,
                shot.effect.animation_id,
            )
        });
        let losses = battle
            .combat_visuals()
            .iter()
            .filter_map(|e| {
                if e.deck != 0
                    || !matches!(
                        e.kind,
                        CombatVisualKind::VehicleDeath | CombatVisualKind::BuildingDeath
                    )
                {
                    return None;
                }
                let loss = battle.combat_loss(e.target)?;
                let choices = self
                    .unit_meta
                    .get(&e.target)
                    .and_then(|meta| meta.type_id.as_deref())
                    .and_then(|id| marks.losses.get(id))
                    .map_or(&[][..], Vec::as_slice);
                Some((e, loss, choices))
            })
            .flat_map(|(e, loss, choices)| {
                // Structures place their foundation mark at destruction. Their
                // individual blast clips still resolve on their animation clocks.
                let primary = if matches!(e.kind, CombatVisualKind::VehicleDeath) {
                    loss.explosion.and_then(|i| {
                        let [x, y, _] = loss.origin;
                        Pending::new(
                            e.tick,
                            (x + 128).div_euclid(256),
                            (y + 128).div_euclid(256),
                            *choices.get(i)?,
                            loss.explosion_id,
                        )
                    })
                } else {
                    None
                };
                let cells = loss.bursts.iter().filter_map(move |burst| {
                    let [x, y, _] = burst.position;
                    let mut effect = *choices.get(burst.index)?;
                    effect.delay = effect.delay.saturating_add(burst.delay);
                    Pending::new(
                        e.tick,
                        (x + 128).div_euclid(256),
                        (y + 128).div_euclid(256),
                        effect,
                        burst.animation_id,
                    )
                });
                primary.into_iter().chain(cells)
            });
        let fragments = battle.fragment_effects().iter().filter_map(|emission| {
            if !emission.on_ground {
                return None;
            }
            let effect = marks.animations.get(&emission.name).copied()?;
            let [x, y, _] = emission.position;
            Pending::new(
                emission.tick,
                (x + 128).div_euclid(256),
                (y + 128).div_euclid(256),
                effect,
                emission.animation_id,
            )
        });
        // Lightning is admitted before projectiles, losses and their secondary
        // effects. Its clock remains valid even when the camera cannot see it.
        if let Some(effect) = marks.lightning {
            for event in battle.combat_visuals() {
                if event.deck == 0
                    && let CombatVisualKind::Power(super::PowerPhase::StormImpact { animation }) =
                        event.kind
                    && let Some(mark) =
                        Pending::new(event.tick, event.x, event.y, effect, animation)
                {
                    marks.pending.push(mark);
                }
            }
        }
        marks
            .pending
            .extend(visit_order(impacts, losses, fragments));
        let now = battle.tick_count();
        marks.settle(battle, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl GroundMarks {
        fn request(&mut self, tick: u32, x: i32, y: i32, effect: GroundEffect, id: u64) {
            self.pending.extend(Pending::new(tick, x, y, effect, id));
        }
    }

    fn template(kind: u16, size: u8, burn: bool) -> FieldSmudge {
        FieldSmudge {
            x: 0,
            y: 0,
            kind,
            width: size,
            height: size,
            crater: !burn,
            burn,
        }
    }

    #[test]
    fn death_codes_bind_by_animation_name_without_consuming_other_loss_slots() {
        let mut marks = GroundMarks::default();
        let effect = GroundEffect {
            scorch: true,
            delay: 17,
            ..Default::default()
        };
        marks.animation("Burst", effect);
        marks.infantry(3, "Missing");
        marks.infantry(7, "BURST");
        marks.infantry(8, "burst");
        assert_eq!(marks.infantry[3], None);
        assert_eq!(marks.infantry[7..], [Some(effect), Some(effect)]);
        assert_eq!(marks.animations.get(&key("Burst")), Some(&effect));
    }

    #[test]
    fn shared_cell_and_family_draws_follow_animation_creation_order() {
        let mut marks = GroundMarks::new(
            4,
            vec![true; 4],
            vec![template(1, 1, false), template(2, 1, true)],
        );
        let mut battle = rera21_sim::battle::Battle::new(4, 1, vec![], vec![false; 4]);
        marks.bind(&mut battle);
        battle.seed_scenario(2);
        let crater = GroundEffect {
            crater: true,
            ..Default::default()
        };
        let scorch = GroundEffect {
            scorch: true,
            ..Default::default()
        };
        let mixed = GroundEffect {
            scorch: true,
            ..crater
        };
        // The older pending mark stays first. The loss beats its own impact
        // to cell 0, and the fragment takes the first mixed roll (scorch).
        marks.request(10, 3, 0, GroundEffect { delay: 1, ..crater }, 0);
        let at = |x, effect, id| Pending::new(11, x, 0, effect, id).unwrap();
        marks.pending.extend(visit_order(
            [at(0, crater, 22), at(2, mixed, 26)].into_iter(),
            std::iter::once(at(0, scorch, 20)),
            std::iter::once(at(1, mixed, 21)),
        ));
        marks.settle(&mut battle, 11);
        assert_eq!(
            battle
                .field_smudges()
                .iter()
                .map(|m| (m.x, m.kind))
                .collect::<Vec<_>>(),
            [(3, 1), (0, 2), (1, 2), (2, 1)]
        );
        assert!(marks.pending.is_empty());
    }

    #[test]
    fn unclocked_requests_keep_source_order_without_masking_later_ids() {
        let e = GroundEffect {
            crater: true,
            ..Default::default()
        };
        let at = |x, id| Pending::new(4, x, 0, e, id).unwrap();
        let cells = visit_order(
            [at(0, 3), at(1, 0), at(2, 5)].into_iter(),
            [at(3, 0), at(4, 2), at(5, 6)].into_iter(),
            std::iter::once(at(6, 4)),
        )
        .map(|mark| mark.x)
        .collect::<Vec<_>>();
        assert_eq!(cells, [3, 4, 0, 1, 6, 2, 5]);
    }

    #[test]
    fn ground_contact_tracks_the_actual_middle_visit_of_its_own_animation() {
        let mut marks = GroundMarks::default();
        let e = GroundEffect {
            crater: true,
            delay: 6,
            ..Default::default()
        };
        marks.request(82, 2, 2, e, 41);
        let row = marks.pending[0];
        assert_eq!(row.ready(87, |_| panic!()), Some(false));
        assert_eq!(row.ready(88, |_| Some(4)), Some(false));
        assert_eq!(row.ready(89, |_| Some(5)), Some(false));
        assert_eq!(row.ready(90, |id| (id == 41).then_some(6)), Some(true));
        assert_eq!(row.ready(90, |_| None), None);
    }

    #[test]
    fn middle_frame_respects_footprint_and_falls_back_to_small_if_blocked() {
        let mut marks = GroundMarks::new(
            4,
            vec![true; 12],
            vec![
                template(1, 1, false),
                template(2, 2, false),
                template(3, 1, true),
            ],
        );
        let mut b = rera21_sim::battle::Battle::new(4, 3, vec![], vec![false; 12]);
        marks.bind(&mut b);
        let big = GroundEffect {
            crater: true,
            big: true,
            delay: 10,
            ..Default::default()
        };
        marks.request(2, 0, 0, big, 0);
        marks.request(2, 3, 0, big, 0);
        marks.request(2, -1, 0, big, 0);
        marks.settle(&mut b, 11);
        assert!(b.field_smudges().is_empty());
        marks.settle(&mut b, 12);
        assert_eq!(
            b.field_smudges().iter().map(|m| m.kind).collect::<Vec<_>>(),
            [2, 1]
        );
        marks.request(
            12,
            1,
            1,
            GroundEffect {
                scorch: true,
                ..Default::default()
            },
            0,
        );
        marks.settle(&mut b, 12);
        assert_eq!(b.field_smudges().len(), 2);
    }

    #[test]
    fn mixed_effect_selects_family_before_available_variants() {
        let mut marks = GroundMarks::new(
            4,
            vec![true; 12],
            vec![template(1, 1, false), template(2, 2, true)],
        );
        let mut b = rera21_sim::battle::Battle::new(4, 3, vec![], vec![false; 12]);
        marks.bind(&mut b);
        let e = GroundEffect {
            crater: true,
            scorch: true,
            ..Default::default()
        };
        // A narrow scorch can use the only fitting scorch, even if large.
        // The same request at an edge must not switch to a small crater.
        b.seed_scenario(5);
        marks.request(1, 0, 0, e, 0);
        marks.request(1, 3, 2, e, 0);
        marks.settle(&mut b, 1);
        assert_eq!(b.field_smudges().len(), 1);
        assert_eq!(b.field_smudges()[0].kind, 2);
        marks.request(2, 3, 2, e, 0);
        marks.settle(&mut b, 2);
        assert_eq!(b.field_smudges()[1].kind, 1);
    }

    #[test]
    fn rejected_ground_consumes_only_the_family_roll_at_the_middle() {
        let mut marks = GroundMarks::new(
            2,
            vec![false, true],
            vec![template(1, 1, false), template(2, 1, true)],
        );
        let mut battle = rera21_sim::battle::Battle::new(2, 1, vec![], vec![false; 2]);
        marks.bind(&mut battle);
        battle.seed_scenario(2);
        let mixed = GroundEffect {
            crater: true,
            scorch: true,
            delay: 3,
            ..Default::default()
        };
        // A cancelled animation never reaches its middle. The next two
        // effects resolve to a blocked scorch and a placeable crater.
        marks.request(1, 1, 0, mixed, 71);
        marks.request(1, 0, 0, mixed, 0);
        marks.request(1, 1, 0, mixed, 0);
        marks.settle(&mut battle, 3);
        assert!(battle.field_smudges().is_empty());
        marks.settle(&mut battle, 4);
        marks.settle(&mut battle, 4);
        assert!(marks.pending.is_empty());
        assert_eq!(
            battle.field_smudges(),
            &[FieldSmudge {
                x: 1,
                ..template(1, 1, false)
            }]
        );
    }

    #[test]
    fn narrow_effect_prefers_a_small_mark_regardless_of_catalogue_order() {
        let effect = GroundEffect {
            scorch: true,
            ..Default::default()
        };
        for mut rows in [
            vec![template(1, 1, true), template(2, 2, true)],
            vec![template(2, 2, true), template(1, 1, true)],
        ] {
            rows.push(template(3, 2, true));
            let mut marks = GroundMarks::new(3, vec![true; 9], rows);
            let mut battle = rera21_sim::battle::Battle::new(3, 3, vec![], vec![false; 9]);
            marks.bind(&mut battle);
            marks.request(0, 0, 0, effect, 0);
            marks.settle(&mut battle, 0);
            assert_eq!(battle.field_smudges(), &[template(1, 1, true)]);
        }
    }
}
