//! Negotiate the output clock and burst size with the active Android route.
use super::{BufferPlan, Device, MIX_FRAMES, Ring};
use ndk::audio::{
    AudioCallbackResult, AudioDirection, AudioError, AudioFormat, AudioPerformanceMode,
    AudioSharingMode, AudioStreamBuilder, AudioUsage,
};
use std::sync::{Arc, OnceLock, atomic::Ordering};

impl Device {
    pub fn open() -> Result<Self, String> {
        Self::open_mode(AudioPerformanceMode::LowLatency)
            .or_else(|_| Self::open_mode(AudioPerformanceMode::None))
    }

    #[allow(unsafe_code)]
    fn open_mode(mode: AudioPerformanceMode) -> Result<Self, String> {
        // AAudio negotiates these sizes at open, before any callbacks run.
        let slot = Arc::new(OnceLock::<Arc<Ring>>::new());
        let reader = slot.clone();
        let stream = AudioStreamBuilder::new()
            .map_err(|e| e.to_string())?
            .direction(AudioDirection::Output)
            .usage(AudioUsage::Game)
            .sharing_mode(AudioSharingMode::Shared)
            .performance_mode(mode)
            .channel_count(2)
            .format(AudioFormat::PCM_Float)
            .data_callback(Box::new(move |_, data, frames| {
                let Some(ring) = reader.get() else {
                    return AudioCallbackResult::Stop;
                };
                if data.is_null() || frames <= 0 {
                    return AudioCallbackResult::Stop;
                }
                // SAFETY: the stream's interleaved stereo float format is
                // verified before start. AAudio lends this buffer exclusively
                // for the duration of this callback.
                let samples = unsafe {
                    std::slice::from_raw_parts_mut(data.cast::<f32>(), frames as usize * 2)
                };
                ring.read(samples, 2);
                AudioCallbackResult::Continue
            }))
            .error_callback(Box::new(|_, error| eprintln!("Audio stream: {error}")))
            .open_stream()
            .map_err(|e| e.to_string())?;
        let rate = stream.sample_rate();
        let burst = stream.frames_per_burst();
        let size = stream.buffer_size_in_frames();
        let capacity = stream.buffer_capacity_in_frames();
        if stream.channel_count() != 2
            || stream.format() != AudioFormat::PCM_Float
            || rate <= 0
            || burst <= 0
            || size <= 0
            || capacity < size
        {
            return Err("Invalid Android output configuration".into());
        }
        let plan = BufferPlan::negotiated(burst as usize, size as usize, capacity as usize);
        let ring = Arc::new(Ring::new(plan.limit + MIX_FRAMES));
        slot.set(ring.clone())
            .map_err(|_| "Output already initialized")?;
        eprintln!(
            "AAudio output: {:?}, {rate} Hz, burst={burst}, size={size}, capacity={capacity}, target={}",
            stream.performance_mode(),
            plan.target
        );
        Ok(Self {
            stream,
            rate: rate as u32,
            ring,
            plan,
        })
    }

    pub(super) fn play(&self) -> Result<(), AudioError> {
        self.stream.request_start()
    }
}

// Keep diagnostics off the real-time thread. The system can report zero
// xruns even when the application ran out of mixed samples.
impl Drop for Device {
    fn drop(&mut self) {
        eprintln!(
            "AAudio output closed: written={} missing={} short_callbacks={} xruns={}",
            self.stream.frames_written(),
            self.ring.missing.load(Ordering::Relaxed),
            self.ring.underruns.load(Ordering::Relaxed),
            self.stream.x_run_count(),
        );
    }
}
