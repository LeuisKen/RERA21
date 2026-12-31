use super::*;
use crate::config::Seat;
use crate::scenario::{assign_start_origins, collect_ore_list, resolve_ore_unit_prices};
use std::collections::HashSet;

#[test]
fn only_canonical_supported_recipes_load() {
    for n in [2, 12, SOLO_MAX_SEATS] {
        assert_eq!(parse(&name(n, u32::MAX)), Some((n, u32::MAX)));
    }
    for id in [
        "rmg-v1-0-23.rmg",
        "rmg-v2-10-45.rmg",
        "rmg-v1-02-1.rmg",
        "rmg-v1-16-99999999999.rmg",
        "rmg-v1-3--1.rmg",
        "rmg-v1-8-7.rmg/../file",
    ] {
        assert_eq!(parse(id), None);
    }
    assert!(parse(&name(SOLO_MAX_SEATS + 1, 1)).is_none());
}

#[test]
fn starts_and_fields_are_disjoint_playable_and_balanced() {
    check_layouts((2..=SOLO_MAX_SEATS).map(|p| (p, p as u32)));
}

#[test]
#[ignore = "release stress check across a thousand layouts"]
fn full_capacity_thousand_seeds() {
    check_layouts((0..1000).map(|seed| (SOLO_MAX_SEATS, seed)));
}

fn check_layouts(cases: impl Iterator<Item = (usize, u32)>) {
    for (players, seed) in cases {
        let layout = Layout::new(players, seed);
        let view = MapView::new((layout.width as i32, layout.height as i32), layout.local());
        let mut cells = HashSet::new();
        assert_eq!(layout.starts.len(), players);
        for &(x, y) in layout.starts.values() {
            for dx in -5..=5 {
                for dy in -5..=5 {
                    assert!(view.contains(x + dx, y + dy, 0, 0));
                    assert!(cells.insert((x + dx, y + dy)));
                }
            }
        }
        assert_eq!(layout.ore.len(), 58 * players);
        for cell in layout.ore {
            assert!(view.contains(cell.0, cell.1, 0, 0));
            assert!(cells.insert(cell));
        }
    }
}

#[test]
fn full_map_does_not_alias_overlays_outside_legacy_plane() {
    let players = SOLO_MAX_SEATS;
    let seed = 87;
    let preview = preview(&name(players, seed)).unwrap();
    let mut map = build(players, seed, &Sections::new()).unwrap();
    assert_eq!(map.waypoints, preview.waypoints);
    assert_eq!(map.local, preview.local);
    assert_eq!(map.tiles.len(), (2 * map.width - 1) * map.height);
    let view = MapView::new((map.width as i32, map.height as i32), map.local);
    for cell in &map.tiles {
        assert_eq!(view.stagger(cell.rx, cell.ry), (cell.dx, cell.dy));
    }
    assert!(map.overlays.iter().any(|o| o.rx >= 512 || o.ry >= 512));
    let (w, h) = crate::scenario::grid_size(&map, &[]);
    assert!((1..=super::super::MAX_DIM).contains(&w));
    assert!((1..=super::super::MAX_DIM).contains(&h));
    let prices = resolve_ore_unit_prices(None);
    let mut seen = HashSet::new();
    let mut seats: Vec<_> = (0..players).map(|row| (row, Seat::default())).collect();
    seats[0].1.start = players as u8;
    let starts = assign_start_origins(&map, &mut seats, Some(players), 0).unwrap();
    assert_eq!(starts[0], map.waypoints[&(players as u32 - 1)]);
    for (i, pt) in starts.iter().enumerate() {
        assert!(seen.insert(*pt));
        assert_eq!(*pt, map.waypoints[&(u32::from(seats[i].1.start) - 1)]);
    }
    assert!(assign_start_origins(&map, &mut seats, None, 0).is_err());
    for profile in ["yuri", "ra2"] {
        let (ore, _, variants) = collect_ore_list(&mut map, w, h, &prices, profile);
        assert_eq!(ore.len(), map.overlays.len());
        assert_eq!(variants.len(), ore.len());
        assert!(ore.iter().all(|v| v[3] > 0));
    }
}

#[test]
fn recipe_seed_controls_the_preview_and_mineral_stream_is_separate() {
    let mut rules = Sections::new();
    rules.insert("Tiberiums".into(), vec![("0".into(), "Deposit".into())]);
    rules.insert("Deposit".into(), vec![("Image".into(), "3".into())]);
    let a = build(12, 13, &rules).unwrap();
    let b = build(12, 13, &Sections::new()).unwrap();
    assert_eq!(a.waypoints, b.waypoints);
    assert_ne!(a.overlays, b.overlays);
    assert_eq!(a, build(12, 13, &rules).unwrap());
    assert_ne!(preview(&name(12, 13)), preview(&name(12, 14)));
}

#[test]
#[ignore = "requires both profiles in RERA21_GAME_DIR"]
fn mounted_inland_full_roster_is_repeatable() {
    use crate::config::{RANDOM_COUNTRY, Setup, parse_from};
    use crate::library::Library;
    use crate::scenario::load;
    use crate::seat_color::RANDOM_COLOR;
    use rera21_match::battle::BattleResponse;
    use rera21_profiles::seats::TARGET_TEAM_SIZE;
    use sha2::{Digest, Sha256};
    use std::time::Instant;

    let root = std::env::var_os("RERA21_GAME_DIR").expect("RERA21_GAME_DIR");
    let recipe = std::env::var("RERA21_SOAK_MAP").unwrap_or_else(|_| name(SOLO_MAX_SEATS, 13));
    assert_eq!(parse(&recipe).map(|(n, _)| n), Some(SOLO_MAX_SEATS));
    eprintln!("Opening {recipe}");
    let limit = std::env::var("RERA21_SOAK_STEPS").map_or(90, |v| {
        v.parse::<u32>()
            .ok()
            .filter(|&n| n > 0)
            .expect("positive RERA21_SOAK_STEPS")
    });
    let teams = SOLO_MAX_SEATS.div_ceil(TARGET_TEAM_SIZE);
    let profiles: &[&str] = match std::env::var("RERA21_SOAK_PROFILE").as_deref() {
        Ok("ra2") => &["ra2"],
        Ok("yuri") => &["yuri"],
        Err(std::env::VarError::NotPresent) => &["ra2", "yuri"],
        _ => panic!("RERA21_SOAK_PROFILE must be ra2 or yuri"),
    };
    for &profile in profiles {
        let play = |run: u8| {
            let args = [
                "--direct".to_owned(),
                format!("--profile={profile}"),
                format!("--map={recipe}"),
                "--seed=71".to_owned(),
            ];
            let mut cfg = parse_from(args, Some(root.clone())).unwrap();
            let mut lib = Library::open(&cfg.roots, profile).unwrap();
            lib.select_side(cfg.faction).unwrap();
            assert_eq!(cfg.setup.rows.len(), SOLO_MAX_SEATS);
            assert!(
                cfg.setup.rows[1..]
                    .iter()
                    .all(|s| s.cpu == 2 && s.country == RANDOM_COUNTRY && s.color == RANDOM_COLOR)
            );
            assert_eq!(
                cfg.setup.resolved_colors()[Setup::side_for_row(SOLO_MAX_SEATS - 1) as usize],
                Some((SOLO_MAX_SEATS - 1) as u8)
            );
            let scenario = load(&mut lib, &mut cfg).unwrap();
            let mut session = scenario.session;
            let map = &scenario.land.map;
            let (width, height) = crate::scenario::grid_size(map, &[]);
            let (_, shroud) = session.projected_shroud().expect("opening fog");
            assert_eq!(shroud.len(), (width as usize * height as usize).div_ceil(8));
            for row in 0..SOLO_MAX_SEATS {
                let allied = row % teams == 0;
                if row > 0 {
                    assert_eq!(session.skirmish_allied(Setup::side_for_row(row)), allied);
                }
                let (x, y) = map.waypoints[&(row as u32)];
                let bit = (y * width + x) as usize;
                assert_eq!(session.explored_cell(x, y), allied, "{profile} seat {row}");
                assert_eq!(
                    shroud[bit / 8] & (1 << (bit % 8)) != 0,
                    allied,
                    "{profile} projected seat {row}"
                );
            }

            let initial = session.skirmish_census();
            assert_eq!(initial.len(), SOLO_MAX_SEATS);
            for (row, seat) in initial.iter().enumerate() {
                assert_eq!(seat.side, Setup::side_for_row(row));
                assert!(seat.mobiles > 0 && !seat.defeated);
            }

            // Keep one visible response at a time. Timing excludes loading,
            // hashing, census collection and host-side event consumption.
            let mut tape = Vec::new();
            let mut events = Vec::new();
            let mut elapsed = Vec::new();
            let mut bytes = Vec::new();
            let mut response = scenario.state;
            for step in 0..=limit {
                if step != 0 {
                    let start = Instant::now();
                    let next = session.step_while(1, &[], || true);
                    elapsed.push(start.elapsed());
                    response = next;
                }
                let BattleResponse::State { tick, winner, .. } = &response else {
                    panic!("{profile} failed at step {step}: {response:?}");
                };
                assert_eq!(*tick, step, "{profile} run {run}");
                bytes.clear();
                serde_json::to_writer(&mut bytes, &response).unwrap();
                let visible: [u8; 32] = Sha256::digest(&bytes).into();
                tape.push((session.sync_stamp().expect("active battle"), visible));
                let changes = session.drain_life_events();
                if !changes.is_empty() {
                    events.push((step, changes));
                }
                session.finish_feedback_frame();
                if let Some(winner) = winner {
                    assert!(step >= 90, "{profile} ended prematurely at step {step}");
                    eprintln!("{profile} run {run} ended at step {step}, winner {winner}");
                    break;
                }
            }
            if run == 1
                && let Some(dir) = std::env::var_os("RERA21_SOAK_OUTPUT")
            {
                use std::io::{BufWriter, Write};
                let dir = std::path::Path::new(&dir);
                let mut out = BufWriter::new(
                    std::fs::File::create(dir.join(format!("{profile}.tape"))).unwrap(),
                );
                for (stamp, digest) in &tape {
                    out.write_all(&stamp.to_le_bytes()).unwrap();
                    out.write_all(digest).unwrap();
                }
                out.flush().unwrap();
                let mut times = BufWriter::new(
                    std::fs::File::create(dir.join(format!("{profile}.ns"))).unwrap(),
                );
                for time in &elapsed {
                    writeln!(times, "{}", time.as_nanos()).unwrap();
                }
                times.flush().unwrap();
            }
            elapsed.sort_unstable();
            let n = elapsed.len();
            let percentile = |p: usize| elapsed[(n * p).div_ceil(100) - 1].as_secs_f64() * 1_000.;
            eprintln!(
                "{profile} run={run} steps={n} step_ms p50={:.3} p95={:.3} max={:.3} p99={:.3}",
                percentile(50),
                percentile(95),
                percentile(100),
                percentile(99)
            );
            let final_rows = session.skirmish_census();
            assert_eq!(final_rows.len(), SOLO_MAX_SEATS);
            (tape, events, initial, final_rows)
        };
        let (first, events, initial, final_rows) = play(1);
        let (second, second_events, second_initial, second_final) = play(2);
        assert_eq!(first.len(), second.len(), "{profile} sample count");
        for (step, (a, b)) in first.iter().zip(&second).enumerate() {
            assert_eq!(a.0, b.0, "{profile} sync stamp at step {step}");
            assert_eq!(a.1, b.1, "{profile} visible digest at step {step}");
        }
        assert_eq!(events, second_events, "{profile} seat events");
        assert_eq!(initial, second_initial, "{profile} initial census");
        assert_eq!(final_rows, second_final, "{profile} terminal census");
        eprintln!(
            "profile,seat,side,team,opening_mobiles,live_structures,live_mobiles,placed,trained,killed,lost,score,defeated,first_check,first_order"
        );
        for (row, (start, end)) in initial.iter().zip(&final_rows).enumerate() {
            eprintln!(
                "{profile},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
                row + 1,
                end.side,
                row % teams + 1,
                start.mobiles,
                end.structures,
                end.mobiles,
                end.placed,
                end.trained,
                end.killed,
                end.lost,
                end.score,
                end.defeated,
                end.first_check.map_or(-1, i64::from),
                end.first_order.map_or(-1, i64::from)
            );
        }
        eprintln!(
            "{profile} {} seats, {} samples, final stamp {:016x}",
            SOLO_MAX_SEATS,
            first.len(),
            first.last().unwrap().0
        );
    }
}
