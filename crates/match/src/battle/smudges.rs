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
mod tests;
