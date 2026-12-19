#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HealthLevel {
    Green,
    Yellow,
    Red,
}

/// Current, committed hit points. Projected incoming changes are excluded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Health {
    pub current: u32,
    pub maximum: u32,
}

impl Health {
    /// Band the committed hit-point ratio against yellow/red thresholds.
    /// Thresholds are basis points of `maximum` (1/10000). Invalid ranges
    /// return `None`. Comparison uses widened cross-multiplication only.
    pub fn level(self, yellow_bp: u16, red_bp: u16) -> Option<HealthLevel> {
        if self.maximum == 0 || yellow_bp > 10_000 || red_bp > yellow_bp {
            return None;
        }
        let current = u64::from(self.current.min(self.maximum));
        let maximum = u64::from(self.maximum);
        let scaled = current * 10_000;
        if scaled > maximum * u64::from(yellow_bp) {
            Some(HealthLevel::Green)
        } else if scaled > maximum * u64::from(red_bp) {
            Some(HealthLevel::Yellow)
        } else {
            Some(HealthLevel::Red)
        }
    }
}
