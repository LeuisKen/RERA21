//! Native HUD, score transition and silent mixer with mounted skirmish assets.
use super::{BattleResponse, Canvas, Game, clamp_cam, startup};
use crate::{canvas::as_pixels, config, menu::font::Overlay, platform, scenario};
use rera21_match::battle::OrderTarget;
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{env, fs, process::Command};

/// A separate process per recording isolates both the device and the settings
/// without changing other tests' environment. Set RERA21_DEFEAT_OUTPUT to keep
/// the PNGs, simulation traces and the mixer's own sample log.
#[test]
#[ignore = "requires both game profiles in RERA21_ASSETS"]
fn mounted_skirmish_defeat() {
    if let Ok(case) = env::var("RERA21_DEFEAT_CASE") {
        let dir = PathBuf::from(env::var_os("RERA21_AUDIO_CAPTURE").unwrap());
        play(&case, &dir);
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root =
        env::var_os("RERA21_DEFEAT_OUTPUT").map_or_else(|| tmp.path().to_owned(), PathBuf::from);
    for profile in ["ra2", "yuri"] {
        for case in [
            "attack",
            "mid",
            "loss",
            "sale",
            "mid-sale",
            "dual-sale",
            "truck",
        ] {
            let dir = root.join(format!("{profile}-{case}"));
            let status = Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "game::defeat_tests::mounted_skirmish_defeat",
                    "--ignored",
                    "--nocapture",
                ])
                .env("RUST_MIN_STACK", "33554432")
                .env("RERA21_CONFIG_DIR", dir.join("settings"))
                .env("RERA21_AUDIO_CAPTURE", &dir)
                .env("RERA21_PROFILE", profile)
                .env("RERA21_DEFEAT_CASE", case)
                .status()
                .unwrap();
            assert!(status.success(), "{profile}/{case}: {status}");
        }
    }
}

fn click(game: &mut Game, id: u32, force: bool) {
    let poses = &game.views.displayed.as_ref().unwrap().poses;
    let p = *poses.iter().find(|p| p.id == id).unwrap();
    for action in ["move", "down", "up"] {
        game.pointer(action, p.x, p.y - 7, false, force);
    }
}

fn play(case: &str, dir: &Path) {
    let profile = env::var("RERA21_PROFILE").unwrap();
    let truck = case == "truck";
    let mid = truck || matches!(case, "mid" | "mid-sale");
    let loss = case == "loss";
    let dual = case == "dual-sale";
    let sale = truck || matches!(case, "sale" | "mid-sale" | "dual-sale");
    let third = config::Setup::side_for_row(2);
    let side = u8::from(!loss);
    let mut cfg = config::parse_from(
        [
            "--vanilla",
            "--offscreen",
            "--frames=1",
            "--profile",
            &profile,
        ]
        .map(str::to_owned),
        env::var_os("RERA21_ASSETS"),
    )
    .unwrap();
    cfg.setup.unit_count = 0;
    cfg.setup.seed = Some(2048);
    cfg.setup.rows[1].country = 0;
    if sale {
        cfg.setup.credits = 0;
    }
    if mid || dual {
        cfg.map = scenario::generated::name(3, 2048);
        cfg.setup.rows[2].cpu = 2;
        cfg.setup.rows[2].color = 3;
    }
    assert!(
        !dir.join("events.tsv").exists(),
        "use a fresh recording directory"
    );
    let mut game = Game::new(cfg).unwrap();
    game.intro_pending = false;
    game.commit_skirmish_countries();
    startup::mount_side(&mut game.lib, game.cfg.faction).unwrap();
    let mut focus = (0, 0);
    let mut first = 0;
    // Replace the opening roster only. Rules, map, effects, short-game flag
    // and default skirmish clock still come from the normal startup path.
    let scene = scenario::load_test_roster(&mut game.lib, &mut game.cfg, |req| {
        req.shroud = !sale;
        let index = req.units.iter().position(|u| u.side == side).unwrap();
        let original = req.units.remove(index);
        req.types.remove(&original.id.to_string());
        focus = (original.x, original.y);
        first = req
            .units
            .iter()
            .map(|u| u.id)
            .max()
            .unwrap()
            .max(original.id)
            + 1;
        let other = (sale && (mid || dual)).then(|| {
            let index = req.units.iter().position(|u| u.side == third).unwrap();
            let anchor = req.units.remove(index);
            req.types.remove(&anchor.id.to_string());
            anchor
        });
        let mut place = |anchor: &super::UnitDto, offset, owner, name: &str, kind, dx, hp| {
            let mut unit = anchor.clone();
            unit.id = first + offset;
            unit.side = owner;
            unit.kind = kind;
            unit.x += dx;
            unit.hp = hp;
            req.types.insert(unit.id.to_string(), name.into());
            req.units.push(unit);
        };
        place(
            &original,
            0,
            side,
            "GAPOWR",
            2,
            0,
            if sale { 800 } else { 1 },
        );
        place(&original, 1, side, "MTNK", 1, 4, 240);
        place(&original, 2, side, "E1", 0, 5, 100);
        if !sale {
            place(&original, 3, 0, "MTNK", 1, -2, 240);
        }
        if let Some(anchor) = other {
            if dual {
                place(&anchor, 3, third, "GAPOWR", 2, 0, 800);
                place(&anchor, 4, third, "MTNK", 1, 4, 240);
            } else {
                // All seats share the empty wallet. Preserve a viable opponent.
                place(&anchor, 3, third, "GACNST", 2, 0, 800);
                place(&anchor, 4, third, "GAREFN", 2, 4, 800);
                place(&anchor, 5, third, "CMIN", 1, -2, 240);
                if truck {
                    // Unarmed, stationary witnesses at different distances.
                    place(&original, 6, side, "DTRUCK", 1, -2, 240);
                    place(&original, 7, 0, "TRUCKA", 1, -4, 240);
                    place(&original, 8, 0, "TRUCKA", 1, -10, 240);
                    place(&original, 9, 0, "TRUCKA", 1, -14, 240);
                }
            }
        }
    })
    .unwrap();
    let decor = startup::load_decor(&game.lib, &game.cfg, &scene);
    game.deliver_parts(startup::assemble(
        &game.lib,
        &game.cfg,
        Box::new(scene),
        Box::new(decor),
    ));
    game.cam = clamp_cam(
        game.cam_lim,
        crate::hud::camera_over(game.land.as_ref().unwrap(), focus),
    );
    game.art.as_mut().unwrap().enable_effect_report();
    let mut canvas = Canvas::new();
    let mut overlay = Overlay::new(canvas.w as u32, canvas.h as u32);
    let mut seen = BTreeSet::new();
    let mut reverse = Vec::new();
    let mut trace = fs::File::create(dir.join("steps.tsv")).unwrap();
    writeln!(
        trace,
        "ms\ttick\tremaining\twinner\tscore\tconstruction\tspeaking\tthird_visible\tvisible_effects\ttrucks"
    )
    .unwrap();
    let epoch = Instant::now();
    let mut last = 0;
    let mut score_at = None;
    let mut cleared = false;
    let mut stopped = None;
    let mut spoken = false;
    let mut interrupted = false;
    let mut notices = false;
    let mut initial_trucks = None;
    let mut collateral = false;
    for frame in 0..=320 {
        let now = epoch + Duration::from_millis(25 * frame);
        game.set_capture_time(now);
        game.pump_clock(now, now, last);
        canvas.labels.begin();
        let _ = game.frame(25., &mut canvas);
        game.presented();
        last = game.tick();
        if frame == 0 && !sale {
            click(&mut game, first + 3, false);
            assert_eq!(game.input.selected, [first + 3]);
            click(&mut game, first, loss);
            assert_eq!(
                game.session
                    .as_ref()
                    .unwrap()
                    .player_order_target(first + 3),
                Some(OrderTarget::Attack { target: first })
            );
        }
        let score = game.results.is_some();
        let speaking = game.audio.speaking();
        if score {
            interrupted |= speaking;
            score_at.get_or_insert(frame);
        }
        let effects = game.art.as_ref().unwrap().effect_report();
        seen.extend(effects.iter().map(|&(id, ..)| id));
        let anim = game.session.as_ref().unwrap().buildup_animation(first);
        if let Some((p, _)) = anim {
            reverse.push(p);
        }
        let Some(BattleResponse::State { units, winner, .. }) = &game.state else {
            panic!()
        };
        let alive = units
            .iter()
            .filter(|u| u.side == side)
            .map(|u| (u.id, u.type_id.as_deref()))
            .collect::<Vec<_>>();
        let just_settled = stopped.is_none() && winner.is_some();
        if winner.is_some() {
            assert_eq!(*winner, Some(u8::from(loss)));
            assert_eq!(
                *stopped.get_or_insert(last),
                last,
                "settled battle advanced"
            );
        }
        let trucks = if truck {
            Some([6, 7, 8, 9].map(|i| {
                units
                    .iter()
                    .find(|u| u.id == first + i)
                    .map(|u| (u.x, u.y, u.hp))
            }))
        } else {
            None
        };
        let third_visible = units.iter().any(|u| u.side == third);
        writeln!(
            trace,
            "{}\t{last}\t{alive:?}\t{winner:?}\t{score}\t{anim:?}\t{speaking}\t{third_visible}\t{effects:?}\t{trucks:?}",
            frame * 25
        )
        .unwrap();
        if let Some(cars @ [bomb, near, edge, far]) = trucks {
            let initial = *initial_trucks.get_or_insert(cars);
            assert!(initial.iter().all(Option::is_some));
            assert_eq!(far, initial[3], "distant witness changed");
            if alive.is_empty() {
                assert!(bomb.is_none());
                collateral = near.is_none()
                    && edge.is_some_and(|(_, _, hp)| hp > 0 && hp < initial[2].unwrap().2);
            } else {
                assert_eq!(
                    cars, initial,
                    "trucks moved or took damage before elimination"
                );
            }
        }
        let wipe = !cleared && alive.is_empty();
        if mid {
            assert!(
                winner.is_none()
                    && game
                        .session
                        .as_ref()
                        .unwrap()
                        .skirmish_announcement()
                        .is_none()
            );
            // Only the unshrouded sale fixture can inspect the distant survivor.
            if sale {
                assert!(third_visible);
            }
        }
        if dual {
            assert_eq!(third_visible, !alive.is_empty(), "AI wipes diverged");
        }
        if wipe {
            if dual {
                assert_eq!(
                    game.session.as_ref().unwrap().skirmish_announced_defeats(),
                    &[side, third]
                );
            }
            let mut layer = Canvas::new();
            game.hud.draw_notices(&mut layer);
            notices = as_pixels(&layer.pixels).iter().any(|px| px[..3] != [0; 3]);
        }
        cleared |= wipe;
        spoken |= cleared && speaking;
        let done = score_at.is_some_and(|f| frame >= f + 32) || (mid && frame == 92);
        if matches!(frame, 0 | 8 | 12 | 22 | 35)
            || (truck && matches!(frame, 31..=34 | 37 | 40 | 45 | 50 | 60))
            || wipe
            || just_settled
            || done
        {
            overlay.update(&canvas.labels);
            platform::write_png(
                &dir.join(format!("f{frame:03}-t{last}.png")),
                &overlay.capture(&canvas),
            )
            .unwrap();
        }
        if done {
            break;
        }
    }
    drop(game);
    let log = fs::read_to_string(dir.join("events.tsv")).unwrap();
    eprintln!("{profile}/{case}: score={score_at:?}, effects={seen:?}, first={first}");
    assert!(!interrupted, "score interrupted a speech line");
    assert!(
        cleared && notices && spoken,
        "wipe={cleared}, HUD={notices}, speech={spoken}"
    );
    assert!(
        fs::read(dir.join("mix.s16le"))
            .unwrap()
            .iter()
            .any(|&v| v != 0)
    );
    assert_eq!(score_at.is_some(), !mid);
    for cue in [
        "EVA_PlayerDefeated",
        "EVA_YouAreVictorious",
        "EVA_YouHaveLost",
    ] {
        let expected = match cue {
            "EVA_PlayerDefeated" => !loss,
            "EVA_YouAreVictorious" => !mid && !loss,
            _ => loss,
        };
        assert_eq!(log.matches(cue).count(), usize::from(expected), "{cue}");
    }
    if !mid && !loss {
        assert!(
            log.find("EVA_PlayerDefeated").unwrap() < log.find("EVA_YouAreVictorious").unwrap()
        );
    }
    if loss {
        assert!(log.contains("RadarOn"));
        assert!(
            !log.contains("RadarOff"),
            "lost observer radar before score"
        );
    }
    assert_eq!(log.contains("PowerPlantDie"), !sale);
    if sale {
        assert!(reverse.windows(2).any(|p| p[1] < p[0]));
    }
    if truck {
        assert!(
            collateral,
            "expected near TRUCKA destroyed and edge TRUCKA damaged"
        );
        assert!(log.contains("DemoTruckDie"));
        assert!(seen.contains(&(first + 6)), "missing DTRUCK death");
        assert!(seen.contains(&(first + 7)), "missing near TRUCKA death");
        assert!(!seen.contains(&(first + 8)), "edge TRUCKA died");
        assert!(!seen.contains(&(first + 9)), "far TRUCKA died");
    }
    for (id, cue) in [(first + 1, "GenVehicleDie"), (first + 2, "GIDie")] {
        assert!(seen.contains(&id), "missing effect for {id}");
        assert!(log.contains(cue), "missing {cue}");
    }
}
