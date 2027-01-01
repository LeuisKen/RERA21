/// One presentation poll per frame. Keep the millisecond clock's fractional
/// part across polls, but never replay missed polls after a stalled frame.
#[derive(Default)]
pub(super) struct EffectClock {
    fraction_ms: f64,
    elapsed_ms: u32,
    started: bool,
}

impl EffectClock {
    pub fn due(&mut self, dt: f64) -> bool {
        let ms = self.fraction_ms + dt.max(0.);
        self.fraction_ms = ms.fract();
        self.elapsed_ms = self.elapsed_ms.saturating_add(ms as u32);
        if self.started && self.elapsed_ms <= 1000 / 30 {
            return false;
        }
        self.started = true;
        self.elapsed_ms = 0;
        true
    }
}

/// Both offline capture and the browser render the mix on presentation
/// polls. Keep sub-frame remainders so short polls don't lose PCM samples.
#[derive(Default)]
pub(super) struct SampleClock {
    fraction: f64,
}

impl SampleClock {
    pub fn frames(&mut self, ms: f64, rate: u32) -> usize {
        self.fraction += ms.max(0.) * f64::from(rate) / 1000.;
        let count = self.fraction as usize;
        self.fraction -= count as f64;
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_polls_keep_fractional_samples() {
        let mut clock = SampleClock::default();
        let samples = (0..1000).map(|_| clock.frames(1., 44_100)).sum::<usize>();
        assert_eq!(samples, 44_100);
        assert_eq!(clock.frames(-10., 44_100), 0);
    }
}
