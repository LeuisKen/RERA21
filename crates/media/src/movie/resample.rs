//! Movie PCM arrives in picture-sized chunks. Keep filter history and the
//! integer sample clock across pictures so their boundaries are inaudible.

use std::f32::consts::FRAC_1_SQRT_2;
use std::f64::consts::PI;

const TAPS: usize = 48;
const PHASES: usize = 512;

pub struct Resampler {
    source: u64,
    target: u64,
    channels: usize,
    remainder: u64,
    kernels: Vec<[f32; TAPS]>,
    // Mirroring the ring allows one contiguous convolution at every phase.
    history: [[f32; 2]; TAPS * 2],
    cursor: usize,
}

impl Resampler {
    pub fn new(source_rate: u32, channels: usize, target_rate: u32) -> Self {
        assert!(source_rate > 0 && target_rate > 0 && matches!(channels, 1 | 2));
        let kernels = if source_rate == target_rate {
            Vec::new()
        } else {
            // Use the exact output phases for common ratios (e.g. 160/147).
            // Bound the table for device clocks with large coprime ratios.
            let (mut a, mut b) = (source_rate, target_rate);
            while b != 0 {
                (a, b) = (b, a % b);
            }
            let phases = ((target_rate / a) as usize).min(PHASES);
            let cutoff = (f64::from(target_rate) / f64::from(source_rate)).min(1.) * 0.95;
            (0..phases)
                .map(|i| kernel(i as f64 / phases as f64, cutoff))
                .collect()
        };
        Self {
            source: source_rate.into(),
            target: target_rate.into(),
            channels,
            remainder: 0,
            kernels,
            history: [[0.; 2]; TAPS * 2],
            cursor: TAPS,
        }
    }

    pub(super) fn output_rate(&self) -> u32 {
        self.target as u32
    }

    pub fn convert(&mut self, pcm: &[i16]) -> Vec<[i16; 2]> {
        debug_assert!(pcm.len().is_multiple_of(self.channels));
        let input = pcm.chunks_exact(self.channels);
        if self.source == self.target {
            return input
                .map(|s| match s {
                    [mono] => [(f32::from(*mono) * FRAC_1_SQRT_2).round() as i16; 2],
                    _ => [s[0], s[1]],
                })
                .collect();
        }
        let count = (input.len() as u64 * self.target + self.remainder) / self.source;
        let mut output = Vec::with_capacity(count as usize);
        for s in input {
            // Split a centre channel at constant power across the stereo bus.
            let pair = match s {
                [mono] => [f32::from(*mono) * FRAC_1_SQRT_2; 2],
                _ => [f32::from(s[0]), f32::from(s[1])],
            };
            if self.cursor == TAPS {
                self.history.fill(pair);
            }
            self.cursor = if self.cursor == 0 {
                TAPS - 1
            } else {
                self.cursor - 1
            };
            self.history[self.cursor] = pair;
            self.history[self.cursor + TAPS] = pair;
            self.remainder += self.target;
            while self.remainder >= self.source {
                self.remainder -= self.source;
                let phase = self.remainder * self.kernels.len() as u64 / self.target;
                let mut left = 0.;
                let mut right = 0.;
                for (sample, weight) in self.history[self.cursor..]
                    .iter()
                    .zip(&self.kernels[phase as usize])
                {
                    left += sample[0] * weight;
                    right += sample[1] * weight;
                }
                output.push([left.round() as i16, right.round() as i16]);
            }
        }
        output
    }
}

// Causal Blackman-windowed sinc, delayed by 23 input samples (about 1 ms
// at 22.05 kHz). Normalize each phase separately to preserve constant levels.
fn kernel(phase: f64, cutoff: f64) -> [f32; TAPS] {
    let half = TAPS as f64 / 2.;
    let weights: [f64; TAPS] = std::array::from_fn(|i| {
        let x = i as f64 - (half - 1. + phase);
        let w = PI * x / half;
        let window = 0.42 + 0.5 * w.cos() + 0.08 * (2. * w).cos();
        let sinc = if x == 0. {
            cutoff
        } else {
            (PI * x * cutoff).sin() / (PI * x)
        };
        window * sinc
    });
    let sum = weights.iter().sum::<f64>();
    weights.map(|w| (w / sum) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_rate_is_exact_and_mono_reaches_both_channels() {
        let input = [i16::MIN, i16::MAX, -1, 0];
        assert_eq!(
            Resampler::new(44100, 2, 44100).convert(&input),
            [[i16::MIN, i16::MAX], [-1, 0]]
        );
        for hz in [22050, 44100, 48000, 96000] {
            let converted = Resampler::new(22050, 1, hz).convert(&[12000; 2205]);
            assert_eq!(converted, vec![[8485; 2]; hz as usize / 10]);
        }
    }

    #[test]
    fn chunk_boundaries_preserve_filter_state_and_fractional_sample_counts() {
        let input: Vec<_> = (0..44100)
            .flat_map(|n| [((n * 997) % 32768) as i16, 0])
            .collect();
        for hz in [24000, 48000, 47999] {
            let reference = Resampler::new(44100, 2, hz).convert(&input);
            assert_eq!(reference.len(), hz as usize);
            assert!(reference.iter().all(|s| s[1] == 0));
            let mut split = Resampler::new(44100, 2, hz);
            let mut out = Vec::new();
            for part in input.chunks(254) {
                out.extend(split.convert(part));
                assert!(split.convert(&[]).is_empty());
            }
            assert_eq!(out, reference);
        }
    }

    #[test]
    fn downsampling_suppresses_frequencies_above_device_nyquist() {
        let input = [12000, -12000].repeat(500);
        let out = Resampler::new(44100, 1, 22050).convert(&input);
        assert!(out[TAPS..].iter().all(|s| s[0].unsigned_abs() < 2));
    }
}
