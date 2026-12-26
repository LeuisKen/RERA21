use super::*;

#[test]
fn swimming_uses_distinct_directional_and_stationary_actions() {
    let art =
        Ini::parse(b"[Unit]\nSequence=Body\n[Body]\nTread=8,4,4\nSwim=40,6,6\nWetIdle2=88,3,0,E\n")
            .unwrap();
    let sheet = Sheet::read(
        &Ini::default(),
        &art,
        "Unit",
        "Unit",
        91,
        super::super::infantry_sequence(&art, "Unit", 91),
    );
    assert_eq!(sheet.water_frame(0, 0, None, 3), Some(37));
    assert_eq!(sheet.water_frame(2, 3, None, 0), Some(72));
    assert_eq!(sheet.water_frame(0, 0, Some((2, 4)), 0), Some(89));
    assert_eq!(sheet.water_frame(0, 0, Some((2, 12)), 0), Some(36));
    assert_eq!(Sheet::default().water_frame(0, 0, None, 0), None);
}

fn fixture() -> Rc<Sheet> {
    let art = Ini::parse(
        b"[Sprite]\nSequence=Actions\nFireUp=2\nSecondaryFire=4\n\
             [Actions]\nFireUp=8,4,4\nSecondaryFire=40,4,4\nDeployedFire=72,4,4\n\
             Deploy=104,3,0\nUndeploy=107,2,0\nWetAttack=109,4,4\nFireFly=141,4,4\n",
    )
    .unwrap();
    let seqs = super::super::infantry_sequence(&art, "Sprite", 173);
    Rc::new(Sheet::read(
        &Ini::default(),
        &art,
        "Unit",
        "Sprite",
        173,
        seqs,
    ))
}

fn shot() -> ShotDto {
    ShotDto {
        laser: None,
        from: 3,
        to: 7,
        x: 2,
        y: 2,
        tx: 5,
        ty: 5,
        tick: 90_000,
        flight: 0,
        style: 0,
        anim: String::new(),
        impact_light: None,
        animation_id: 0,
        rotary_pair: None,
        gunner_mode: None,
        elite: false,
        beam: None,
        slot: 0,
        yaw32: 45 * 32,
        hull_yaw32: 0,
        source_lift: 0,
        source_air_height: 0,
        target_air_height: 0,
        arc: None,
        projectile_position: None,
        target_lift: 0,
    }
}

fn unit() -> UnitDto {
    UnitDto {
        id: 3,
        side: 0,
        kind: KIND_INFANTRY,
        x: 2,
        y: 2,
        hp: 10,
        type_id: Some("Unit".to_owned()),
        max_hp: None,
        sight: None,
        sortie: false,
        stride: 0,
        stride_age: 0,
        air_height: 0,
        shared_control: false,
        flash_until: 0,
    }
}

#[test]
fn release_starts_on_the_authored_phase_and_repaint_is_read_only() {
    let mut tracks = Tracks::default();
    let fired = shot();
    tracks.note(&fixture(), &fired, false, false, None);
    let play = &tracks.0[&fired.from];
    assert_eq!(play.body(89_999, None), None);
    assert_eq!(play.body(90_000, None), Some(9));
    assert_eq!(play.body(90_000, None), Some(9));
    assert_eq!(play.body(90_001, None), Some(9));
    assert_eq!(play.body(90_002, None), Some(10));
    assert_eq!(play.body(90_005, None), Some(11));
    assert_eq!(play.body(90_006, None), None);
    assert_eq!(tracks.0.len(), 1);
}

#[test]
fn jumpjet_windup_and_release_share_one_strip_on_the_ground_and_in_the_air() {
    let art = Ini::parse(
        b"[Suit]\nSequence=Actions\nFireUp=2\n[Actions]\nFireUp=8,4,4\nFireFly=40,6,6\n",
    )
    .unwrap();
    let rules = Ini::parse(b"[Unit]\nJumpJet=yes\n").unwrap();
    let seqs = super::super::infantry_sequence(&art, "Suit", 88);
    let sheet = Rc::new(Sheet::read(&rules, &art, "Unit", "Suit", 88, seqs));
    for height in [0, 500] {
        let mut fired = shot();
        fired.source_air_height = height;
        let facing = crate::motion::map_facing_from_yaw32(fired.yaw32);
        for stage in 0..=2 {
            let frame = sheet.fire_fly_frame(facing, stage);
            assert_eq!(frame, Some(40 + usize::from(stage)));
            assert_eq!(sheet.fire_fly_frame(facing, stage), frame);
        }
        let mut tracks = Tracks::default();
        tracks.note(&sheet, &fired, false, false, None);
        let mut actor = unit();
        actor.air_height = height;
        for age in 0..4 {
            tracks.expire(fired.tick + age, std::slice::from_ref(&actor));
            let play = &tracks.0[&actor.id];
            assert_eq!(play.body(fired.tick + age, None), Some(42 + age as usize));
        }
        tracks.expire(fired.tick + 4, &[actor]);
        assert!(tracks.0.is_empty());
    }
    assert_eq!(sheet.fire_fly_frame(7, 6), None);
    // Merely sharing the artwork does not give a foot soldier this action.
    let foot = Rc::new(Sheet::read(&Ini::default(), &art, "Unit", "Suit", 88, seqs));
    assert_eq!(
        foot.released(&shot(), false, false, None)
            .unwrap()
            .body(90_000, None),
        Some(9)
    );
}

#[test]
fn a_newer_visible_shot_controls_direction_including_beam_shots() {
    let mut tracks = Tracks::default();
    let sheet = fixture();
    let mut fired = shot();
    fired.slot = 1;
    fired.beam = Some([0, 255, 0]);
    fired.yaw32 = 0;
    fired.tick += 2;
    tracks.note(&sheet, &fired, false, false, None);
    tracks.note(&sheet, &shot(), false, false, None);
    assert_eq!(tracks.0[&3].body(fired.tick, None), Some(40 + 7 * 4 + 2));
    fired.from = 0;
    tracks.note(&sheet, &fired, false, false, None);
    assert!(!tracks.0.contains_key(&0));
}

#[test]
fn prone_pose_and_release_follow_their_authored_body_strips() {
    let art = Ini::parse(
        b"[Sprite]\nSequence=Actions\nFireUp=6\n\
              [Actions]\nDown=30,2,0\nUp=40,2,0\nProne=50,1,0\nCrawl=60,3,0\n\
              FireUp=70,6,0\nFireProne=80,6,0\nSecondaryProne=90,3,0\n",
    )
    .unwrap();
    let sheet = Rc::new(Sheet::read(
        &Ini::default(),
        &art,
        "Unit",
        "Sprite",
        100,
        super::super::infantry_sequence(&art, "Sprite", 100),
    ));
    assert_eq!(sheet.posture_frame(0, 0, (true, 0)), Some(30));
    assert_eq!(sheet.posture_frame(0, 0, (true, 1)), Some(31));
    assert_eq!(sheet.posture_frame(0, 0, (true, 2)), Some(50));
    assert_eq!(sheet.posture_frame(0, 1, (true, 3)), Some(60));
    assert_eq!(sheet.posture_frame(0, 2, (true, 4)), Some(61));
    assert_eq!(sheet.posture_frame(0, 1, (true, 47)), Some(60));
    assert_eq!(sheet.posture_frame(0, 0, (false, 0)), Some(40));
    assert_eq!(sheet.posture_frame(0, 0, (false, 2)), None);
    assert_eq!(sheet.ground_frame(0, (1, 1, true), None), Some(91));
    let fired = shot();
    let mut tracks = Tracks::default();
    tracks.note(&sheet, &fired, false, false, Some((0, 0, true)));
    let play = &tracks.0[&fired.from];
    assert_eq!(play.body(fired.tick, None), Some(80));
    assert_eq!(play.body(fired.tick + 5, None), Some(85));
    assert_eq!(play.body(fired.tick + 6, None), None);
}

#[test]
fn ground_windup_and_recovery_share_the_same_secondary_action() {
    let mut tracks = Tracks::default();
    let sheet = fixture();
    let mut fired = shot();
    fired.slot = 1;
    let facing = crate::motion::map_facing_from_yaw32(fired.yaw32);
    assert_eq!(sheet.ground_frame(facing, (0, 1, false), None), Some(40));
    assert_eq!(sheet.ground_frame(facing, (1, 1, false), None), Some(41));
    let release = (2, 1, false);
    tracks.note(&sheet, &fired, false, false, Some(release));
    let play = &tracks.0[&fired.from];
    assert_eq!(
        play.body(fired.tick, None),
        sheet.ground_frame(facing, release, None)
    );
    assert_eq!(play.body(fired.tick + 1, None), Some(43));
    assert_eq!(play.body(fired.tick + 2, None), None);
}

#[test]
fn deployed_windup_release_and_batched_recovery_share_one_clock() {
    let art = Ini::parse(
        b"[Body]\nSequence=Actions\nFireUp=2\n\
              [Actions]\nFireUp=164,6,6\nDeploy=300,15,0\nDeployedFire=315,6,6\nUndeploy=276,2,2\n",
    )
    .unwrap();
    let seqs = super::super::infantry_sequence(&art, "Body", 363);
    let sheet = Rc::new(Sheet::read(
        &Ini::default(),
        &art,
        "Unit",
        "Body",
        363,
        seqs,
    ));
    let mut fired = shot();
    fired.slot = 1;
    let facing = crate::motion::map_facing_from_yaw32(fired.yaw32);
    let pose = |elapsed| {
        Some(InfantryStance {
            deployed: true,
            elapsed,
        })
    };
    assert_eq!(sheet.ground_frame(facing, (0, 1, false), pose(14)), None);
    for stage in 0..=2 {
        assert_eq!(
            sheet.ground_frame(facing, (stage, 1, false), pose(15 + u32::from(stage))),
            Some(315 + usize::from(stage))
        );
    }
    for release in [Some((2, 1, false)), None] {
        let mut tracks = Tracks::default();
        tracks.note(&sheet, &fired, true, false, release);
        let play = &tracks.0[&fired.from];
        for age in 0..4 {
            assert_eq!(
                play.body(fired.tick + age, pose(17 + age)),
                Some(317 + age as usize)
            );
        }
        assert_eq!(play.body(fired.tick + 4, pose(21)), None);
        tracks.expire(fired.tick + 4, &[unit()]);
        assert!(tracks.0.is_empty());
    }
}

#[test]
fn deployment_transition_precedes_fire_and_undeploy_cancels_it() {
    let playing = fixture().released(&shot(), true, false, None).unwrap();
    let pose = |deployed, elapsed| Some(InfantryStance { deployed, elapsed });
    assert_eq!(playing.body(90_000, pose(true, 2)), None);
    assert_eq!(playing.body(90_001, pose(true, 3)), Some(75));
    assert_eq!(playing.body(90_001, pose(false, 0)), None);
    assert_eq!(playing.body(90_002, pose(true, 4)), None);
    assert_eq!(playing.body(90_004, pose(true, 1)), None);
    assert_eq!(playing.body(90_007, pose(true, 9)), None);
}

#[test]
fn flying_and_hovering_use_authored_rows_every_three_ticks() {
    let art = Ini::parse(b"[Art]\nSequence=Seq\n[Seq]\nFly=12,6,6\nHover=60,6,6").unwrap();
    let seqs = super::super::infantry_sequence(&art, "Art", 108);
    let sheet = Sheet::read(&Ini::default(), &art, "Unit", "Art", 108, seqs);
    assert_eq!(sheet.flight_frame(7, true, 0), Some(12));
    assert_eq!(sheet.flight_frame(7, false, 0), Some(60));
    assert_eq!(sheet.flight_frame(7, false, 1), Some(61));
    assert_eq!(sheet.flight_frame(7, false, 6), Some(60));
    assert_eq!(sheet.flight_frame(6, true, 0), Some(18));
}

#[test]
fn water_and_permanent_flight_use_their_own_authored_frames() {
    assert_eq!(
        fixture()
            .released(&shot(), false, true, None)
            .unwrap()
            .first,
        109
    );
    let rules = Ini::parse(b"[Unit]\nBalloonHover=yes").unwrap();
    let art = Ini::parse(b"[Art]\nSequence=Seq\n[Seq]\nFireFly=12,2,2\nFireUp=28,2,2").unwrap();
    let seqs = super::super::infantry_sequence(&art, "Art", 44);
    let sheet = Rc::new(Sheet::read(&rules, &art, "Unit", "Art", 44, seqs));
    let mut airborne = shot();
    assert_eq!(
        sheet.released(&airborne, false, false, None).unwrap().first,
        28
    );
    airborne.source_air_height = 500;
    let playing = sheet.released(&airborne, false, true, None).unwrap();
    assert_eq!(playing.first, 12);
    assert_eq!(playing.body(airborne.tick + 1, None), Some(13));
    assert_eq!(playing.body(airborne.tick + 2, None), None);
}

#[test]
fn no_synthetic_frame_for_missing_or_out_of_sheet_fire() {
    let art = Ini::parse(b"[Art]\nSequence=Seq\n[Seq]\nFireUp=70,4,0\nDeployedFire=2,0,0").unwrap();
    let seqs = super::super::infantry_sequence(&art, "Art", 64);
    let sheet = Rc::new(Sheet::read(&Ini::default(), &art, "Unit", "Art", 64, seqs));
    assert!(sheet.released(&shot(), false, false, None).is_none());
    assert!(sheet.released(&shot(), true, false, None).is_none());
}

#[test]
fn a_walk_interrupts_ground_recovery_even_if_the_unit_stops_again() {
    let mut tracks = Tracks::default();
    let mut actor = unit();
    let fired = shot();
    tracks.note(&fixture(), &fired, false, false, None);
    assert!(tracks.0.contains_key(&actor.id));
    actor.stride = 7;
    tracks.expire(fired.tick + 1, &[actor]);
    assert!(tracks.0.is_empty());
}

#[test]
fn removal_death_and_fog_drop_only_live_body_tracks() {
    let mut tracks = Tracks::default();
    let sheet = fixture();
    let fired = shot();
    let mut actor = unit();
    tracks.note(&sheet, &fired, false, false, None);
    tracks.expire(fired.tick + 1, std::slice::from_ref(&actor));
    assert!(tracks.0.contains_key(&3));
    tracks.expire(fired.tick + 2, &[]);
    assert!(tracks.0.is_empty());
    tracks.note(&sheet, &fired, false, false, None);
    actor.hp = 0;
    tracks.expire(fired.tick + 1, &[actor]);
    assert!(tracks.0.is_empty());
    tracks.note(&sheet, &fired, false, false, None);
    tracks.expire(fired.tick + 20, &[unit()]);
    assert!(tracks.0.is_empty());
}
