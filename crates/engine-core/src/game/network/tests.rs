//! Opt-in end-to-end test. Each client owns a real shell, clock, renderer,
//! asset mount, order channel and battle. Only the capture surface is shared.
use super::Game;
use crate::{canvas::Canvas, config::parse_from, lan::Action};
use rera21_match::battle::{BattleResponse, Request};
use rera21_profiles::seats::{ONLINE_INITIAL_SEATS, RandomMap, SOLO_MAX_SEATS};
use std::{path::PathBuf, time::Duration};
use web_time::Instant;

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
        .find(|u| u.side == 0 && u.kind == 1)
        .or_else(|| units.iter().find(|u| u.side == 0))
        .expect("local army");
    (unit.id, unit.x, unit.y)
}
fn advance(games: &mut [Box<Game>], profile: &str, steps: u32) {
    let count = games.len();
    let start = games[0].tick();
    for tick in start + 1..=start + steps {
        for _ in 0..500 {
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
            std::thread::yield_now();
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
fn scenario(profile: &str, large: bool) {
    let mut h = Harness {
        canvas: Canvas::new(),
        time: Instant::now(),
        output: std::env::var_os("RERA21_LAN_CAPTURE").map(PathBuf::from),
    };
    let count = if large { ONLINE_INITIAL_SEATS } else { 2 };
    let name = if large {
        RandomMap::new(SOLO_MAX_SEATS, 23).name()
    } else {
        crate::config::default_map_for_profile(profile).into()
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
    for _ in 0..400 {
        for g in &mut games {
            if g.session.is_none() {
                h.frame(g)
            } else {
                g.lan_frame()
            }
        }
        if games.iter().all(|g| g.lan.playing()) {
            break;
        }
        if games.iter().any(|g| !g.lan.active()) {
            break;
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
    advance(&mut games, profile, if large { 96 } else { 128 });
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
        assert!(started > 0);
        games.pop();
        advance(&mut games, profile, 8);
        assert!(games[0].session.as_ref().unwrap().skirmish_census()[count - 1].defeated);
    } else {
        for g in &mut games {
            let id = opening_actor(g).0;
            assert!(g.session.as_ref().unwrap().has_deploy_action(&[id]));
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
        for _ in 0..512 {
            for g in &mut games {
                if !g.settled_skirmish() {
                    g.run_steps(1)
                }
            }
            if games.iter().all(|g| g.settled_skirmish()) {
                break;
            }
        }
        for (i, g) in games.iter().enumerate() {
            assert!(
                matches!(g.state,Some(BattleResponse::State{winner:Some(w),..})if w==i as u8),
                "incorrect settlement for row {i}"
            );
        }
    }
}
#[test]
#[ignore = "requires RERA21_ASSETS, localhost port 32121 and both IP families"]
fn lan_mounted_desktop_battle() {
    for profile in ["ra2", "yuri"] {
        scenario(profile, false)
    }
}
#[test]
#[ignore = "requires RERA21_ASSETS and memory for twelve complete clients"]
fn lan_mounted_cooperative_battle() {
    for profile in ["ra2", "yuri"] {
        scenario(profile, true)
    }
}
