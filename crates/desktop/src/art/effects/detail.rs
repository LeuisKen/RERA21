//! Presentation-only detail selection. Count completed logic steps, including
//! multiple steps per paint. Repeated presentations never count as extra steps.
use super::{Art, Ini};
use std::time::Instant;

#[derive(Default)]
pub(super) struct ParticleDetail {
    minimum: u32,
    buffer: u32,
    reduced: bool,
    window: Option<Window>,
}

struct Window {
    origin: Instant,
    bucket: u128,
    tick: u32,
}

impl ParticleDetail {
    fn read(rules: &Ini, map: &Ini) -> Self {
        let setting = |key: &str, default: u32| {
            [map, rules]
                .into_iter()
                .find_map(|ini| ini.get("AudioVisual", key)?.trim().parse::<u32>().ok())
                .unwrap_or(default)
        };
        Self {
            minimum: setting("DetailMinFrameRateNormal", 15),
            buffer: setting("DetailBufferZoneWidth", 5),
            ..Self::default()
        }
    }

    fn observe(&mut self, tick: u32, now: Instant) {
        let window = self.window.get_or_insert(Window {
            origin: now,
            bucket: 0,
            tick,
        });
        if tick < window.tick || now < window.origin {
            *window = Window {
                origin: now,
                bucket: 0,
                tick,
            };
            self.reduced = false;
            return;
        }
        // The service clock samples every 60 units of 16 ms, without
        // backfilling skipped windows or normalizing the count to one second.
        let bucket = now.duration_since(window.origin).as_millis() / 16;
        if bucket < window.bucket + 60 {
            return;
        }
        let count = tick - window.tick;
        window.tick = tick;
        window.bucket = bucket;
        let threshold = if self.reduced {
            self.minimum.saturating_add(self.buffer)
        } else {
            self.minimum
        };
        self.reduced = count < threshold;
    }

    pub(super) fn admits(&self, damaging: bool) -> bool {
        damaging || !self.reduced
    }
}

impl Art {
    pub(crate) fn configure_particle_detail(&mut self, map: &Ini) {
        self.effects.detail = ParticleDetail::read(&self.rules, map);
    }

    pub(crate) fn observe_logic_rate(&mut self, tick: u32, now: Instant) {
        self.effects.detail.observe(tick, now);
    }

    /// Discard the incomplete wall-clock interval across pause or focus loss.
    /// The last completed sample still governs rendering until a new one exists.
    pub(crate) fn reset_logic_rate_window(&mut self) {
        self.effects.detail.window = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn draw_count_does_not_drive_effect_detail() {
        let mut detail = ParticleDetail::read(&Ini::default(), &Ini::default());
        let start = Instant::now();
        detail.observe(0, start);
        for ms in 1..960 {
            detail.observe(14, start + Duration::from_millis(ms));
        }
        assert!(detail.admits(false));
        detail.observe(14, start + Duration::from_millis(960));
        assert!(!detail.admits(false));
        assert!(detail.admits(true));
        detail.observe(33, start + Duration::from_millis(1920));
        assert!(!detail.admits(false));
        detail.observe(53, start + Duration::from_millis(2880));
        assert!(detail.admits(false));
        detail.observe(68, start + Duration::from_millis(3840));
        assert!(detail.admits(false));
    }

    #[test]
    fn map_overrides_rules_and_resume_discards_the_suspended_interval() {
        let rules =
            Ini::parse(b"[AudioVisual]\nDetailMinFrameRateNormal=3\nDetailBufferZoneWidth=2\n")
                .unwrap();
        let map = Ini::parse(b"[AudioVisual]\nDetailMinFrameRateNormal=5\n").unwrap();
        let mut art = Art::bare_beams_host();
        art.rules = rules;
        art.configure_particle_detail(&map);
        let start = Instant::now();
        art.observe_logic_rate(0, start);
        art.observe_logic_rate(4, start + Duration::from_millis(960));
        assert!(!art.effects.detail.admits(false));
        art.reset_logic_rate_window();
        art.observe_logic_rate(400, start + Duration::from_secs(60));
        assert!(!art.effects.detail.admits(false));
        art.observe_logic_rate(406, start + Duration::from_secs(61));
        assert!(!art.effects.detail.admits(false));
        art.observe_logic_rate(413, start + Duration::from_secs(62));
        assert!(art.effects.detail.admits(false));
    }
}
