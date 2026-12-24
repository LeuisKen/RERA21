//! Offline ground movement workload. Only Battle::tick() is timed.
//! cargo run --release -p rera21-sim --example vehicle_routes -- 3 240 both 300
//! Columns are milliseconds. The trace folds every vehicle cell at every tick.
//! Use a longer run to measure progress through the gap, not just CPU time.
use rera21_sim::battle::{
    Battle, KIND_BASE, KIND_TANK, LocomotorKind, SIDE_ENEMY, SIDE_PLAYER, Unit, default_hp,
};
use rera21_sim::map::terrain::{Grid, LandKind};
use std::time::Instant;

fn army(n: usize, detour: bool) -> Battle {
    let mut units: Vec<_> = (0..n)
        .map(|i| Unit {
            id: i as u32 + 1,
            x: 6 + (i % 20) as i32,
            y: 13 + (i / 20) as i32,
            kind: KIND_TANK,
            hp: default_hp(KIND_TANK),
            side: SIDE_PLAYER,
        })
        .collect();
    units.push(Unit {
        id: 9001,
        x: 120,
        y: 119,
        kind: KIND_BASE,
        hp: default_hp(KIND_BASE),
        side: SIDE_ENEMY,
    });
    let mut blocked = vec![false; 128 * 128];
    let mut grid = Grid::default();
    grid.resize(128, 128);
    for y in 0..128 {
        for x in 0..128 {
            let closed = detour && x == 64 && y < 110;
            let tile = grid.get_mut(x, y).unwrap();
            tile.land = if closed {
                LandKind::Water
            } else {
                LandKind::Road
            };
            blocked[(x + 128 * y) as usize] = closed;
        }
    }
    let mut b = Battle::new(128, 128, units, blocked);
    b.set_base_ai(true);
    assert!(b.bind_terrain(grid));
    for id in 1..=n as u32 {
        assert!(b.configure_locomotor(id, LocomotorKind::Drive));
        assert!(b.configure_motion(id, 65));
        assert!(b.configure_body_turn(id, 225));
    }
    b
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let arg = |i: usize, d: usize| {
        args.get(i)
            .map(|s| s.parse::<usize>().unwrap())
            .unwrap_or(d)
    };
    let (reps, ticks, n) = (arg(1, 3), arg(2, 240), arg(4, 300));
    assert!(reps > 0 && (1..=1_000_000).contains(&ticks) && (1..=2000).contains(&n));
    assert!(
        args.get(3)
            .is_none_or(|s| matches!(s.as_str(), "both" | "plain" | "wall"))
    );
    let ids: Vec<_> = (1..=n as u32).collect();
    println!(
        "tanks,route,trial,ticks,command_ms,total_ms,mean_ms,p50_ms,p95_ms,p99_ms,max_ms,over_16_7ms,over_32ms,moved,crossed,furthest_y,travel_cells,trace"
    );
    for trial in 1..=reps {
        for detour in [false, true] {
            let name = if detour { "wall" } else { "plain" };
            if args.get(3).is_some_and(|m| m != "both" && m != name) {
                continue;
            }
            let mut b = army(n, detour);
            let initial = b.units().to_vec();
            let mut previous = initial.clone();
            let mut times = Vec::with_capacity(ticks);
            let mut trace = 0u64;
            let mut travelled = 0u64;
            let start = Instant::now();
            b.move_to(&ids, 105, 17);
            let cmd = start.elapsed().as_secs_f64() * 1000.;
            let mut max_y = 0;
            let mut occupied = vec![0; 128 * 128];
            for tick in 1..=ticks {
                let now = Instant::now();
                b.tick();
                times.push(now.elapsed().as_secs_f64() * 1000.);
                for (v, p) in b
                    .units()
                    .iter()
                    .zip(&mut previous)
                    .filter(|(u, _)| u.side == SIDE_PLAYER)
                {
                    assert!(v.hp > 0 && (0..128).contains(&v.x) && (0..128).contains(&v.y));
                    assert!(!(detour && v.x == 64 && v.y < 110));
                    let pos = (128 * v.y + v.x) as usize;
                    assert_ne!(occupied[pos], tick, "duplicate vehicle cell");
                    occupied[pos] = tick;
                    max_y = max_y.max(v.y);
                    travelled += u64::from(p.x.abs_diff(v.x).max(p.y.abs_diff(v.y)));
                    p.x = v.x;
                    p.y = v.y;
                    trace = trace
                        .wrapping_mul(1099511628211)
                        .wrapping_add((v.x as u64) << 8 | v.y as u64);
                }
            }
            assert_eq!(b.tick_count() as usize, ticks);
            let moved = b
                .units()
                .iter()
                .zip(initial)
                .filter(|(u, v)| u.side == SIDE_PLAYER && (u.x, u.y) != (v.x, v.y))
                .count();
            let crossed = b
                .units()
                .iter()
                .filter(|u| u.side == SIDE_PLAYER && u.x > 64)
                .count();
            times.sort_by(f64::total_cmp);
            let total = times.iter().sum::<f64>();
            let pc = |rank: usize| times[(ticks * rank).div_ceil(100) - 1];
            println!(
                "{n},{name},{trial},{ticks},{cmd:.4},{total:.4},{:.4},{:.4},{:.4},{:.4},{:.4},{},{},{moved},{crossed},{max_y},{travelled},{trace:016x}",
                total / ticks as f64,
                pc(50),
                pc(95),
                pc(99),
                pc(100),
                times.iter().filter(|&&t| t > 16.7).count(),
                times.iter().filter(|&&t| t > 32.).count()
            );
        }
    }
}
