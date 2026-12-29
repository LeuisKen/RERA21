use super::*;
use crate::art::effects::{Cel, View};
use crate::terrain::test_terrain_with_map;
use rera21_assets::pal::Palette;
use rera21_match::battle::debris::{Flight, Motion};
use rera21_match::battle::{CombatVisualKind, Random};

fn event() -> CombatVisual {
    CombatVisual {
        tick: 80_000,
        target: 41,
        x: 8,
        y: 8,
        deck: 0,
        side: 1,
        footprint: (1, 1),
        kind: CombatVisualKind::VehicleDeath,
    }
}

fn marker(name: &str) -> Rc<Clip> {
    colored_marker(name, [255; 4])
}

fn colored_marker(name: &str, color: [u8; 4]) -> Rc<Clip> {
    Rc::new(Clip {
        running_frames: 0,
        full_light: true,
        above_fog: false,
        name: name.to_owned(),
        bytes: Vec::new(),
        palette: Palette::parse(&[0; 768]).unwrap(),
        first: 0,
        rate: 900,
        normalized: false,
        opacity: Some(255),
        bounds: vec![[0, 0, 1, 1]],
        frames: vec![OnceCell::from(Some(Cel {
            dx: 0,
            dy: 0,
            image: Image::new(1, 1, color.to_vec()),
        }))],
    })
}

#[test]
fn debris_loop_end_excludes_trailing_images_and_honors_repeat_count() {
    let ini = Ini::parse(
        b"[Shard]\nLoopEnd=15\nLoopCount=-1\n[Wheel]\nLoopStart=1\nLoopEnd=4\nLoopCount=2\n",
    )
    .unwrap();
    let shard = Cycle::read(&ini, "Shard", 0, 30);
    assert_eq!([14, 15, 29, 30].map(|i| shard.frame(i)), [14, 0, 14, 0]);
    assert_eq!(
        [0, 1, 11, 15, 20, 21, 26, 30].map(|age| shard.image_at(age, 1)),
        [0, 0, 10, 14, 4, 5, 10, 14]
    );
    let wheel = Cycle::read(&ini, "Wheel", 0, 5);
    assert_eq!([0, 3, 4, 6, 7].map(|i| wheel.frame(i)), [0, 3, 1, 3, 3]);
}

#[test]
fn explicit_part_lists_and_fallbacks_resolve_before_art_is_loaded() {
    let rules = Ini::parse(
        b"[General]\nMetallicDebris=Small,Large\n[Hull]\nExplosion=A,B\nExplodes=yes\nMaxDebris=3\n\
              [Carrier]\nDebrisTypes=Wheel,Tire\nDebrisMaximums=2,4\nMaxDebris=5\nDebrisAnims=Plate\n\
              [Scout]\nDebrisAnims=Unknown,Plate\nExplosion=Missing,Visible\nMaxDebris=2\n",
    )
    .unwrap();
    let art = Ini::parse(b"[Plate]\nMinZVel=25\nMaxXYVel=25\nRandomRate=220,600\n").unwrap();
    let profile = |id| Art::combat_loss_profile(&rules, &art, id, None, &LossArt::default(), |_| 0);
    let hull = profile("Hull");
    assert_eq!(hull.explosions, 2);
    assert!(hull.force_last);
    assert_eq!(debris_names(&rules, "Hull"), ["Small", "Large"]);
    let carrier = profile("Carrier");
    assert_eq!(carrier.voxel_maximums, [2, 4]);
    assert!(carrier.pieces.iter().all(|p| p.voxel));
    let scout = profile("Scout");
    assert_eq!(scout.explosions, 2);
    assert_eq!(scout.pieces.len(), 2);
    assert_eq!(scout.pieces[1].vertical, (25_000, 3_500));
    assert_eq!(scout.pieces[1].delay, (1, 1));
    assert_eq!(profile("Missing").pieces.len(), 0);
}

#[test]
fn visual_defaults_bind_real_materials_without_forcing_a_fragment() {
    let rules = Ini::parse(
        b"[AudioVisual]\nMetallicDebris=Hull,Panel\n[Tank]\nMaxDebris=2\n\
              [Building]\nDebrisAnim=Sheet\n[Local]\nDebrisAnims=Plate\nDebrisAnim=Sheet\n\
              [Empty]\nDebrisAnims=\n[Disabled]\nDebrisTypes=<none>\n",
    )
    .unwrap();
    let art = Ini::parse(b"[Hull]\nBouncer=yes\n[Panel]\nBouncer=yes\n").unwrap();
    let profile = Art::combat_loss_profile(&rules, &art, "Tank", None, &LossArt::default(), |_| 1);
    assert_eq!(debris_names(&rules, "Tank"), ["Hull", "Panel"]);
    assert_eq!(debris_names(&rules, "Building"), ["Sheet"]);
    assert_eq!(debris_names(&rules, "Local"), ["Plate"]);
    assert!(debris_names(&rules, "Empty").is_empty());
    assert!(debris_names(&rules, "Disabled").is_empty());
    assert_eq!(profile.materials.len(), 2);
    assert!(
        profile
            .materials
            .iter()
            .all(|material| !material.stationary)
    );
    assert!(profile.roll(&mut || 0).pieces.is_empty());
    let mut draws = [1, 1].into_iter();
    let loss = profile.roll(&mut || draws.next().unwrap_or(0));
    assert_eq!(loss.pieces.len(), 1);
    assert_eq!(loss.pieces[0].0, 1);
}

#[test]
fn metallic_override_keeps_the_original_slot_boundaries() {
    let raw = "Part,".repeat(30);
    let ini = format!("[AudioVisual]\nMetallicDebris={raw}\n");
    let defaults = Ini::parse(ini.as_bytes()).unwrap();
    let slots = metallic_debris(&defaults);
    assert_eq!(slots.len(), 26);
    assert_eq!(slots.last().unwrap(), "Pa");
    let local = format!("{ini}[General]\nMetallicDebris=Custom\n");
    assert_eq!(
        metallic_debris(&Ini::parse(local.as_bytes()).unwrap()),
        ["Custom"]
    );
    let empty = format!("{ini}[General]\nMetallicDebris=\n");
    assert!(metallic_debris(&Ini::parse(empty.as_bytes()).unwrap()).is_empty());
}

#[test]
fn loss_registry_and_art_bind_before_rolls_without_renumbering() {
    let rules =
        Ini::parse(b"[Animations]\n1=Spark\n2=Smoke\n[Plant]\nExplosion=Late,SPARK,Smoke\n")
            .unwrap();
    let art = Ini::parse(b"[Late]\nRate=60\n[Spark]\nRate=60\n").unwrap();
    let ticks = |profile| {
        let bindings = LossArt::new(profile, &rules, &art);
        let loss = Art::combat_loss_profile(&rules, &art, "Plant", None, &bindings, |_| 8);
        assert_eq!(loss.explosions, 3);
        loss.explosions_ticks
    };
    assert_eq!(ticks("yuri"), [0, 8, 0]);
    assert_eq!(ticks("ra2"), [8, 8, 8]);
}

#[test]
fn structure_bursts_keep_delays_positions_and_simulation_clocks() {
    use rera21_match::battle::debris::BuildingBurst;
    let mut art = Art::bare_beams_host();
    let lib = Library::empty(crate::library::ProfileId::Yuri);
    let plan = Plan {
        explosions: vec![None, Some("Blast".into()), Some("Unused".into())],
        pieces: vec![],
    };
    art.effects
        .clips
        .insert("Blast".into(), Some(marker("Blast")));
    let burst = BuildingBurst {
        index: 1,
        position: [91, 22, 0],
        animation_id: 12,
        delay: 3,
    };
    let loss = Loss {
        explosion: Some(1),
        bursts: vec![
            BuildingBurst {
                index: 0,
                animation_id: 11,
                ..burst
            },
            burst,
        ],
        ..Loss::default()
    };
    let e = event();
    assert!(art.queue_combat_loss(&lib, &plan, e, &loss).is_none());
    assert_eq!(art.effects.victims.len(), 1);
    for (age, visible) in [(0, None), (2, None), (3, Some(0)), (3, Some(0))] {
        art.sync_impact_clocks(|id| (id == 12).then_some(age));
        art.expire_combat_effects(e.tick + 12);
        let shown = &art.effects.victims[0];
        assert_eq!(shown.origin, Some(burst.position));
        assert_eq!(shown.age(e.tick + 12), visible);
    }
    art.sync_impact_clocks(|_| None);
    assert!(art.effects.victims.is_empty());
}

#[test]
fn missing_art_does_not_renumber_flights_and_redraw_never_advances_them() {
    let lib = Library::empty(crate::library::ProfileId::Yuri);
    let plan = Plan {
        explosions: vec![None, Some("Blast".into()), Some("Unused".into())],
        pieces: vec!["Missing".into(), "Wheel".into(), "Unused".into()],
    };
    let mut art = Art::bare_beams_host();
    art.effects
        .clips
        .insert("Blast".into(), Some(marker("Blast")));
    art.effects.debris.parts.insert("Missing".into(), None);
    art.effects.debris.parts.insert(
        "Wheel".into(),
        Some(Rc::new(Part {
            body: Body::Voxel("Wheel".to_owned()),
        })),
    );
    let e = event();
    let loss = Loss {
        pieces: vec![(0, Motion::default()), (1, Motion::default())],
        explosion: Some(1),
        first_piece_id: 31,
        ..Loss::default()
    };
    let blast = art.queue_combat_loss(&lib, &plan, e, &loss).unwrap();
    assert_eq!(blast.name, "Blast");
    assert!(!art.effects.clips.contains_key("Unused"));
    assert!(!art.effects.debris.parts.contains_key("Unused"));
    assert_eq!(art.effects.debris.flying.len(), 1);
    for age in [0, 1, 1, 5] {
        let sample = FragmentSample {
            stationary: false,
            age,
            position: [2048, 2048, 30],
            floor: 0,
            delay: 1,
            angle: 0,
        };
        art.sync_fragments(|id| {
            assert_eq!(id, 32);
            Some(sample)
        });
        let piece = &art.effects.debris.flying[0];
        assert_eq!(piece.event.tick, e.tick);
        assert_eq!(piece.sample, Some(sample));
    }
    art.sync_fragments(|_| None);
    assert!(art.effects.debris.flying.is_empty());
}

#[test]
fn a_building_blast_uses_the_simulated_center_once_and_expires_on_its_clock() {
    let mut art = Art::bare_beams_host();
    art.enable_effect_report();
    let e = CombatVisual {
        footprint: (3, 2),
        kind: CombatVisualKind::BuildingDeath,
        ..event()
    };
    let land = test_terrain_with_map(16, 16, [0, 0, 16, 16], vec![(8, 8, 0, 13)]);
    let mut canvas = Canvas::new();
    art.effects.victims.push(super::super::Playing {
        event: e,
        clip: marker("Blast"),
        origin: Some([9 * 256, 8 * 256 + 128, 0]),
        animation_id: 8,
        animation_age: 0,
        interval: 1,
        delay: 0,
    });
    for _ in 0..2 {
        art.reset_effect_report();
        art.sync_impact_clocks(|id| (id == 8).then_some(0));
        art.paint_combat(&mut canvas, &View::unlit(&land, (0, 0), e.tick));
        assert_eq!(art.effect_report(), [(41, "Blast", 0, 571, 742)]);
    }
    art.sync_impact_clocks(|_| None);
    art.reset_effect_report();
    art.paint_combat(&mut canvas, &View::unlit(&land, (0, 0), e.tick + 1));
    assert!(art.effect_report().is_empty());
}

#[test]
fn death_blast_under_hull_but_incoming_contact_over_both() {
    let mut art = Art::bare_beams_host();
    art.enable_effect_report();
    let e = event();
    let land = test_terrain_with_map(16, 16, [0, 0, 16, 16], vec![(8, 8, 0, 13)]);
    let mut canvas = Canvas::new();
    let red = [255, 0, 0, 255];
    let blue = [0, 0, 255, 255];
    let green = [0, 255, 0, 255];
    art.effects.victims.push(super::super::Playing {
        event: e,
        clip: colored_marker("Hull", blue),
        origin: Some([0; 3]),
        animation_id: 8,
        animation_age: 0,
        interval: 1,
        delay: 0,
    });
    // The incoming impact record opens before its damage triggers the other two.
    for (clock, name, color) in [(9, "Incoming", red), (7, "Payload", green)] {
        art.note_debris_animation(
            e.target,
            (0, 0),
            (e.x, e.y, 0),
            e.tick,
            clock,
            &colored_marker(name, color),
        );
    }
    for (last, top) in [(9, red), (8, blue), (8, blue), (7, green)] {
        art.sync_impact_clocks(|id| (id <= last).then_some(0));
        art.reset_effect_report();
        art.paint_combat(&mut canvas, &View::unlit(&land, (0, 0), e.tick));
        let pixel = (480 * canvas.w + 556) * 4;
        assert_eq!(canvas.pixels[pixel..pixel + 4], top);
        let drawn = art.effect_report();
        let names: Vec<_> = drawn.iter().map(|row| row.1).collect();
        assert_eq!(names, ["Payload", "Hull", "Incoming"][..last as usize - 6]);
    }
}

#[test]
fn hull_and_contact_share_the_subcell_and_follow_their_own_clocks() {
    let mut art = Art::bare_beams_host();
    art.enable_effect_report();
    let e = CombatVisual {
        x: 52,
        y: 68,
        ..event()
    };
    let land = test_terrain_with_map(80, 80, [0, 0, 80, 80], vec![(52, 68, 2, 13)]);
    let mut canvas = Canvas::new();
    art.effects.victims.push(super::super::Playing {
        event: e,
        clip: marker("Hull"),
        origin: Some([13418, 17408, 208]),
        animation_id: 8,
        animation_age: 0,
        interval: 1,
        delay: 0,
    });
    art.note_debris_animation(
        e.target,
        (-467, 1776),
        (e.x, e.y, 2),
        e.tick,
        9,
        &marker("Contact"),
    );
    for (age, expected) in [(0, 2), (0, 2), (1, 1), (2, 0)] {
        let tick = e.tick + age;
        art.sync_impact_clocks(|id| (age == 0 || (age == 1 && id == 8)).then_some(0));
        art.expire_combat_effects(tick);
        art.reset_effect_report();
        art.paint_combat(&mut canvas, &View::unlit(&land, (-420, 1980), tick));
        let report = art.effect_report();
        assert_eq!(report.len(), expected);
        if expected > 0 {
            assert_eq!(report[0].1, "Hull");
            assert_eq!((report[0].3, report[0].4), (509, 276));
        }
        if expected == 2 {
            assert_eq!(report[1].1, "Contact");
            assert_eq!(report[0].3, report[1].3);
            assert_eq!(report[0].4, report[1].4);
        }
    }
}

#[test]
fn airborne_sprite_and_shadow_use_independent_vertical_rounding() {
    let origin = (-390, 1815);
    // Two fragments first moved after the loss, the last one during it.
    for (vx, vy, vz, age, dx, dy, shadow) in [
        (-2, -10, 30, 23, 22, -65, -17),
        (-18, 9, 27, 23, -72, -51, -13),
        (-3, -18, 39, 24, 43, -109, -31),
    ] {
        let m = Motion {
            z: 30 * SCALE,
            vx: vx * SCALE,
            vy: vy * SCALE,
            vz: vz * SCALE,
            ..Motion::default()
        };
        let mut flight = Flight::new(m, 55 * 256, 68 * 256, 208);
        for _ in 0..age {
            flight.step();
        }
        let (wx, wy, z) = flight.position();
        let (x, y) = project([wx, wy, z]);
        assert_eq!((x - origin.0, y - origin.1), (dx, dy));
        assert_eq!(y + lift(z - 208) - origin.1, shadow);
    }
}

#[test]
fn a_batched_trail_and_landing_are_visible_only_while_their_clocks_live() {
    let mut art = Art::bare_beams_host();
    art.enable_effect_report();
    let e = event();
    let land = test_terrain_with_map(16, 16, [0, 0, 16, 16], vec![]);
    let mut canvas = Canvas::new();
    for (offset, id, name) in [(2, 1, "Trail"), (4, 2, "Trail"), (6, 3, "Landing")] {
        art.note_debris_animation(
            e.target,
            (0, 210),
            (8, 8, 2),
            e.tick + offset,
            id,
            &marker(name),
        );
    }
    art.sync_impact_clocks(|id| (id == 3).then_some(0));
    for _ in 0..2 {
        art.reset_effect_report();
        art.paint_ground_contacts(&mut canvas, &View::unlit(&land, (0, 0), e.tick + 6));
        assert_eq!(art.effect_report(), vec![(41, "Landing", 0, 556, 690)]);
    }
    art.sync_impact_clocks(|_| None);
    art.reset_effect_report();
    art.paint_ground_contacts(&mut canvas, &View::unlit(&land, (0, 0), e.tick + 7));
    assert!(art.effect_report().is_empty());
}

#[test]
#[ignore = "requires RERA21_GAME_ROOT with the player's mounted game data"]
fn mounted_tank_loss_uses_an_explosion_and_real_debris_frames() {
    check_tank_debris("yuri");
}

#[test]
#[ignore = "requires RERA21_GAME_ROOT with the player's mounted RA2 data"]
fn mounted_ra2_tank_debris() {
    check_tank_debris("ra2");
}

fn check_tank_debris(profile: &str) {
    let root = std::env::var_os("RERA21_GAME_ROOT").expect("set RERA21_GAME_ROOT");
    let lib = Library::open(&[root.into()], profile).unwrap();
    let mut art = Art::bare_beams_host();
    art.enable_effect_report();
    art.rules = crate::art::load_ini_chain(&lib, lib.rules_ini_names());
    art.art_ini = crate::art::load_ini_chain(&lib, lib.art_ini_names());
    let plan = art.loss_plan("MTNK");
    assert!(art.effects.debris.parts.is_empty());
    assert!(art.effects.clips.is_empty());
    let profile = Art::combat_loss_profile(
        &art.rules,
        &art.art_ini,
        "MTNK",
        None,
        &LossArt::default(),
        |_| 1,
    );
    assert_eq!(profile.max, 2);
    // The stock list fills the General field. Its final partial name keeps a
    // simulation slot, even though there is no corresponding image.
    let slots = [
        "DBRIS1LG", "DBRIS2LG", "DBRIS3LG", "DBRIS4LG", "DBRIS5LG", "DBRIS6LG", "DBRIS7LG",
        "DBRIS8LG", "DBRIS9LG", "DBRS10LG", "DBRIS1SM", "DBRIS2SM", "DBRIS3SM", "DBRIS4SM", "D",
    ];
    assert_eq!(debris_names(&art.rules, "MTNK"), slots);
    assert_eq!(profile.materials.len(), slots.len());
    for (material, piece) in profile.materials.iter().zip(&plan.pieces) {
        assert_eq!(material.stationary, art.fragment_art(&lib, piece).is_none());
    }
    assert_eq!(profile.explosions_ticks.len(), 5);
    assert_eq!(plan.explosions.len(), 5);
    assert_eq!(plan.pieces.len(), slots.len());
    for (piece, name) in plan.pieces.iter().zip(slots) {
        assert_eq!(piece, name);
        let piece = art.fragment_art(&lib, piece);
        if name == "D" {
            assert!(piece.is_none());
        } else {
            let Body::Frames(clip, ..) = &piece.as_ref().unwrap().body else {
                panic!("expected sheet for {name}");
            };
            assert!(clip.name.eq_ignore_ascii_case(name));
        }
    }
    assert!(matches!(
        art.fragment_art(&lib, "TIRE").unwrap().body,
        Body::Voxel(_)
    ));
    let e = event();
    let land = test_terrain_with_map(16, 16, [0, 0, 16, 16], vec![(8, 8, 0, 13)]);
    let mut canvas = Canvas::new();
    let now = e.tick + 2;
    let mut expected = Vec::new();
    let mut samples = HashMap::new();
    let mut visible = 0;
    for target in 1..=16 {
        let mut rng = Random::from_seed(target);
        let mut loss = profile.roll(&mut || rng.next_u32());
        loss.first_piece_id = u64::from(target) * 2;
        loss.origin = [2048, 2048, 0];
        art.note_combat_effect(
            &lib,
            CombatVisual { target, ..e },
            Some("MTNK"),
            Some(&loss),
            Some(&land),
        );
        for (slot, &(index, motion)) in loss.pieces.iter().enumerate() {
            let mut f = Flight::new(motion, 2048, 2048, 0);
            f.step();
            let (x, y, z) = f.position();
            let position = [x, y, z];
            samples.insert(
                loss.first_piece_id + slot as u64,
                FragmentSample {
                    stationary: false,
                    age: 1,
                    delay: f.delay,
                    angle: f.angle,
                    position,
                    floor: 0,
                },
            );
            visible += usize::from(slots[index] != "D");
            let m = profile.materials[index];
            if m.trailer.name[0] != 0 && now.is_multiple_of(m.interval) {
                art.note_fragment_effect(
                    &lib,
                    &land,
                    FragmentEffect {
                        target,
                        tick: now,
                        position,
                        animation_id: 0,
                        name: m.trailer.name,
                        on_ground: false,
                    },
                );
                expected.push((target, m.trailer.name));
            }
        }
    }
    art.sync_fragments(|id| samples.get(&id).copied());
    let n = art.effects.debris.flying.len();
    assert!((1..=16).contains(&n));
    assert_eq!(visible, n);
    art.paint_combat(&mut canvas, &View::unlit(&land, (0, 0), now));
    let report = art.effect_report();
    let (blasts, trails) = report.split_at(16);
    for (target, &(id, name, ..)) in (1..=16).zip(blasts) {
        assert_eq!(id, target);
        assert!(plan.explosions.iter().flatten().any(|slot| slot == name));
    }
    assert!(!expected.is_empty());
    assert_eq!(expected.len(), trails.len());
    for (&(id, name, ..), (target, raw)) in trails.iter().zip(expected) {
        assert_eq!(id, target);
        assert!(
            name.eq_ignore_ascii_case(
                std::str::from_utf8(&raw)
                    .unwrap()
                    .trim_end_matches(char::from(0))
            )
        );
    }
    art.reset_effect_report();
    // The pass of units lost in the air leaves these pieces to the later one.
    art.paint_debris(&mut canvas, &lib, (0, 0), true);
    assert!(art.effect_report().is_empty());
    art.paint_debris(&mut canvas, &lib, (0, 0), false);
    let report = art.effect_report();
    assert_eq!(report.len(), n);
    for (piece, &(id, name, ..)) in art.effects.debris.flying.iter().zip(&report) {
        let Body::Frames(clip, ..) = &piece.part.body else {
            panic!("expected an animated sheet fragment");
        };
        assert_eq!((id, name), (piece.event.target, clip.name.as_str()));
    }
}
