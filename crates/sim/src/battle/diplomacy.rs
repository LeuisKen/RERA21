//! Skirmish seat / team tables for multi-side battles.
//! Fixed-size O(1) side lookups; no per-unit diplomacy storage.

use super::{Battle, SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER};

/// Highest owner side (computer seat 160 → side 162).
const SKIRMISH_SIDE_MAX: u8 = 162;
const SKIRMISH_SIDE_SLOTS: usize = (SKIRMISH_SIDE_MAX as usize) + 1;

/// Compact seat table. Absent until [`Battle::set_skirmish_teams`] succeeds.
#[derive(Clone, Copy)]
pub(super) struct Diplomacy {
    configured: bool,
    /// Registered combatant sides.
    combatant: [bool; SKIRMISH_SIDE_SLOTS],
    /// Team id per side; meaningful only when `combatant[side]`.
    team: [u8; SKIRMISH_SIDE_SLOTS],
    /// Sticky eliminated owners; cleared only on a successful new seat config.
    /// Combatant / team rows stay so end-of-match display can still read seats.
    eliminated: [bool; SKIRMISH_SIDE_SLOTS],
}

impl Default for Diplomacy {
    fn default() -> Self {
        Self {
            configured: false,
            combatant: [false; SKIRMISH_SIDE_SLOTS],
            team: [0; SKIRMISH_SIDE_SLOTS],
            eliminated: [false; SKIRMISH_SIDE_SLOTS],
        }
    }
}

impl Diplomacy {
    fn slot(side: u8) -> Option<usize> {
        if side <= SKIRMISH_SIDE_MAX {
            Some(side as usize)
        } else {
            None
        }
    }

    fn is_combatant(&self, side: u8) -> bool {
        if self.configured {
            return Self::slot(side).is_some_and(|i| self.combatant[i]);
        }
        side == SIDE_PLAYER || side == SIDE_ENEMY
    }

    fn allied(&self, a: u8, b: u8) -> bool {
        if a == b {
            return true;
        }
        if self.configured {
            let (Some(ia), Some(ib)) = (Self::slot(a), Self::slot(b)) else {
                return false;
            };
            if !self.combatant[ia] || !self.combatant[ib] {
                return false;
            }
            let ta = self.team[ia];
            ta != 0 && ta == self.team[ib]
        } else {
            matches!((a, b), (SIDE_PLAYER, SIDE_ALLY) | (SIDE_ALLY, SIDE_PLAYER))
        }
    }

    fn hostile(&self, a: u8, b: u8) -> bool {
        if a == b {
            return false;
        }
        if self.configured {
            self.is_combatant(a) && self.is_combatant(b) && !self.allied(a, b)
        } else {
            matches!(
                (a, b),
                (SIDE_PLAYER, SIDE_ENEMY) | (SIDE_ENEMY, SIDE_PLAYER)
            )
        }
    }

    fn is_eliminated(&self, side: u8) -> bool {
        Self::slot(side).is_some_and(|i| self.eliminated[i])
    }

    fn mark_eliminated(&mut self, side: u8) {
        if let Some(i) = Self::slot(side) {
            self.eliminated[i] = true;
        }
    }
}

impl Battle {
    /// Register skirmish seats `(side, team)` once at tick 0 (non-campaign).
    ///
    /// Requires exactly one side `0`, unique valid sides, at least one non-player
    /// seat, and every existing non-neutral unit side covered. Failures leave
    /// prior tables untouched; success rebuilds winner.
    pub fn set_skirmish_teams(&mut self, seats: &[(u8, u8)]) -> bool {
        if self.tick != 0 || self.campaign {
            return false;
        }
        let mut next = Diplomacy {
            configured: true,
            ..Default::default()
        };
        let mut player_seats = 0u8;
        for &(side, team) in seats {
            // Reserved campaign / neutral owner ids stay out of skirmish seats.
            if side == SIDE_ALLY || side == SIDE_NEUTRAL || side > SKIRMISH_SIDE_MAX {
                return false;
            }
            if team > 4 {
                return false;
            }
            let i = side as usize;
            if next.combatant[i] {
                return false;
            }
            next.combatant[i] = true;
            next.team[i] = team;
            if side == SIDE_PLAYER {
                player_seats = player_seats.saturating_add(1);
            }
        }
        if player_seats != 1 {
            return false;
        }
        // At least one registered seat must be hostile to the player (reject all-allied).
        let has_hostile = seats
            .iter()
            .any(|&(side, _)| side != SIDE_PLAYER && next.hostile(SIDE_PLAYER, side));
        if !has_hostile {
            return false;
        }
        for u in &self.units {
            if u.side == SIDE_NEUTRAL {
                continue;
            }
            if !next.is_combatant(u.side) {
                return false;
            }
        }
        self.diplomacy = next;
        self.refresh_winner();
        true
    }

    /// Whether [`Battle::set_skirmish_teams`] has been applied.
    pub fn skirmish_configured(&self) -> bool {
        self.diplomacy.configured
    }

    /// Registered skirmish combatant, or legacy sides 0/1 when unconfigured.
    pub fn is_combatant(&self, side: u8) -> bool {
        self.diplomacy.is_combatant(side)
    }

    /// Owners that may shoot each other under current rules.
    pub fn hostile(&self, a: u8, b: u8) -> bool {
        self.diplomacy.hostile(a, b)
    }

    /// Same owner, same non-zero team, or legacy player↔passive ally.
    pub fn allied(&self, a: u8, b: u8) -> bool {
        self.diplomacy.allied(a, b)
    }

    /// Whether `side` was marked eliminated after a successful seat config.
    /// Unconfigured battles always report false. Combatant / team rows are kept.
    pub fn skirmish_eliminated(&self, side: u8) -> bool {
        self.diplomacy.configured && self.diplomacy.is_eliminated(side)
    }

    /// Sticky defeat mark for a registered skirmish owner (combatant / team unchanged).
    pub(super) fn mark_skirmish_eliminated(&mut self, side: u8) {
        if self.diplomacy.configured {
            self.diplomacy.mark_eliminated(side);
        }
    }

    /// Skirmish AI move for living mobile units of `side`.
    /// Only registered non-player combatants; rejects campaign, ended battles,
    /// out-of-bounds cells, and i32 extremes.
    pub fn ai_move_for(&mut self, side: u8, ids: &[u32], x: i32, y: i32) {
        if self.campaign || self.winner.is_some() {
            return;
        }
        if side == SIDE_PLAYER || !self.is_combatant(side) {
            return;
        }
        self.issue_side_move(side, ids, x, y);
    }

    /// Single-pass nearest living hostile (Chebyshev, then smaller id).
    /// When `attacker` is set, skips candidates that fail [`Battle::can_engage_target`].
    pub(super) fn nearest_hostile_living(
        &self,
        from_side: u8,
        x: i32,
        y: i32,
        attacker: Option<usize>,
    ) -> Option<u32> {
        let mut best: Option<(i32, u32)> = None;
        for (ui, u) in self.units.iter().enumerate() {
            if u.hp <= 0 || !self.hostile(from_side, u.side) {
                continue;
            }
            if !self.auto_candidate(ui) {
                continue;
            }
            if let Some(ai) = attacker {
                if !self.can_engage_target(ai, ui) {
                    continue;
                }
            }
            let d = super::chebyshev(x, y, u.x, u.y);
            let better = match best {
                None => true,
                Some((bd, bid)) => d < bd || (d == bd && u.id < bid),
            };
            if better {
                best = Some((d, u.id));
            }
        }
        best.map(|(_, id)| id)
    }

    /// Nearest living hostile already inside weapon range.
    /// Delegates to the spatial / scan path with a legacy opposite-side hint.
    pub(super) fn nearest_hostile_in_weapon_range(&self, attacker: usize) -> Option<u32> {
        if attacker >= self.units.len() {
            return None;
        }
        // Unconfigured path still filters by exact side; configured ignores the hint.
        let hint = if self.units[attacker].side == SIDE_PLAYER {
            SIDE_ENEMY
        } else {
            SIDE_PLAYER
        };
        self.nearest_living_in_weapon_range(attacker, hint)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        KIND_INFANTRY, Order, SIDE_ALLY, SIDE_ENEMY, SIDE_NEUTRAL, SIDE_PLAYER, Unit, default_hp,
    };
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    fn u(id: u32, side: u8, x: i32, y: i32) -> Unit {
        Unit {
            id,
            side,
            x,
            y,
            hp: default_hp(KIND_INFANTRY),
            kind: KIND_INFANTRY,
        }
    }

    fn open(w: i32, h: i32) -> Vec<bool> {
        vec![false; (w * h) as usize]
    }

    #[test]
    fn three_way_hostility_and_allies() {
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, 0, 0),
                u(2, SIDE_ENEMY, 2, 0),
                u(3, 4, 4, 0),
            ],
            open(8, 1),
        );
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0), (4, 0)]));
        assert!(b.skirmish_configured());
        assert!(b.hostile(0, 1) && b.hostile(0, 4) && b.hostile(1, 4));
        assert!(!b.allied(0, 1) && !b.allied(1, 4));
        assert!(!b.hostile(0, 0));
        assert!(b.allied(4, 4));
    }

    #[test]
    fn side_four_alone_does_not_premature_win() {
        let mut b = Battle::new(
            4,
            1,
            vec![u(1, SIDE_PLAYER, 0, 0), u(2, 4, 3, 0)],
            open(4, 1),
        );
        // Legacy tables would treat missing side-1 as an instant player win.
        assert_eq!(b.winner(), Some(SIDE_PLAYER));
        assert!(b.set_skirmish_teams(&[(0, 0), (4, 0)]));
        assert_eq!(b.winner(), None);
        assert!(b.hostile(0, 4));
    }

    #[test]
    fn allies_reject_player_attack() {
        let mut b = Battle::new(
            6,
            1,
            vec![
                u(1, SIDE_PLAYER, 0, 0),
                u(2, SIDE_ENEMY, 2, 0),
                u(3, 4, 4, 0),
            ],
            open(6, 1),
        );
        assert!(b.set_skirmish_teams(&[(0, 1), (1, 1), (4, 0)]));
        assert!(b.allied(0, 1));
        assert!(!b.hostile(0, 1));
        assert!(b.hostile(0, 4));
        b.attack(&[1], 2);
        assert!(
            b.order_idle(1),
            "same-team ally is not a legal attack target"
        );
        b.attack(&[1], 3);
        assert!(!b.order_idle(1), "hostile side 4 accepts attack");
    }

    #[test]
    fn empty_seat_skip_and_illegal_inputs() {
        let mut b = Battle::new(
            4,
            1,
            vec![u(1, SIDE_PLAYER, 0, 0), u(2, 4, 2, 0)],
            open(4, 1),
        );
        // Skip unused computer seat 1.
        assert!(b.set_skirmish_teams(&[(0, 0), (4, 0)]));
        assert!(b.is_combatant(0) && b.is_combatant(4));
        assert!(!b.is_combatant(1));

        let mut bad = Battle::new(
            4,
            1,
            vec![u(1, SIDE_PLAYER, 0, 0), u(2, SIDE_ENEMY, 2, 0)],
            open(4, 1),
        );
        assert!(!bad.set_skirmish_teams(&[(0, 0)])); // no enemy
        assert!(!bad.skirmish_configured());
        assert!(!bad.set_skirmish_teams(&[(1, 0), (4, 0)])); // missing player
        assert!(!bad.set_skirmish_teams(&[(0, 0), (0, 1), (1, 0)])); // duplicate 0
        assert!(!bad.set_skirmish_teams(&[(0, 0), (1, 0), (1, 2)])); // duplicate side
        assert!(!bad.set_skirmish_teams(&[(0, 0), (3, 0)])); // neutral seat
        assert!(!bad.set_skirmish_teams(&[(0, 0), (1, 0), (200, 0)])); // side too high
        // Coverage: side-1 unit present but seats omit it.
        assert!(!bad.set_skirmish_teams(&[(0, 0), (4, 0)]));
        bad.set_campaign(true);
        assert!(!bad.set_skirmish_teams(&[(0, 0), (1, 0)]));
        bad.set_campaign(false);
        assert!(bad.set_skirmish_teams(&[(0, 0), (1, 0)]));
        bad.tick();
        assert!(!bad.set_skirmish_teams(&[(0, 0), (1, 0)])); // tick != 0
    }

    #[test]
    fn same_team_win_loss_and_ai_move_for() {
        let mut b = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, 0, 0),
                u(2, SIDE_ENEMY, 1, 0),
                u(3, 4, 6, 0),
            ],
            open(8, 1),
        );
        assert!(b.set_skirmish_teams(&[(0, 2), (1, 2), (4, 0)]));
        assert_eq!(b.winner(), None);
        // Wipe only the hostile owner; player-team ally keeps the match alive for 0.
        let ti = b.index_of(3).unwrap();
        b.units[ti].hp = 0;
        b.refresh_winner();
        assert_eq!(b.winner(), Some(SIDE_PLAYER));

        let mut loss = Battle::new(
            8,
            1,
            vec![
                u(1, SIDE_PLAYER, 0, 0),
                u(2, SIDE_ENEMY, 1, 0),
                u(3, 4, 6, 0),
            ],
            open(8, 1),
        );
        assert!(loss.set_skirmish_teams(&[(0, 2), (1, 2), (4, 0)]));
        let p = loss.index_of(1).unwrap();
        let a = loss.index_of(2).unwrap();
        loss.units[p].hp = 0;
        loss.units[a].hp = 0;
        loss.refresh_winner();
        assert_eq!(loss.winner(), Some(SIDE_ENEMY));

        let mut move_b = Battle::new(
            6,
            1,
            vec![u(1, SIDE_PLAYER, 0, 0), u(4, 4, 4, 0)],
            open(6, 1),
        );
        assert!(move_b.set_skirmish_teams(&[(0, 0), (4, 0)]));
        move_b.ai_move(&[4], 1, 0); // wrapper still filters SIDE_ENEMY only
        assert_eq!(move_b.units().iter().find(|x| x.id == 4).unwrap().x, 4);
        move_b.ai_move_for(4, &[4], 1, 0);
        for _ in 0..20 {
            move_b.tick();
        }
        assert!(move_b.units().iter().find(|x| x.id == 4).unwrap().x < 4);
    }

    #[test]
    fn legacy_unconfigured_rules_unchanged() {
        let b = Battle::new(
            4,
            1,
            vec![u(1, SIDE_PLAYER, 0, 0), u(2, SIDE_ENEMY, 2, 0)],
            open(4, 1),
        );
        assert!(!b.skirmish_configured());
        assert!(b.hostile(0, 1) && !b.hostile(0, 4));
        assert!(b.allied(0, 2) && !b.allied(0, 1));
        assert!(b.is_combatant(0) && b.is_combatant(1));
        assert!(!b.is_combatant(4));
    }

    #[test]
    fn rejects_reserved_sides_and_team_above_four() {
        let mut b = Battle::new(
            4,
            1,
            vec![u(1, SIDE_PLAYER, 0, 0), u(2, SIDE_ENEMY, 2, 0)],
            open(4, 1),
        );
        assert!(!b.set_skirmish_teams(&[(0, 0), (SIDE_ALLY, 0)]));
        assert!(!b.set_skirmish_teams(&[(0, 0), (SIDE_NEUTRAL, 0)]));
        assert!(!b.set_skirmish_teams(&[(0, 0), (1, 5)]));
        assert!(!b.skirmish_configured());
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 4)]));
        assert!(b.skirmish_configured());
    }

    #[test]
    fn rejects_all_same_team_with_no_hostile() {
        let mut b = Battle::new(
            4,
            1,
            vec![u(1, SIDE_PLAYER, 0, 0), u(2, 4, 2, 0)],
            open(4, 1),
        );
        assert!(!b.set_skirmish_teams(&[(0, 1), (4, 1)]));
        assert!(!b.skirmish_configured());
        // Independent teams (0) still count as mutual hostiles.
        assert!(b.set_skirmish_teams(&[(0, 0), (4, 0)]));
    }

    #[test]
    fn ai_move_for_rejects_player_side() {
        let mut b = Battle::new(
            6,
            1,
            vec![u(1, SIDE_PLAYER, 0, 0), u(4, 4, 4, 0)],
            open(6, 1),
        );
        assert!(b.set_skirmish_teams(&[(0, 0), (4, 0)]));
        b.ai_move_for(SIDE_PLAYER, &[1], 2, 0);
        assert_eq!(b.units().iter().find(|x| x.id == 1).unwrap().x, 0);
        // Unregistered side stays put as well.
        b.ai_move_for(1, &[4], 1, 0);
        assert_eq!(b.units().iter().find(|x| x.id == 4).unwrap().x, 4);
    }

    #[test]
    fn extra_seat_local_auto_attack() {
        let mut b = Battle::new(
            8,
            1,
            vec![u(1, SIDE_PLAYER, 0, 0), u(2, 4, 2, 0)],
            open(8, 1),
        );
        assert!(b.set_skirmish_teams(&[(0, 0), (4, 0)]));
        b.set_base_ai(true);
        b.tick();
        assert!(matches!(
            b.agents[b.index_of(2).unwrap()].order,
            Order::Guard { target: 1 }
        ));
        assert!(matches!(
            b.agents[b.index_of(1).unwrap()].order,
            Order::Guard { target: 2 }
        ));
    }

    #[test]
    fn eliminated_mark_keeps_seats_and_clears_on_reconfig() {
        let mut b = Battle::new(
            4,
            1,
            vec![u(1, SIDE_PLAYER, 0, 0), u(2, SIDE_ENEMY, 2, 0)],
            open(4, 1),
        );
        assert!(!b.skirmish_eliminated(SIDE_ENEMY));
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
        b.mark_skirmish_eliminated(SIDE_ENEMY);
        assert!(b.skirmish_eliminated(SIDE_ENEMY));
        assert!(b.is_combatant(SIDE_ENEMY));
        assert!(b.hostile(SIDE_PLAYER, SIDE_ENEMY));
        // Fresh config zeroes the eliminated table; combatant rows rebuild from seats.
        assert!(b.set_skirmish_teams(&[(0, 0), (1, 0)]));
        assert!(!b.skirmish_eliminated(SIDE_ENEMY));
        assert!(b.is_combatant(SIDE_ENEMY));
    }
}
