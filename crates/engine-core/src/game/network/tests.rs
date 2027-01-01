//! Opt-in end-to-end test. Each client owns a real shell, clock, renderer,
//! asset mount, order channel and battle. Only the capture surface is shared.
use super::Game;
use crate::{canvas::Canvas, config::parse_from, lan::Action};
use rera21_match::battle::{BattleResponse, Request};
use rera21_profiles::seats::{ONLINE_INITIAL_SEATS, RandomMap, SOLO_MAX_SEATS};
use std::{path::PathBuf, time::Duration};
use web_time::Instant;

static ROOM_PORT: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Harness {
    canvas: Canvas,
    time: Instant,
    output: Option<PathBuf>,
}
impl Harness {
    fn frame(&mut self, g: &mut Game) {
        self.time += Duration::from_millis(80);
        g.set_capture_time(self.time);
        let _ = g.frame(80., &mut self.canvas);
        // The next client may overwrite the shared surface. Publish the
        // current view now, just as the desktop does after presentation.
        g.presented();
    }
    fn capture(&mut self, g: &mut Game, name: &str) {
        self.frame(g);
        if let Some(dir) = &self.output {
            let file = dir.join(format!("{}-{name}.png", g.cfg.profile));
            crate::platform::write_png(&file, &self.canvas).unwrap();
        }
    }
    fn settle(&mut self, g: &mut Game) {
        for _ in 0..40 {
            self.frame(g);
            if g.menu.as_ref().is_none_or(|m| !m.transitioning()) {
                return;
            }
        }
        panic!("menu did not settle")
    }
    fn rail(&mut self, g: &mut Game, row: i32) {
        let (x, y) = ((717 * 8 + 4) / 5, ((220 + row * 42) * 8 + 4) / 5);
        for a in ["move", "down", "up"] {
            g.pointer(a, x, y, false, false)
        }
        self.settle(g);
    }
    fn open(&mut self, profile: &str, map: &str, host: bool) -> Box<Game> {
        let args = vec![
            format!("--profile={profile}"),
            format!("--map={map}"),
            "--seed=473".into(),
            "--offscreen".into(),
            "--frames=100".into(),
        ];
        let cfg = parse_from(args, std::env::var_os("RERA21_ASSETS")).unwrap();
        let mut g = Game::new_boxed(cfg).unwrap();
        self.settle(&mut g);
        if host {
            self.capture(&mut g, "main")
        }
        self.rail(&mut g, 1);
        assert_eq!(g.menu.as_ref().unwrap().page(), "multiplayer");
        if host {
            self.capture(&mut g, "multiplayer")
        }
        self.rail(&mut g, i32::from(!host));
        assert_eq!(g.menu.as_ref().unwrap().page(), "lan");
        g
    }
}
fn wait(games: &mut [Box<Game>], f: impl Fn(&[Box<Game>]) -> bool) {
    for _ in 0..3000 {
        for g in games.iter_mut() {
            g.lan_frame()
        }
        if f(games) {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    for g in games.iter() {
        eprintln!(
            "{} {:?} {:?}",
            g.report_page(),
            g.lan.view.status,
            g.lan.view.room.as_ref().map(|r| &r.players)
        )
    }
    panic!("LAN transition timed out")
}
fn opening_actor(g: &Game) -> (u32, i32, i32) {
    let Some(BattleResponse::State { units, .. }) = g.state.as_ref() else {
        panic!("no opening")
    };
    let unit = units
        .iter()
        .find(|u| u.side == 0 && u.kind == 1 && !g.session.as_ref().unwrap().is_mobile_base(u.id))
        .or_else(|| units.iter().find(|u| u.side == 0 && u.kind == 0))
        .expect("local army");
    (unit.id, unit.x, unit.y)
}
fn advance(games: &mut [Box<Game>], profile: &str, steps: u32) {
    let count = games.len();
    let start = games[0].tick();
    for tick in start + 1..=start + steps {
        // A yield may immediately resume this thread without scheduling the
        // socket workers. Bound the wait by time, not by polling speed.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            for g in games.iter_mut() {
                if g.tick() < tick {
                    g.run_steps(1)
                } else {
                    g.lan_frame()
                }
            }
            if games.iter().all(|g| g.tick() == tick) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{profile} peers stalled before {tick}: {:?}",
                games
                    .iter()
                    .map(|g| (g.lan.local(), g.tick(), &g.message))
                    .collect::<Vec<_>>()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let stamp = games[0].session.as_ref().unwrap().sync_stamp().unwrap();
        for g in games.iter() {
            assert_eq!(g.tick(), tick);
            assert_eq!(
                g.session.as_ref().unwrap().sync_stamp(),
                Some(stamp),
                "at step {tick} seat {}",
                g.lan.local()
            );
        }
        if tick % 32 == 0 {
            eprintln!("{profile} peers={count} tick={tick} stamp={stamp:016x}")
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Roster {
    Pair,
    OpeningHostLoss,
    Staggered,
    Cooperative,
}

// Advance just one loader while every transport keeps pumping. The first
// guest can occupy a later lobby row than the second guest.
fn stagger_loading(h: &mut Harness, games: &mut [Box<Game>]) {
    use crate::game::startup::{PCT_DECOR, PCT_MOUNT, PCT_SCENARIO};

    let deadline = Instant::now() + Duration::from_secs(60);
    for (index, target) in [
        (0, PCT_DECOR),
        (1, PCT_SCENARIO),
        (2, PCT_MOUNT),
        (1, 100),
        (0, 100),
    ] {
        let row = games[index].lan.local();
        loop {
            h.frame(&mut games[index]);
            for game in games.iter_mut() {
                game.lan_frame();
                assert!(!game.lan.playing());
                assert_eq!(game.report_page(), "loading", "{:?}", game.message);
                assert_eq!(game.tick(), 0);
            }
            if games[index].lan.load_progress()[row] >= target {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "row {row} stalled before {target}%"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        let value = games[index].lan.load_progress()[row];
        if target < 100 {
            assert!(value < 100);
        }
        wait(games, |gs| {
            gs.iter().all(|g| g.lan.load_progress()[row] == value)
        });
        if index == 2 || target == 100 {
            let stage = if target == 100 { "waiting" } else { "loading" };
            for (i, g) in games.iter_mut().enumerate() {
                if target == 100 && i != index {
                    continue;
                }
                let local = g.lan.local();
                let progress = &g.lan.load_progress()[..3];
                if target < 100 {
                    assert!(progress.iter().all(|p| (1..100).contains(p)));
                }
                eprintln!("{} row={local} {stage} {progress:?}", g.cfg.profile);
                h.capture(g, &format!("{stage}-row-{local}"));
                assert_eq!(g.report_page(), "loading");
                assert!(!g.running());
            }
        }
    }
}

fn scenario(profile: &str, roster: Roster) {
    let mut h = Harness {
        canvas: Canvas::new(),
        time: Instant::now(),
        output: std::env::var_os("RERA21_LAN_CAPTURE").map(PathBuf::from),
    };
    let large = roster == Roster::Cooperative;
    let (count, name) = match roster {
        Roster::Pair | Roster::OpeningHostLoss => {
            (2, crate::config::default_map_for_profile(profile).into())
        }
        Roster::Staggered => (3, RandomMap::new(3, 23).name()),
        Roster::Cooperative => (
            ONLINE_INITIAL_SEATS,
            RandomMap::new(SOLO_MAX_SEATS, 23).name(),
        ),
    };
    let mut host = h.open(profile, &name, true);
    h.rail(&mut host, 0);
    assert!(
        host.lan.view.room.is_some(),
        "host failed: {}",
        host.lan.view.status
    );
    if large {
        h.rail(&mut host, 3)
    } else if roster == Roster::Staggered {
        h.rail(&mut host, 2);
        assert_eq!(host.report_page(), "maps");
        h.capture(&mut host, "map-list");
        h.rail(&mut host, 1);
        h.capture(&mut host, "recipe");
        h.rail(&mut host, 8);
        assert_eq!(host.cfg.map, name);
        assert_eq!(host.lan.view.room.as_ref().unwrap().map, name);
    }
    let mut games = vec![host];
    for i in 1..count {
        let mut g = h.open(
            profile,
            crate::config::default_map_for_profile(profile),
            false,
        );
        let addr = if (i % 2 == 1) ^ (profile == "ra2") {
            "[::1]:32121"
        } else {
            "127.0.0.1"
        };
        g.input_text(addr);
        if i == 1 {
            h.capture(&mut g, "direct")
        }
        h.rail(&mut g, 1);
        games.push(g);
        wait(&mut games, |games| {
            games.iter().all(|g| {
                g.lan
                    .view
                    .room
                    .as_ref()
                    .is_some_and(|r| r.players.len() == i + 1)
            })
        });
        h.settle(&mut games[i]);
    }
    if large {
        for g in &games {
            let r = g.lan.view.room.as_ref().unwrap();
            assert_eq!(r.capacity, SOLO_MAX_SEATS);
            assert!(
                r.setup.rows[..count]
                    .iter()
                    .all(|s| s.cpu == 0 && s.team == 1)
            );
            assert!(
                r.setup.rows[count..]
                    .iter()
                    .all(|s| s.cpu > 0 && s.team == 2)
            );
        }
    }
    let row = games[1].lan.local();
    let mut guest = games[1].cfg.setup.rows[row];
    guest.country = 6;
    games[1].lan_action(Action::ChangeSeat(guest));
    wait(&mut games, |gs| {
        gs.iter().all(|g| g.cfg.setup.rows[row].country == 6)
    });
    for g in &mut games[1..] {
        h.rail(g, 1)
    }
    wait(&mut games, |gs| {
        gs.iter().all(|g| {
            g.lan
                .view
                .room
                .as_ref()
                .is_some_and(|r| r.players.iter().all(|p| p.ready))
        })
    });
    h.capture(&mut games[0], "room");
    h.capture(&mut games[count - 1], "guest");
    h.rail(&mut games[0], 1);
    // The start message can reach a guest after the host's first loading frame.
    // Only interpret a return to the lobby as a disconnect after all peers started.
    wait(&mut games, |gs| gs.iter().all(|g| g.lan.active()));
    if roster == Roster::OpeningHostLoss {
        // Finish the guest first, then process Go and host loss without
        // presenting another frame on the guest in between.
        let deadline = Instant::now() + Duration::from_secs(60);
        for i in [1, 0] {
            while !games[i].lan.local_loaded() {
                assert!(Instant::now() < deadline);
                h.frame(&mut games[i]);
                games[1 - i].lan_frame();
                assert!(games.iter().all(|g| g.lan.active()));
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        wait(&mut games, |gs| gs.iter().all(|g| g.lan.playing()));
        let mut guest = games.pop().unwrap();
        drop(games);
        let stamp = guest.startup.as_ref().unwrap().opening().unwrap().1;
        wait(std::slice::from_mut(&mut guest), |gs| {
            gs[0]
                .lan
                .monitor()
                .is_some_and(|m| m.host == row && !m.migrating)
        });
        assert!(guest.session.is_none());
        h.frame(&mut guest);
        assert_eq!(guest.session.as_ref().unwrap().sync_stamp(), Some(stamp));
        return;
    }
    if roster == Roster::Staggered {
        stagger_loading(&mut h, &mut games);
    }
    let mut capture_grid = large && h.output.is_some();
    for _ in 0..400 {
        for g in &mut games {
            if g.session.is_none() {
                h.frame(g)
            } else {
                g.lan_frame()
            }
        }
        if capture_grid
            && games[0].is_loading()
            && games[0].lan.load_progress()[1..count]
                .iter()
                .all(|&p| p > 0)
        {
            h.capture(&mut games[0], "loading-grid-host");
            h.capture(&mut games[count - 1], "loading-grid-guest");
            capture_grid = false;
        }
        if games.iter().all(|g| g.lan.playing() && g.session.is_some()) {
            break;
        }
        if games.iter().any(|g| !g.lan.active()) {
            break;
        }
        if games.iter().all(|g| g.lan.local_loaded()) {
            // Each peer has reported Loaded, but may still be waiting for Go.
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    for g in &games {
        assert!(
            g.lan.playing(),
            "{} {} {:?}",
            g.report_page(),
            g.lan.view.status,
            g.message
        );
        assert_eq!(g.report_page(), "battle");
        for player in &g.lan.view.room.as_ref().unwrap().players {
            assert_eq!(g.lan.load_progress()[player.row], 100);
        }
    }
    h.capture(&mut games[0], "before");
    h.capture(&mut games[count - 1], "remote");
    let opening = games.iter().map(|g| opening_actor(g)).collect::<Vec<_>>();
    for (g, &(id, x, y)) in games.iter_mut().zip(&opening) {
        g.input.selected = vec![id];
        g.dispatch(Request::Move {
            ids: vec![id],
            x: x + 3,
            y: y + 3,
        });
        assert_eq!(opening_actor(g), (id, x, y));
    }
    advance(
        &mut games,
        profile,
        if large {
            std::env::var("RERA21_LAN_TICKS")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(96)
        } else {
            128
        },
    );
    for (i, g) in games.iter_mut().enumerate() {
        let now = opening_actor(g);
        eprintln!(
            "{profile} row={} {:?} -> {now:?}",
            g.lan.local(),
            opening[i]
        );
        assert_ne!(now, opening[i]);
    }
    h.capture(&mut games[0], "after");
    h.capture(&mut games[count - 1], "remote-after");
    if large {
        let seats = games[0].session.as_ref().unwrap().skirmish_census();
        assert_eq!(seats.len(), SOLO_MAX_SEATS);
        let ai = &seats[count..];
        let started = ai.iter().filter(|s| s.structures > 0).count();
        eprintln!(
            "{profile} AI={} with structures={started} buildings={} trained={} orders={}",
            ai.len(),
            ai.iter().map(|s| s.structures).sum::<u32>(),
            ai.iter().map(|s| s.trained).sum::<u32>(),
            ai.iter().filter(|s| s.first_order.is_some()).count()
        );
        assert_eq!(started, ai.len());
        if std::env::var("RERA21_LAN_MIGRATION").as_deref() == Ok("1") {
            mounted_migration(&mut h, &mut games, profile, &opening);
        }
        games.pop();
        advance(&mut games, profile, 8);
        assert!(games[0].session.as_ref().unwrap().skirmish_census()[count - 1].defeated);
    } else if roster == Roster::Pair {
        for g in &mut games {
            let session = g.session.as_ref().unwrap();
            let Some(BattleResponse::State { units, .. }) = g.state.as_ref() else {
                unreachable!()
            };
            let id = units
                .iter()
                .find(|u| u.side == 0 && session.is_mobile_base(u.id))
                .unwrap()
                .id;
            assert!(
                session.can_deploy_mcv(id),
                "blocked base for {} {id}",
                g.lan.local()
            );
            g.input.selected = vec![id];
            g.key("KeyD");
        }
        advance(&mut games, profile, 120);
        let mut cash = Vec::new();
        for g in &mut games {
            let Some(BattleResponse::State {
                credits, catalog, ..
            }) = g.state.as_ref()
            else {
                panic!("missing game")
            };
            cash.push(*credits);
            let first = catalog
                .iter()
                .find(|c| c.enabled && c.tab == 0)
                .expect("deployed builder");
            eprintln!(
                "{profile} row={} build={} credits={credits}",
                g.lan.local(),
                first.type_id
            );
            g.dispatch(Request::Build {
                type_id: first.type_id.clone(),
            });
        }
        advance(&mut games, profile, 72);
        for (i, g) in games.iter_mut().enumerate() {
            let Some(BattleResponse::State { credits, .. }) = g.state.as_ref() else {
                panic!("missing game")
            };
            assert!(*credits < cash[i]);
            eprintln!("{profile} player {i} after debit {credits}");
            h.capture(g, &format!("production-{i}"));
        }
        assert!(games[1].resign_skirmish());
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            for g in &mut games {
                if !g.settled_skirmish() {
                    g.run_steps(1)
                }
            }
            if games.iter().all(|g| g.settled_skirmish()) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{profile} resignation did not settle: {:?}",
                games
                    .iter()
                    .map(|g| (g.lan.local(), g.tick(), &g.message))
                    .collect::<Vec<_>>()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        for (i, g) in games.iter().enumerate() {
            assert!(
                matches!(g.state,Some(BattleResponse::State{winner:Some(w),..})if w==i as u8),
                "incorrect settlement for row {i}"
            );
        }
    }
}

// Stop at a common sealed turn. Both the voluntary and unexpected elections
// must keep every surviving session and its original lobby row intact.
fn wait_for_host(games: &mut [Box<Game>], profile: &str, host: usize, started: Instant) {
    let deadline = started + Duration::from_secs(30);
    loop {
        for g in games.iter_mut() {
            g.lan_frame();
            assert!(
                g.session.is_some(),
                "{profile} lost battle during migration to row {host}: {:?} {}",
                g.message,
                g.lan.view.status
            );
        }
        if games.iter().all(|g| {
            g.lan.monitor().is_some_and(|m| {
                m.host == host
                    && !m.migrating
                    && m.local == g.cfg.setup.lan_local
                    && m.rows.len() == games.len()
            })
        }) {
            eprintln!(
                "{profile} migration host_row={host} peers={} tick={} wait_ms={}",
                games.len(),
                games[0].tick(),
                started.elapsed().as_millis()
            );
            return;
        }
        if Instant::now() >= deadline {
            for g in games.iter() {
                eprintln!(
                    "{profile} row={} tick={} host/migrating/peers={:?} status={}",
                    g.lan.local(),
                    g.tick(),
                    g.lan.monitor().map(|m| (m.host, m.migrating, m.rows.len())),
                    g.lan.view.status,
                );
            }
            panic!(
                "{profile} migration to row {host} timed out after {:?}",
                started.elapsed()
            )
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn mounted_migration(
    h: &mut Harness,
    games: &mut Vec<Box<Game>>,
    profile: &str,
    opening: &[(u32, i32, i32)],
) {
    let click = |g: &mut Game, offset| {
        let x = g.viewport.field.width - offset;
        for edge in ["move", "down"] {
            g.pointer(edge, x, 28, false, false);
        }
        assert!(
            matches!(g.press_origin, Some(crate::game::Capture::Lan(_))),
            "LAN press reached the world"
        );
        g.pointer("up", x, 28, false, false);
    };
    click(&mut games[0], 72);
    h.capture(&mut games[0], "migration-monitor");
    click(&mut games[0], 236);
    h.capture(&mut games[0], "migration-confirm");
    for host in [1, 2] {
        let stamp = games[0].session.as_ref().unwrap().sync_stamp().unwrap();
        let started = Instant::now();
        if host == 1 {
            click(&mut games[0], 418);
            assert!(games[0].lan.monitor().is_some_and(|m| m.migrating));
        } else {
            // Destroy the actual current host without using a leave or resign action.
            let departed = games.remove(1);
            assert_eq!(departed.lan.local(), 1);
            drop(departed);
        }
        wait_for_host(games, profile, host, started);
        for g in games.iter() {
            assert_eq!(g.session.as_ref().unwrap().sync_stamp(), Some(stamp));
        }
        let index = games.iter().position(|g| g.lan.local() == host).unwrap();
        let g = &mut games[index];
        click(g, 72);
        h.capture(g, &format!("migration-host-{host}"));
        // Return a known mobile unit to its opening area. Look up the exact ID
        // because a disconnected ally's units may be redistributed to survivors.
        let (id, x, y) = opening[host];
        let position = |g: &Game| {
            let Some(BattleResponse::State { units, .. }) = &g.state else {
                panic!("missing battle")
            };
            let u = units.iter().find(|u| u.id == id && u.side == 0).unwrap();
            (u.x, u.y)
        };
        let from = position(g);
        assert_ne!(from, (x, y));
        let prior = g.session.as_ref().unwrap().player_order_target(id);
        g.input.selected = vec![id];
        g.dispatch(Request::Move {
            ids: vec![id],
            x,
            y,
        });
        assert_eq!(position(g), from);
        advance(games, profile, 1);
        let g = &mut games[index];
        let order = g.session.as_ref().unwrap().player_order_target(id);
        assert!(
            (matches!(order, Some(rera21_match::battle::OrderTarget::Move { .. }))
                && prior != order)
                || position(g) == (x, y),
            "{profile} row {host} unit {id} missing move order {prior:?} -> {order:?}"
        );
        h.capture(g, &format!("migration-order-{host}"));
        advance(games, profile, 31);
        let to = position(&games[index]);
        assert_ne!(
            from, to,
            "{profile} new host row {host} did not move unit {id}"
        );
        for peer in games.iter() {
            let seats = peer.session.as_ref().unwrap().skirmish_census();
            assert!(!seats[0].defeated && !seats[host].defeated);
            assert_eq!(seats[1].defeated, host == 2);
        }
        eprintln!(
            "{profile} host_row={host} moved unit={id} {from:?} -> {to:?} tick={} dropped_row_1={}",
            games[0].tick(),
            host == 2
        );
        h.capture(&mut games[index], &format!("migration-moved-{host}"));
        h.capture(&mut games[0], &format!("migration-guest-{host}"));
    }
}

#[test]
#[ignore = "requires RERA21_ASSETS, localhost port 32121 and both IP families"]
fn lan_mounted_desktop_battle() {
    let _port = ROOM_PORT.lock().unwrap();
    for profile in ["ra2", "yuri"] {
        scenario(profile, Roster::Pair)
    }
}
#[test]
#[ignore = "requires RERA21_ASSETS, localhost port 32121 and both IP families"]
fn lan_mounted_opening_host_loss() {
    let _port = ROOM_PORT.lock().unwrap();
    for profile in ["ra2", "yuri"] {
        scenario(profile, Roster::OpeningHostLoss)
    }
}
#[test]
#[ignore = "requires RERA21_ASSETS, localhost port 32121 and both IP families"]
fn lan_mounted_staggered_loading() {
    let _port = ROOM_PORT.lock().unwrap();
    for profile in ["ra2", "yuri"] {
        scenario(profile, Roster::Staggered)
    }
}
#[test]
#[ignore = "requires RERA21_ASSETS and memory for twelve complete clients"]
fn lan_mounted_cooperative_battle() {
    let _port = ROOM_PORT.lock().unwrap();
    for profile in ["ra2", "yuri"] {
        scenario(profile, Roster::Cooperative)
    }
}

// This peer test runs both clients in their own process, with independent
// clocks and different simulation executors. It uses the actual room handshake
// and turn stream, including the password, readiness and settlement paths.
#[test]
#[ignore = "requires both mounted profiles and exclusive access to LAN port 32121"]
fn lan_mounted_process_pair() {
    let _port = ROOM_PORT.lock().unwrap();
    const PROFILE: &str = "RERA21_TEST_LAN_PEER";
    let peer = std::env::var(PROFILE).ok();
    let host = peer.is_none();
    for profile in ["ra2", "yuri"] {
        if peer.as_ref().is_some_and(|s| s != profile) {
            continue;
        }
        let mut h = Harness {
            canvas: Canvas::new(),
            time: Instant::now(),
            output: std::env::var_os("RERA21_LAN_CAPTURE").map(PathBuf::from),
        };
        let mut g = h.open(
            profile,
            crate::config::default_map_for_profile(profile),
            host,
        );
        let limit = std::time::Instant::now() + Duration::from_secs(60);
        let check = || {
            assert!(
                std::time::Instant::now() < limit,
                "{profile} peer timed out (host={host})"
            )
        };
        let dir = tempfile::tempdir().unwrap();
        let mut child = if host {
            g.key("Tab");
            g.key("Tab");
            g.input_text("room-甲");
            h.rail(&mut g, 0);
            assert!(g.lan.view.room.is_some());
            Some(
                std::process::Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--ignored",
                        "--nocapture",
                        "--exact",
                        &format!(
                            "{}::lan_mounted_process_pair",
                            module_path!().split_once("::").unwrap().1
                        ),
                    ])
                    .env(PROFILE, profile)
                    .env("RERA21_SERIAL_SIM", "1")
                    .env("RERA21_CONFIG_DIR", dir.path())
                    .spawn()
                    .unwrap(),
            )
        } else {
            while !g.lan.view.servers.iter().any(|s| {
                s.address
                    .parse::<std::net::SocketAddr>()
                    .is_ok_and(|a| a.ip().is_loopback())
            }) {
                check();
                g.lan_frame();
                std::thread::sleep(Duration::from_millis(3));
            }
            h.capture(&mut g, "discovery");
            g.input_text(if profile == "ra2" {
                "127.0.0.1"
            } else {
                "[::1]"
            });
            g.key("Tab");
            g.input_text("room-甲");
            h.rail(&mut g, 1);
            None
        };
        while !g
            .lan
            .view
            .room
            .as_ref()
            .is_some_and(|r| r.players.len() == 2 && (!host || r.players[1].ready))
        {
            check();
            g.lan_frame();
            std::thread::sleep(Duration::from_millis(2));
        }
        h.settle(&mut g);
        h.rail(&mut g, 1);
        while !g.lan.playing() {
            check();
            h.frame(&mut g);
            std::thread::sleep(Duration::from_millis(2));
        }
        h.frame(&mut g);
        let origin = opening_actor(&g);
        g.input.selected = vec![origin.0];
        g.dispatch(Request::Move {
            ids: vec![origin.0],
            x: origin.1 + 3,
            y: origin.2 + 3,
        });
        let mut resigned = false;
        while !g.settled_skirmish() {
            check();
            assert!(
                g.lan.playing(),
                "lost {profile} session at {}: {:?}",
                g.tick(),
                g.message
            );
            let before = g.tick();
            let _ = g.pump_clock(h.time, h.time + Duration::from_millis(16), before);
            if !host && (32..96).contains(&before) {
                h.time += Duration::from_millis(60);
                g.hidden_lan_frame(&mut h.canvas);
            } else {
                h.frame(&mut g);
            }
            if (100..128).contains(&g.tick()) {
                assert_ne!(opening_actor(&g), origin);
            }
            if g.tick() >= 160 && !resigned && !host {
                assert!(g.resign_skirmish());
                resigned = true;
            }
            std::thread::sleep(Duration::from_millis(if host { 2 } else { 4 }));
        }
        assert!(g.tick() >= 160);
        assert!(
            matches!(g.state,Some(BattleResponse::State{winner:Some(w),..}) if w == u8::from(!host))
        );
        eprintln!(
            "{profile} host={host} final tick={} stamp={:016x}",
            g.tick(),
            g.session.as_ref().unwrap().sync_stamp().unwrap()
        );
        let result = format!(
            "{}:{}",
            g.tick(),
            g.session.as_ref().unwrap().sync_stamp().unwrap()
        );
        if let Some(ref mut c) = child {
            assert!(c.wait().unwrap().success());
            assert_eq!(
                result,
                std::fs::read_to_string(dir.path().join("result")).unwrap()
            );
        } else {
            let tmp = PathBuf::from(std::env::var_os("RERA21_CONFIG_DIR").unwrap());
            std::fs::write(tmp.join("result"), result).unwrap();
        }
    }
}
