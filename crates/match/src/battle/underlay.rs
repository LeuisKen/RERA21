//! Non-interactive artwork below the screen-space shroud. These samples
//! never enter a state response, selection, command, or radar query.

use super::{BattleSession, DriveSamples, KIND_BASE, UnitDto, UnitMeta, VehicleAttitude, unit_dto};
use rera21_sim::battle::{KIND_INFANTRY, KIND_TANK};

#[derive(Clone, Copy, Default)]
pub struct MaskedMobile {
    pub track: Option<DriveSamples>,
    pub floor: i32,
    pub hover: u32,
    pub yaw: Option<u16>,
    pub chassis: VehicleAttitude,
    pub walk: Option<(u32, u8)>,
    pub flying: Option<(bool, u32)>,
}

impl BattleSession {
    /// Visit possible silhouettes only after spatial culling. The last
    /// projected snapshot supplied the exclusions, including whole foundations.
    /// A cloak, terrain disguise or hidden passenger still suppresses the body.
    pub fn visit_shrouded_art(
        &self,
        near: impl Fn(Option<&str>, i32, i32, u32) -> bool,
        mut emit: impl FnMut(&str, UnitDto, Option<MaskedMobile>),
    ) {
        let (Some(battle), Some(_)) = (self.battle.as_ref(), self.vision.as_ref()) else {
            return;
        };
        for &(index, id) in &self.masked_rows {
            let Some(unit) = battle.units().get(index).filter(|u| u.id == id && u.hp > 0) else {
                continue;
            };
            let structure = unit.kind == KIND_BASE;
            let air = battle.sprite_air_height_at(index);
            if !structure && !near(None, unit.x, unit.y, air) {
                continue;
            }
            if !battle.body_visible_at(battle.human_side(), index) || battle.parachuting_at(index) {
                continue;
            }
            let Some(meta) = self.unit_meta.get(&id) else {
                continue;
            };
            if structure {
                if let Some(name) = meta.type_id.as_deref()
                    && near(Some(name), unit.x, unit.y, 0)
                    && battle.buildup(id).is_none()
                {
                    let shape = UnitMeta {
                        max_hp: meta.max_hp,
                        ..Default::default()
                    };
                    let mut dto = unit_dto(unit, shape, false, 0, 0, 0, 0);
                    dto.side = self.view_side(dto.side);
                    emit(name, dto, None);
                }
                continue;
            }
            let infantry = unit.kind == KIND_INFANTRY;
            let apparent = if infantry {
                battle
                    .disclosed_infantry_type(battle.human_side(), index)
                    .and_then(|key| self.rules.as_ref()?.key_by_index(key.checked_sub(1)?))
            } else {
                None
            };
            let Some(name) = apparent.or(meta.type_id.as_deref()) else {
                continue;
            };
            let Some((track, floor, hover, sortie)) = battle.sprite_track_at(index) else {
                continue;
            };
            let mut dto = unit_dto(unit, UnitMeta::default(), sortie, 0, 0, air, 0);
            dto.side = self.view_side(dto.side);
            dto.hp = 1;
            let mut sample = MaskedMobile {
                track,
                floor,
                hover,
                ..Default::default()
            };
            if unit.kind == KIND_TANK {
                sample.yaw = battle
                    .airframe_yaw32(id)
                    .or_else(|| battle.render_body_yaw32(id));
                sample.chassis = Self::chassis_sample(battle, index, id);
            } else if infantry {
                if air != 0 {
                    sample.yaw = battle.body_yaw32(id);
                    sample.flying = battle.flight_infantry_pose(id);
                } else {
                    sample.yaw = battle.infantry_body_yaw32(id);
                    sample.walk = battle.walk_action(id);
                }
            }
            emit(name, dto, Some(sample));
        }
    }
}

use super::{
    Battle, CombatEffect, MissileSample, RoundBatch, RoundHold, Shot, ShotDto, unit_by_sorted_id,
};

#[derive(Clone, Copy)]
pub(super) enum FxRoute {
    Launch,
    Contact,
}

pub(super) struct Release {
    shot: ShotDto,
    key: u16,
    side: u8,
    muzzle: bool,
    rider: bool,
    occupant: Option<bool>,
}

/// Draw-only fire. A visible source can animate without exposing its target.
/// A covered source contributes only the projectile itself.
#[derive(Clone, Copy)]
pub struct MaskedLaunch<'a> {
    pub shot: &'a ShotDto,
    pub type_id: &'a str,
    pub side: u8,
    pub muzzle: bool,
    pub rider: bool,
    pub occupant: Option<bool>,
}

/// Render-only additions to one batch. Fully visible battles borrow the
/// ordinary samples without another allocation or sort. Split only when an
/// actual flight crosses the shroud, retaining the complete step sequence.
#[derive(Default)]
pub(super) struct Underlay {
    pub samples: Vec<MissileSample>,
    pub holds: Vec<RoundHold>,
    pub expansion_blasts: bool,
    launches: Vec<Release>,
    pub contacts: Vec<ShotDto>,
    pub effects: Vec<CombatEffect>,
}

impl Underlay {
    pub fn release(&mut self, mut shot: ShotDto, muzzle: bool, event: &Shot, battle: &Battle) {
        let Some(key) = event.effect.report.and_then(|(key, _)| key.checked_sub(1)) else {
            return;
        };
        let (unit, rider) = if let Some(source) = unit_by_sorted_id(battle.units(), shot.from) {
            (source, false)
        } else if let Some(source) = battle
            .open_transporter(shot.from)
            .and_then(|carrier| unit_by_sorted_id(battle.units(), carrier))
        {
            (source, true)
        } else {
            return;
        };
        shot.to = 0;
        if shot.flight == 0 {
            shot.tx = shot.x;
            shot.ty = shot.y;
            shot.target_lift = 0;
            shot.target_air_height = 0;
        }
        self.launches.push(Release {
            shot,
            key,
            side: unit.side,
            muzzle,
            rider,
            occupant: event.effect.occupant_elite,
        });
    }

    pub fn clear(&mut self) {
        self.samples.clear();
        self.holds.clear();
        self.launches.clear();
        self.contacts.clear();
        self.effects.clear();
    }

    pub fn order(&mut self) {
        self.samples.sort_unstable_by_key(|s| (s.key(), s.tick));
        self.holds.sort_unstable_by_key(|s| (s.key(), s.tick));
    }
}

pub(super) fn record<T: Copy>(
    sample: T,
    visible: bool,
    public: &mut Vec<T>,
    rendered: &mut Vec<T>,
) {
    if !visible && rendered.is_empty() {
        rendered.extend_from_slice(public);
    }
    if !visible || !rendered.is_empty() {
        rendered.push(sample);
    }
    if visible {
        public.push(sample);
    }
}

impl RoundBatch<'_> {
    /// For the world compositor only. UI and sound use the filtered slices.
    pub fn artwork_samples(&self) -> &[MissileSample] {
        let all = &self.session.underlay.samples;
        if all.is_empty() { self.visible } else { all }
    }

    pub fn artwork_holds(&self) -> &[RoundHold] {
        let all = &self.session.underlay.holds;
        if all.is_empty() { self.holds } else { all }
    }

    pub fn masked_launches(&self) -> impl Iterator<Item = MaskedLaunch<'_>> {
        let rules = self.session.rules.as_ref();
        self.session.underlay.launches.iter().filter_map(move |r| {
            Some(MaskedLaunch {
                shot: &r.shot,
                type_id: &rules?.get_by_index(r.key)?.id,
                side: self.session.view_side(r.side),
                muzzle: r.muzzle,
                rider: r.rider,
                occupant: r.occupant,
            })
        })
    }

    pub fn masked_contacts(&self) -> &[ShotDto] {
        &self.session.underlay.contacts
    }
}

impl BattleSession {
    pub fn drain_masked_explosions(&mut self) -> impl Iterator<Item = CombatEffect> + '_ {
        self.underlay
            .effects
            .drain(..)
            .map(Self::project_effect(self.local_side))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masked_fire_keeps_occupant_and_open_port_weapon_at_release() {
        use rera21_sim::battle::{ShotEffect, Unit};
        let actor = |id, kind, y| Unit {
            id,
            x: 1,
            y,
            kind,
            side: rera21_sim::battle::SIDE_PLAYER,
            hp: 100,
        };
        let mut battle = Battle::new(
            8,
            6,
            vec![
                actor(1, KIND_INFANTRY, 1),
                actor(2, KIND_TANK, 2),
                actor(3, KIND_BASE, 3),
                Unit {
                    side: rera21_sim::battle::SIDE_ENEMY,
                    x: 6,
                    ..actor(4, KIND_BASE, 4)
                },
            ],
            vec![false; 48],
        );
        assert!(battle.configure_open_topped(2, true));
        assert!(battle.board(&[(1, 1)], 2, 4, 1));
        let mut layer = Underlay::default();
        let view = super::super::vision::VisionState::new(8, 6);
        for (from, rank) in [(1, None), (3, Some(true))] {
            let event = Shot {
                from,
                to: 4,
                x: 1,
                y: 2,
                tx: 6,
                ty: 4,
                tick: 1,
                flight: 6,
                style: 1,
                anim: [0; 16],
                beam: None,
                slot: 0,
                yaw32: 0,
                hull_yaw32: 0,
                effect: ShotEffect {
                    report: Some((7, 0)),
                    occupant_elite: rank,
                    ..Default::default()
                },
            };
            let mut public = Vec::new();
            super::super::append_visible_fx(
                &mut public,
                &[event],
                &battle,
                Some(&view),
                None,
                FxRoute::Launch,
                |event, visible, covered| {
                    assert!(visible.is_none());
                    let (shot, muzzle) = covered.unwrap();
                    layer.release(shot, muzzle, event, &battle);
                },
            );
            assert!(public.is_empty());
        }
        assert_eq!(layer.launches.len(), 2);
        let rider = &layer.launches[0];
        assert!(rider.rider && !rider.muzzle);
        assert_eq!((rider.key, rider.occupant, rider.shot.to), (6, None, 0));
        let occupant = &layer.launches[1];
        assert!(!occupant.rider && !occupant.muzzle);
        assert_eq!((occupant.key, occupant.occupant), (6, Some(true)));
    }

    #[test]
    fn crossing_keeps_all_draw_steps_and_only_disclosed_samples_for_ui() {
        let mut public = Vec::new();
        let mut rendered = Vec::new();
        for t in 1..=5 {
            record(t, t != 3, &mut public, &mut rendered);
            if t < 3 {
                assert!(rendered.is_empty());
            }
        }
        assert_eq!(public, [1, 2, 4, 5]);
        assert_eq!(rendered, [1, 2, 3, 4, 5]);
        public.clear();
        rendered.clear();
        record(1, false, &mut public, &mut rendered);
        assert!(public.is_empty());
        assert_eq!(rendered, [1]);
    }
}
