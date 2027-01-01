use super::*;
use crate::battle::shot_dto;
use rera21_sim::battle::{CombatVisual, CombatVisualKind, LaserTrace, Shot, ShotEffect};

fn release() -> Shot {
    Shot {
        from: 25,
        to: 15,
        x: 20,
        y: 10,
        tx: 5,
        ty: 7,
        tick: 0,
        flight: 2,
        style: 1,
        anim: [0; 16],
        effect: ShotEffect::default(),
        beam: None,
        slot: 0,
        yaw32: 0,
        hull_yaw32: 0,
    }
}

#[test]
fn beams_follow_each_viewers_palette_without_changing_house_or_world() {
    let start = room();
    let stamp = open(&start, 0).sync_stamp().unwrap();
    let events: Vec<_> = [
        Some((4, Some(19))),
        Some((0, None)),
        Some((1, Some(0))),
        None,
    ]
    .into_iter()
    .map(|owner| {
        let mut event = release();
        event.effect.laser = Some(LaserTrace {
            owner,
            ..Default::default()
        });
        shot_dto(&event, None)
    })
    .collect();
    for (local, sides) in [(0, [4, 0, 1]), (1, [4, 1, 0]), (4, [0, 4, 1])] {
        let peer = open(&start, local);
        let before = peer.sync_stamp().unwrap();
        assert_eq!(before, stamp);
        let state = peer.project_snapshot(events.clone(), events.clone(), Default::default(), None);
        let BattleResponse::State {
            shots,
            impacts: Some(impacts),
            ..
        } = state
        else {
            panic!("expected launch and impact snapshots");
        };
        for batch in [shots, impacts] {
            let owners: Vec<_> = batch.iter().map(|s| s.laser.unwrap().owner).collect();
            assert_eq!(
                owners,
                [
                    Some((sides[0], Some(19))),
                    Some((sides[1], None)),
                    Some((sides[2], Some(0))),
                    None,
                ]
            );
        }
        assert_eq!(peer.sync_stamp(), Some(before));
    }
}

#[test]
fn concealed_launch_uses_the_same_palette_as_the_visible_shooter() {
    let start = room();
    for (local, expected) in [(0, 4), (1, 4), (4, 0)] {
        let mut peer = open(&start, local);
        let before = peer.sync_stamp().unwrap();
        let mut event = release();
        let key = peer.rules.as_ref().unwrap().get("E2").unwrap().index;
        event.effect.report = Some((key + 1, 0));
        peer.underlay.release(
            shot_dto(&event, None),
            true,
            &event,
            peer.battle.as_ref().unwrap(),
        );
        let batch = peer.round_batch();
        let launch = batch.masked_launches().next().unwrap();
        assert_eq!(launch.side, expected);
        assert_eq!(launch.type_id, "E2");
        assert_eq!(peer.sync_stamp(), Some(before));
    }
}

#[test]
fn guest_effects_distinguish_the_victim_from_the_new_owner() {
    use CombatVisualKind::{ControlTaken, InfantryMutation, VehicleDeath};

    let mut peer = open(&room(), 4);
    let before = peer.sync_stamp().unwrap();
    let event = CombatVisual {
        tick: 7,
        target: 25,
        x: 20,
        y: 10,
        deck: 0,
        side: 4,
        footprint: (1, 1),
        kind: ControlTaken { previous_side: 0 },
    };
    peer.visuals.push((event, None, None));
    let (control, _) = peer.drain_combat_visuals().next().unwrap();
    assert_eq!(control.side, 0);
    assert_eq!(control.kind, ControlTaken { previous_side: 4 });

    let mutation = |owner| InfantryMutation {
        owner,
        house: Some(9),
        animation: 11,
        position: [12, 14, 16],
    };
    let victim = CombatVisual {
        side: 1,
        kind: mutation(4),
        ..event
    };
    peer.visuals.push((victim, None, None));
    let (changed, _, _) = peer.drain_combat_effects().next().unwrap();
    assert_eq!(changed.side, 1);
    assert_eq!(changed.kind, mutation(0));

    let explosion = CombatVisual {
        side: 0,
        kind: VehicleDeath,
        ..event
    };
    peer.underlay.effects.push((explosion, None, None));
    let (masked, _, _) = peer.drain_masked_explosions().next().unwrap();
    assert_eq!(masked.side, 4);
    assert_eq!(peer.sync_stamp(), Some(before));
}
