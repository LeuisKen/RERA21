//! Order / action feedback for the native match surface.
//!
//! Each accepted order generates a typed pulse. The presentation layer can
//! decide whether to repeat a voice using the actual audio playback cursor.
//! The simulation clock and audio clock run independently.
//!
//! order effects are snapshotted then drained once per logic tick
//! (`apply_session_order_effects`). Callers must not re-read the same
//! `OrderEffect` buffer after drain; [`SessionFeedback::drain_orders`] /
//! [`SessionFeedback::drain_pings`] consume HUD pulses exactly once.

use rera21_sim::orders::OrderKind;

/// Cursor / voice class for one accepted player order (baseline enum order).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
#[repr(u8)]
pub enum OrderFeedback {
    #[default]
    None = 0,
    Move = 1,
    Attack = 2,
    Enter = 3,
    Capture = 4,
    SpecialAttack = 5,
}

impl OrderFeedback {
    /// Map a resolved order kind to feedback. Force-attack / mig-style specials
    /// stay `Attack` unless the caller upgrades via [`Self::special_attack`].
    pub fn from_order(kind: OrderKind) -> Self {
        match kind {
            OrderKind::Move
            | OrderKind::ForceMove
            | OrderKind::AttackMove
            | OrderKind::Guard
            | OrderKind::GuardArea
            | OrderKind::Gather
            | OrderKind::Dock
            | OrderKind::Scatter
            | OrderKind::Cheer => Self::Move,
            OrderKind::Attack | OrderKind::ForceAttack | OrderKind::PlaceBomb => Self::Attack,
            OrderKind::EnterTransport => Self::Enter,
            OrderKind::Capture
            | OrderKind::RepeatCapture
            | OrderKind::Occupy
            | OrderKind::Repair
            | OrderKind::Deploy
            | OrderKind::DeploySelected => Self::Capture,
            OrderKind::Stop => Self::None,
        }
    }

    pub fn special_attack(self) -> Self {
        if matches!(self, Self::Attack) {
            Self::SpecialAttack
        } else {
            self
        }
    }

    pub fn is_none(self) -> bool {
        matches!(self, Self::None)
    }
}

/// One feedback pulse for the HUD / audio drain.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FeedbackPulse {
    pub kind: OrderFeedback,
    /// Sim tick when the order was accepted.
    pub tick: u32,
    /// Primary actor id (0 = none / group-only).
    pub unit: u32,
    /// Optional cell focus; `x < 0` means omitted.
    pub x: i32,
    pub y: i32,
    /// Optional object focus; 0 means omitted.
    pub target: u32,
}

/// Map ping from `PingLocation` actions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PingPulse {
    pub tick: u32,
    pub x: i32,
    pub y: i32,
}

/// Transient feedback for the current presentation frame.
#[derive(Debug, Default)]
pub struct SessionFeedback {
    pulses: Vec<FeedbackPulse>,
    pings: Vec<PingPulse>,
    last_kind: OrderFeedback,
}

impl super::BattleSession {
    /// End a presentation frame after consuming any wanted audio or map pulses.
    /// Leftovers expire together, even when several logic ticks were batched.
    pub fn finish_feedback_frame(&mut self) {
        self.finish_pulses();
        self.acknowledge_cues(u32::MAX);
    }

    pub(crate) fn finish_pulses(&mut self) {
        self.feedback.finish_frame();
    }

    pub(crate) fn acknowledge_cues(&mut self, through: u32) {
        if let Some(mission) = self.mission.as_mut() {
            mission.acknowledge_cues(through);
        }
    }
}

impl SessionFeedback {
    pub fn finish_frame(&mut self) {
        self.pulses.clear();
        self.pings.clear();
    }

    pub fn clear(&mut self) {
        self.finish_frame();
        self.last_kind = OrderFeedback::None;
    }

    /// Record an accepted order.
    pub fn record_order(
        &mut self,
        kind: OrderKind,
        tick: u32,
        unit: u32,
        x: i32,
        y: i32,
        target: u32,
        special: bool,
    ) {
        let mut fb = OrderFeedback::from_order(kind);
        if special {
            fb = fb.special_attack();
        }
        self.record_class(fb, tick, unit, x, y, target);
    }

    /// Record feedback from a JSON request path where only the class is known.
    pub fn record_class(
        &mut self,
        kind: OrderFeedback,
        tick: u32,
        unit: u32,
        x: i32,
        y: i32,
        target: u32,
    ) {
        if kind.is_none() {
            return;
        }
        self.pulses.push(FeedbackPulse {
            kind,
            tick,
            unit,
            x,
            y,
            target,
        });
        self.last_kind = kind;
    }

    pub fn record_ping(&mut self, tick: u32, x: i32, y: i32) {
        self.pings.push(PingPulse { tick, x, y });
    }

    /// Drain order pulses since the last take in this frame.
    /// Single consumption: subsequent drains are empty until new records.
    pub fn drain_orders(&mut self) -> Vec<FeedbackPulse> {
        if self.pulses.is_empty() {
            return Vec::new();
        }
        core::mem::take(&mut self.pulses)
    }

    /// Drain map pings since the last take.
    /// Single consumption: subsequent drains are empty until new records.
    pub fn drain_pings(&mut self) -> Vec<PingPulse> {
        if self.pings.is_empty() {
            return Vec::new();
        }
        core::mem::take(&mut self.pings)
    }

    /// True when no order / ping pulses remain (post-drain or idle).
    pub fn is_clear(&self) -> bool {
        self.pulses.is_empty() && self.pings.is_empty()
    }

    pub fn pending_orders(&self) -> &[FeedbackPulse] {
        &self.pulses
    }

    pub fn pending_pings(&self) -> &[PingPulse] {
        &self.pings
    }

    pub fn last_kind(&self) -> OrderFeedback {
        self.last_kind
    }
}

/// Convenience: feedback class for the common JSON ops.
pub fn feedback_for_move() -> OrderFeedback {
    OrderFeedback::Move
}

pub fn feedback_for_attack(special: bool) -> OrderFeedback {
    if special {
        OrderFeedback::SpecialAttack
    } else {
        OrderFeedback::Attack
    }
}

pub fn feedback_for_capture() -> OrderFeedback {
    OrderFeedback::Capture
}

pub fn feedback_for_enter() -> OrderFeedback {
    OrderFeedback::Enter
}

/// Spy infiltrate / engineer capture cursor class.
pub fn feedback_for_spy() -> OrderFeedback {
    OrderFeedback::Capture
}

/// Mind-control / psychic special attack cursor class.
/// Session attack path uses this when any ordered unit has `special.capacity > 0`.
pub fn feedback_for_control() -> OrderFeedback {
    OrderFeedback::SpecialAttack
}

/// Map a resolved sim [`OrderEffect`] into a HUD receipt class when useful.
pub fn feedback_for_effect(effect: &rera21_sim::battle::OrderEffect) -> OrderFeedback {
    use rera21_sim::battle::OrderEffect;
    match effect {
        OrderEffect::Deploy { .. } => OrderFeedback::Capture,
        OrderEffect::Board { .. } => OrderFeedback::Enter,
        OrderEffect::GatherAt { .. }
        | OrderEffect::RearmDock { .. }
        | OrderEffect::RallyAt { .. }
        | OrderEffect::RallyReset { .. }
        | OrderEffect::HarvestStop { .. } => OrderFeedback::Move,
        OrderEffect::SetPrimary { .. } => OrderFeedback::Capture,
        OrderEffect::Cheer { .. } => OrderFeedback::Move,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_kind_maps_to_baseline_classes() {
        assert_eq!(
            OrderFeedback::from_order(OrderKind::Move),
            OrderFeedback::Move
        );
        assert_eq!(
            OrderFeedback::from_order(OrderKind::Attack),
            OrderFeedback::Attack
        );
        assert_eq!(
            OrderFeedback::from_order(OrderKind::EnterTransport),
            OrderFeedback::Enter
        );
        assert_eq!(
            OrderFeedback::from_order(OrderKind::Capture),
            OrderFeedback::Capture
        );
        assert_eq!(
            OrderFeedback::from_order(OrderKind::Stop),
            OrderFeedback::None
        );
        assert_eq!(
            OrderFeedback::from_order(OrderKind::Attack).special_attack(),
            OrderFeedback::SpecialAttack
        );
    }

    #[test]
    fn same_class_keeps_new_destinations() {
        let mut fb = SessionFeedback::default();
        fb.record_order(OrderKind::Move, 10, 1, 2, 3, 0, false);
        assert_eq!(fb.pending_orders().len(), 1);
        fb.record_order(OrderKind::Move, 11, 1, 4, 5, 0, false);
        assert_eq!(fb.pending_orders().len(), 2);
        fb.record_order(OrderKind::Attack, 11, 1, 0, 0, 9, false);
        assert_eq!(fb.pending_orders().len(), 3);
        fb.record_order(OrderKind::Move, 20, 1, 0, 0, 0, false);
        assert_eq!(fb.pending_orders().len(), 4);
        let drained = fb.drain_orders();
        assert_eq!(drained.len(), 4);
        assert_eq!((drained[1].x, drained[1].y), (4, 5));
        assert!(fb.pending_orders().is_empty());
    }

    #[test]
    fn burst_preserves_every_accepted_pulse_until_presentation() {
        let mut fb = SessionFeedback::default();
        for i in 0..96 {
            let order = if i % 2 == 0 {
                OrderKind::Attack
            } else {
                OrderKind::Move
            };
            fb.record_order(order, 7, i + 1, 0, 0, 0, false);
            fb.record_ping(7, i as i32, 0);
        }
        let orders = fb.drain_orders();
        assert_eq!(orders.len(), 96);
        assert_eq!((orders[0].unit, orders[95].unit), (1, 96));
        assert_eq!(fb.pending_pings().len(), 96);
        assert_eq!(fb.pending_pings()[0].x, 0);
        fb.finish_frame();
        assert!(fb.is_clear());
        fb.record_order(OrderKind::Move, 8, 1, 9, 0, 0, false);
        assert_eq!(fb.pending_orders().len(), 1);
        fb.record_order(OrderKind::Move, 11, 1, 9, 0, 0, false);
        assert_eq!(fb.pending_orders().len(), 2);
        fb.finish_frame();
        assert!(fb.is_clear());
    }

    #[test]
    fn ping_drain_independent() {
        let mut fb = SessionFeedback::default();
        fb.record_ping(1, 8, 9);
        fb.record_ping(2, 1, 1);
        assert_eq!(fb.drain_pings().len(), 2);
        assert!(fb.pending_pings().is_empty());
        assert!(fb.is_clear());
    }

    #[test]
    fn drain_consumes_once() {
        let mut fb = SessionFeedback::default();
        fb.record_order(OrderKind::Attack, 1, 9, 0, 0, 2, false);
        fb.record_ping(1, 3, 4);
        assert!(!fb.is_clear());
        assert_eq!(fb.drain_orders().len(), 1);
        assert_eq!(fb.drain_pings().len(), 1);
        assert!(fb.is_clear());
        assert!(fb.drain_orders().is_empty());
        assert!(fb.drain_pings().is_empty());
    }

    #[test]
    fn effect_receipts_map_spy_control_and_factory() {
        use rera21_sim::battle::OrderEffect;
        assert_eq!(
            feedback_for_effect(&OrderEffect::Deploy { unit: 1 }),
            OrderFeedback::Capture
        );
        assert_eq!(
            feedback_for_effect(&OrderEffect::Board {
                unit: 1,
                carrier: 2
            }),
            OrderFeedback::Enter
        );
        assert_eq!(
            feedback_for_effect(&OrderEffect::SetPrimary { building: 3 }),
            OrderFeedback::Capture
        );
        assert_eq!(feedback_for_spy(), OrderFeedback::Capture);
        assert_eq!(feedback_for_control(), OrderFeedback::SpecialAttack);
    }
}
