use super::*;

struct Scene {
    h: Harvest,
    b: Battle,
    rules: Rules,
    meta: HashMap<u32, UnitMeta>,
}

impl Scene {
    fn new(name: &str, side: u8, x: i32, y: i32) -> Self {
        let rules = profile_rules("12");
        let meta = HashMap::from([meta_entry(1, name), meta_entry(2, "GAREFN")]);
        let mut b = open_battle(vec![
            Unit {
                id: 1,
                side,
                x,
                y,
                hp: 100,
                kind: KIND_TANK,
            },
            Unit {
                id: 2,
                side,
                x: 2,
                y: 2,
                hp: 1000,
                kind: KIND_BASE,
            },
        ]);
        b.set_campaign(true);
        assert!(b.reserve_starting_site_with_bib(2, 4, 3, true));
        assert!(b.set_refinery_access(2, true));
        let mut h = Harvest::default();
        h.bind_player_miners(&mut b, &rules, &meta, &[]);
        h.start_harvesting(&mut b, &rules, &meta, &[1]);
        Self { h, b, rules, meta }
    }

    fn advance(&mut self, end: u32, shortage: bool) {
        while self.b.tick_count() < end {
            self.h
                .dispatch_harvest_routes(&mut self.b, &self.rules, &self.meta, |_, _| shortage);
            self.b.tick();
            self.h.visit_missions(&mut self.b, &self.rules, &self.meta);
            self.h.tick(&mut self.b, &self.rules, &self.meta);
        }
    }
}

#[test]
fn unsuccessful_search_leaves_on_the_next_harvest_visit_even_without_a_peer() {
    let mut s = Scene::new("HARV", SIDE_PLAYER, 5, 3);
    s.advance(1, false);
    assert_eq!(s.h.miners[&1].clock, WorkClock::Exhausted(106));
    s.advance(105, false);
    assert!(!s.b.worker_order_active(1));
    s.advance(106, false);
    assert_eq!(s.h.miners[&1].clock, WorkClock::Yielding);
    assert!(s.b.worker_order_active(1));
    s.advance(450, false);
    assert_eq!(s.h.miners[&1].phase, Phase::Stationed);
    assert_ne!((s.b.units()[0].x, s.b.units()[0].y), (5, 3));
    assert_eq!(s.b.credits(), 1000);
}

#[test]
fn explicit_stop_and_dock_loss_invalidate_the_pending_departure() {
    for stop in [true, false] {
        let mut s = Scene::new("HARV", SIDE_PLAYER, 5, 3);
        s.advance(105, false);
        if stop {
            s.h.stop(&mut s.b, &[1], s.rules.general.guard_ground_ticks);
        } else {
            assert!(s.b.remove_structure(2));
        }
        s.advance(220, false);
        assert_eq!((s.b.units()[0].x, s.b.units()[0].y), (5, 3));
        assert!(!s.b.worker_order_active(1));
    }
}

#[test]
fn guard_resumption_depends_on_owner_dock_proximity_and_teleporter() {
    for (name, side, x, shortage, resumes) in [
        ("HARV", SIDE_PLAYER, 6, false, false),
        ("CMIN", SIDE_PLAYER, 6, false, true),
        ("CMIN", SIDE_PLAYER, 8, false, false),
        ("HARV", SIDE_ENEMY, 8, true, false),
        ("HARV", SIDE_ENEMY, 8, false, true),
    ] {
        let mut s = Scene::new(name, side, x, 3);
        s.advance(106, shortage);
        assert_eq!(s.h.miners[&1].phase, Phase::Stationed);
        s.h.set_map_ore(&[[9, 3, 2, 25]]);
        s.advance(108, shortage);
        assert_eq!(
            s.h.miners[&1].target_ore.is_some(),
            resumes,
            "{name} {side} {x} {shortage}"
        );
    }
}
