//! Structure buildup: absolute-tick block before a living kind-2 may fire
//! or accept facility enter (hospital / grinder / bunker / absorb / garrison strict).

use super::{Battle, KIND_BASE};

impl Battle {
    /// Start or restart buildup on a living kind-2 unit.
    ///
    /// `ticks == 0` means already ready (clears any prior record). Records the
    /// current [`Battle::tick`] as the start absolute tick otherwise. Age is
    /// read from the same clock: at start `T` progress is `(0, n)`; at `T+n`
    /// still waiting; at `T+n+1` ready (`None`).
    pub fn begin_buildup(&mut self, id: u32, ticks: u32) -> bool {
        self.set_buildup_window(id, (ticks != 0).then_some(ticks))
    }

    /// The first ready tick is exactly T + duration. A single occupied tick
    /// is a valid window when construction starts in the current visit.
    pub fn begin_buildup_for(&mut self, id: u32, duration: u32) -> bool {
        self.set_buildup_window(id, duration.checked_sub(1))
    }

    fn set_buildup_window(&mut self, id: u32, last_waiting_tick: Option<u32>) -> bool {
        let Some(ui) = self.index_of(id) else {
            return false;
        };
        if self.units[ui].hp <= 0 || self.units[ui].kind != KIND_BASE {
            return false;
        }
        self.agents[ui].buildup = last_waiting_tick.map(|ticks| (self.tick, ticks));
        true
    }

    /// Progress of an in-progress buildup: `(elapsed, total)` sim ticks.
    ///
    /// Preset / never-started / finished / missing / non-base → `None`.
    /// Morph / undeploy / remove clear the agent record so no window survives.
    pub fn buildup(&self, id: u32) -> Option<(u32, u32)> {
        let ui = self.index_of(id)?;
        if self.units[ui].hp <= 0 || self.units[ui].kind != KIND_BASE {
            return None;
        }
        let (start, total) = self.agents[ui].buildup?;
        let elapsed = self.tick.saturating_sub(start);
        if elapsed > total {
            return None;
        }
        Some((elapsed, total))
    }

    /// First ready tick of a structure constructed during the battle.
    /// Preset structures have none. An unfinished one reports a later tick.
    pub fn structure_completed_at(&self, id: u32) -> Option<u32> {
        let (start, total) = self.agents[self.index_of(id)?].buildup?;
        Some(start.saturating_add(total).saturating_add(1))
    }

    /// Whether unit index `ui` is a living kind-2 still inside its buildup window.
    /// Used by engage / auto-fire gates; invalid index is not building up.
    pub(super) fn building_up(&self, ui: usize) -> bool {
        if ui >= self.units.len() || ui >= self.agents.len() {
            return false;
        }
        if self.units[ui].hp <= 0 || self.units[ui].kind != KIND_BASE {
            return false;
        }
        let Some((start, total)) = self.agents[ui].buildup else {
            return false;
        };
        self.tick.saturating_sub(start) <= total
    }

    /// Drop any buildup record on this agent slot (morph / undeploy / replace).
    pub(super) fn clear_buildup_at(&mut self, ui: usize) {
        if ui < self.agents.len() {
            self.agents[ui].buildup = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use alloc::vec::Vec;

    use super::super::{
        KIND_BASE, KIND_INFANTRY, KIND_TANK, Order, SIDE_ENEMY, SIDE_PLAYER, TARGETS_ALL, Unit,
        UnitSpec, default_hp,
    };
    use super::*;

    fn u(id: u32, side: u8, kind: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: default_hp(kind),
            kind,
        }
    }

    fn open_map(w: i32, h: i32) -> Vec<bool> {
        vec![false; (w * h) as usize]
    }

    fn armed_tower() -> UnitSpec {
        UnitSpec {
            max_hp: 800,
            targets: TARGETS_ALL,
            range_256: 5 * 256,
            damage: 20,
            rof: 1,
            speed: 0,
            armor: 0,
            verses: [1000; 11],
            secondary: None,
        }
    }

    #[test]
    fn preset_and_zero_ticks_are_ready() {
        let mut b = Battle::new(
            4,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 3, 1),
            ],
            open_map(4, 2),
        );
        assert!(b.buildup(1).is_none(), "preset building is ready");
        assert!(b.begin_buildup(1, 0));
        assert!(b.buildup(1).is_none(), "zero ticks stays ready");
        assert!(!b.begin_buildup(99, 54));
        assert!(!b.begin_buildup(3, 54));
        // Infantry rejected.
        let mut mixed = Battle::new(
            3,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_INFANTRY, 0, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 2, 0),
            ],
            open_map(3, 1),
        );
        assert!(!mixed.begin_buildup(1, 54));
        assert!(mixed.buildup(1).is_none());
    }

    #[test]
    fn buildup_blocks_for_total_ticks_then_ready() {
        let mut b = Battle::new(
            4,
            2,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(2, SIDE_ENEMY, KIND_BASE, 3, 1),
            ],
            open_map(4, 2),
        );
        assert_eq!(b.tick_count(), 0);
        assert!(b.begin_buildup(1, 54));
        assert_eq!(b.buildup(1), Some((0, 54)));
        for _ in 0..54 {
            b.tick();
        }
        assert_eq!(b.tick_count(), 54);
        assert_eq!(b.buildup(1), Some((54, 54)), "T+n still waiting");
        b.tick();
        assert_eq!(b.tick_count(), 55);
        assert!(b.buildup(1).is_none(), "T+n+1 ready");
    }

    #[test]
    fn buildup_blocks_manual_and_auto_fire_until_ready() {
        let mut b = Battle::new(
            3,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(3, 1),
        );
        assert!(b.configure(1, armed_tower()));
        assert!(b.begin_buildup(1, 54));
        let hp0 = b.units().iter().find(|x| x.id == 2).unwrap().hp;
        b.attack(&[1], 2);
        assert!(b.order_idle(1), "engage gated while building up");
        for _ in 0..8 {
            b.tick();
            assert_eq!(
                b.units().iter().find(|x| x.id == 2).unwrap().hp,
                hp0,
                "no damage during buildup"
            );
            assert!(b.shots().is_empty());
        }
        assert!(b.buildup(1).is_some());

        // Finish the remaining wait (already advanced 8).
        for _ in 0..(54 - 8) {
            b.tick();
        }
        assert_eq!(b.buildup(1), Some((54, 54)));
        b.tick();
        assert!(b.buildup(1).is_none());

        b.attack(&[1], 2);
        assert!(!b.order_idle(1), "may attack after ready");
        b.tick();
        assert!(
            b.units().iter().find(|x| x.id == 2).unwrap().hp < hp0,
            "first ready fire lands"
        );
    }

    #[test]
    fn morph_and_remove_clear_buildup() {
        let mut b = Battle::new(
            8,
            8,
            vec![
                u(1, SIDE_PLAYER, KIND_TANK, 3, 3),
                u(2, SIDE_ENEMY, KIND_BASE, 7, 7),
            ],
            open_map(8, 8),
        );
        assert!(b.morph_unit(1, 2, 2, KIND_BASE, 800, 2, 2));
        assert!(b.begin_buildup(1, 54));
        assert_eq!(b.buildup(1), Some((0, 54)));
        // Undeploy / replace must not leave a stale record on the tank form.
        assert!(b.morph_unit(1, 3, 3, KIND_TANK, 240, 1, 1));
        assert!(b.buildup(1).is_none());
        assert!(!b.begin_buildup(1, 54), "tank is not kind-2");

        // Redeploy, start buildup, then sell.
        assert!(b.morph_unit(1, 2, 2, KIND_BASE, 800, 2, 2));
        assert!(b.begin_buildup(1, 54));
        assert!(b.remove_structure(1));
        assert!(b.buildup(1).is_none(), "removed id has no leftover");
        assert!(b.units().iter().all(|x| x.id != 1));
    }

    #[test]
    fn player_tower_buildup_blocks_alert_auto_fire() {
        // Player kind-2 with a real weapon auto-Guards in range without skirmish AI.
        let mut b = Battle::new(
            4,
            1,
            vec![
                u(1, SIDE_PLAYER, KIND_BASE, 0, 0),
                u(2, SIDE_ENEMY, KIND_INFANTRY, 1, 0),
            ],
            open_map(4, 1),
        );
        assert!(b.configure(1, armed_tower()));
        assert!(b.begin_buildup(1, 54));
        let hp0 = b.units().iter().find(|x| x.id == 2).unwrap().hp;
        for _ in 0..8 {
            b.tick();
            assert!(
                matches!(b.agents[b.index_of(1).unwrap()].order, Order::Idle),
                "alert/auto must not arm during buildup"
            );
            assert_eq!(b.units().iter().find(|x| x.id == 2).unwrap().hp, hp0);
            assert!(b.shots().is_empty());
        }
        // After the window, the same tower may auto-Guard again.
        for _ in 0..(54 - 8 + 1) {
            b.tick();
        }
        assert!(b.buildup(1).is_none());
        b.tick();
        assert!(
            matches!(
                b.agents[b.index_of(1).unwrap()].order,
                Order::Guard { target: 2 }
            ),
            "auto fire resumes when ready"
        );
    }
}
