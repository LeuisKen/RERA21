//! The device consumes interleaved PCM from a single producer. No allocation,
//! file I/O, event polling or locks on the driver thread.
use super::{
    Command,
    clock::{EffectClock, SampleClock},
    mix::Mixer,
};
#[cfg(not(target_os = "android"))]
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use std::{
    fs::File,
    io::{BufWriter, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU32, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[cfg(target_os = "android")]
mod android;

const MIX_FRAMES: usize = 256;

#[derive(Clone, Copy)]
struct BufferPlan {
    target: usize,
    limit: usize,
    burst: usize,
}

impl BufferPlan {
    #[cfg(not(target_os = "android"))]
    fn fixed(size: usize) -> Self {
        let target = (size * 2).max(2 * MIX_FRAMES);
        Self {
            target,
            limit: target,
            burst: size,
        }
    }

    // A driver may drain its whole device buffer in back-to-back callbacks.
    // Reserve one mix block for scheduling jitter and let deep routes grow.
    #[cfg(any(target_os = "android", test))]
    fn negotiated(burst: usize, size: usize, capacity: usize) -> Self {
        let target = size.max(2 * burst).max(2 * MIX_FRAMES) + MIX_FRAMES;
        Self {
            target,
            limit: target.max(capacity + MIX_FRAMES) + burst,
            burst,
        }
    }

    fn recover(&mut self, missing: usize) {
        self.target = self
            .target
            .saturating_add(missing.max(self.burst))
            .min(self.limit);
    }
}

struct Ring {
    #[cfg(any(target_os = "android", target_os = "ios", test))]
    playing: std::sync::atomic::AtomicBool,
    data: Box<[AtomicU32]>,
    produced: AtomicUsize,
    consumed: AtomicUsize,
    underruns: AtomicUsize,
    missing: AtomicUsize,
}
impl Ring {
    fn new(size: usize) -> Self {
        Self {
            #[cfg(any(target_os = "android", target_os = "ios", test))]
            playing: std::sync::atomic::AtomicBool::new(cfg!(target_os = "ios")),
            data: (0..size.next_power_of_two())
                .map(|_| AtomicU32::new(0))
                .collect(),
            produced: AtomicUsize::new(0),
            consumed: AtomicUsize::new(0),
            underruns: AtomicUsize::new(0),
            missing: AtomicUsize::new(0),
        }
    }
    #[cfg(any(target_os = "android", target_os = "ios", test))]
    fn read_mobile<T: SizedSample + FromSample<f32>>(
        &self,
        samples: &mut [T],
        channels: usize,
        resumed: bool,
    ) {
        // A pause is asynchronous. Silence any callbacks still in flight
        // without consuming the music/movie timeline or counting underruns.
        if resumed && self.playing.load(Ordering::Acquire) {
            self.read(samples, channels);
        } else {
            samples.fill(T::EQUILIBRIUM);
        }
    }
    fn queued(&self) -> usize {
        self.produced
            .load(Ordering::Relaxed)
            .wrapping_sub(self.consumed.load(Ordering::Acquire))
    }
    fn push(&self, frames: &[[f32; 2]]) {
        let start = self.produced.load(Ordering::Relaxed);
        debug_assert!(self.queued() + frames.len() <= self.data.len());
        for (i, pair) in frames.iter().enumerate() {
            let lo = (pair[0] * 32767.) as i16 as u16;
            let hi = (pair[1] * 32767.) as i16 as u16;
            self.data[start.wrapping_add(i) & (self.data.len() - 1)]
                .store(u32::from(lo) | (u32::from(hi) << 16), Ordering::Relaxed);
        }
        self.produced
            .store(start.wrapping_add(frames.len()), Ordering::Release);
    }
    fn read<T: SizedSample + FromSample<f32>>(&self, data: &mut [T], channels: usize) {
        let mut at = self.consumed.load(Ordering::Relaxed);
        let end = self.produced.load(Ordering::Acquire);
        let available = end.wrapping_sub(at);
        let frames = data.len() / channels;
        for out in data.chunks_exact_mut(channels) {
            if at == end {
                out.fill(T::EQUILIBRIUM);
                continue;
            }
            let bits = self.data[at & (self.data.len() - 1)].load(Ordering::Relaxed);
            let l = bits as i16 as f32 / 32768.;
            let r = (bits >> 16) as i16 as f32 / 32768.;
            if channels == 1 {
                out[0] = T::from_sample((l + r) * 0.5);
            } else {
                out[0] = T::from_sample(l);
                out[1] = T::from_sample(r);
                out[2..].fill(T::EQUILIBRIUM);
            }
            at = at.wrapping_add(1);
        }
        self.consumed.store(at, Ordering::Release);
        if frames > available {
            self.missing
                .fetch_add(frames - available, Ordering::Relaxed);
            self.underruns.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[cfg(not(target_os = "android"))]
fn stream<T: SizedSample + FromSample<f32>>(
    dev: &cpal::Device,
    config: &cpal::StreamConfig,
    ring: Arc<Ring>,
) -> Result<cpal::Stream, String> {
    let ch = usize::from(config.channels);
    dev.build_output_stream(
        config,
        move |data: &mut [T], _| {
            #[cfg(target_os = "ios")]
            ring.read_mobile(data, ch, true);
            #[cfg(not(target_os = "ios"))]
            ring.read(data, ch);
        },
        |e| eprintln!("Audio stream: {e}"),
        None,
    )
    .map_err(|e| e.to_string())
}
pub(super) struct Device {
    #[cfg(not(target_os = "android"))]
    stream: cpal::Stream,
    #[cfg(target_os = "android")]
    stream: ndk::audio::AudioStream,
    ring: Arc<Ring>,
    pub rate: u32,
    plan: BufferPlan,
}
#[cfg(not(target_os = "android"))]
impl Device {
    fn play(&self) -> Result<(), cpal::PlayStreamError> {
        self.stream.play()
    }

    pub fn open() -> Result<Self, String> {
        let dev = cpal::default_host()
            .default_output_device()
            .ok_or("No audio output")?;
        let info = dev.default_output_config().map_err(|e| e.to_string())?;
        let rate = info.sample_rate();
        let mut config = info.config();
        let size = match *info.buffer_size() {
            cpal::SupportedBufferSize::Range { min, max } => {
                let size = (MIX_FRAMES as u32).clamp(min, max);
                config.buffer_size = cpal::BufferSize::Fixed(size);
                size as usize
            }
            _ => 1024,
        };
        let plan = BufferPlan::fixed(size);
        let ring = Arc::new(Ring::new(plan.limit + MIX_FRAMES));
        let stream = match info.sample_format() {
            cpal::SampleFormat::F32 => stream::<f32>(&dev, &config, ring.clone()),
            cpal::SampleFormat::F64 => stream::<f64>(&dev, &config, ring.clone()),
            cpal::SampleFormat::I16 => stream::<i16>(&dev, &config, ring.clone()),
            cpal::SampleFormat::I32 => stream::<i32>(&dev, &config, ring.clone()),
            cpal::SampleFormat::U16 => stream::<u16>(&dev, &config, ring.clone()),
            other => Err(format!("Unsupported device format {other:?}")),
        }?;
        Ok(Self {
            stream,
            rate,
            ring,
            plan,
        })
    }
}
struct Capture {
    mixer: Box<Mixer>,
    rx: Receiver<Command>,
    file: BufWriter<File>,
    samples: SampleClock,
}
impl Capture {
    fn open(mut mixer: Mixer, rx: Receiver<Command>, dir: &Path) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let file = BufWriter::new(File::create_new(dir.join("mix.s16le"))?);
        mixer.log = Some(BufWriter::new(File::create_new(dir.join("events.tsv"))?));
        Ok(Self {
            mixer: Box::new(mixer),
            rx,
            file,
            samples: SampleClock::default(),
        })
    }
    fn step(&mut self, dt: f64) {
        for cmd in self.rx.try_iter() {
            self.mixer.handle(cmd);
        }
        let mut todo = self.samples.frames(dt, self.mixer.rate);
        let mut block = [[0.; 2]; 512];
        let mut bytes = [0; 2048];
        while todo > 0 {
            let n = todo.min(block.len());
            self.mixer.mix(&mut block[..n]);
            for (p, pair) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(&block[..n]) {
                p[..2].copy_from_slice(&((pair[0] * 32767.) as i16).to_le_bytes());
                p[2..].copy_from_slice(&((pair[1] * 32767.) as i16).to_le_bytes());
            }
            if let Err(e) = self.file.write_all(&bytes[..4 * n]) {
                eprintln!("Audio capture: {e}");
                break;
            }
            todo -= n;
        }
    }
}

pub(super) struct Output {
    effects: EffectClock,
    pub tx: Sender<Command>,
    capture: Option<Capture>,
    _device: Option<Device>,
    worker: Option<JoinHandle<()>>,
}
impl Output {
    pub fn new(mixer: Mixer, device: Option<Device>, path: Option<&Path>) -> Self {
        let (tx, rx) = mpsc::channel();
        if let Some(dir) = path {
            let capture = Capture::open(mixer, rx, dir)
                .map_err(|e| eprintln!("Audio capture: {e}"))
                .ok();
            return Self {
                effects: EffectClock::default(),
                tx,
                capture,
                _device: None,
                worker: None,
            };
        }
        let sink = device.as_ref().map(|d| (d.ring.clone(), d.plan));
        #[cfg(target_os = "android")]
        let mut mixer = mixer;
        #[cfg(target_os = "android")]
        if let Some((ring, plan)) = &sink {
            // Prime the stream before start. Initial callbacks may run before
            // the mixer thread is scheduled, even on a low-latency route.
            let mut block = [[0.; 2]; MIX_FRAMES];
            while ring.queued() < plan.target {
                mixer.mix(&mut block);
                ring.push(&block);
            }
        }
        let builder = thread::Builder::new().name("audio-mix".into());
        #[cfg(any(target_os = "ios", target_os = "android"))]
        let builder = builder.stack_size(8 * 1024 * 1024);
        let worker = builder
            .spawn(move || pump(mixer, rx, sink))
            .map_err(|e| eprintln!("Audio worker: {e}"))
            .ok();
        #[cfg(not(target_os = "android"))]
        if let Some(d) = &device
            && let Err(e) = d.play()
        {
            eprintln!("Audio output: {e}");
        }
        Self {
            effects: EffectClock::default(),
            tx,
            capture: None,
            _device: device,
            worker,
        }
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    pub(super) fn set_active(&self, active: bool) {
        let Some(device) = &self._device else { return };
        let playing = &device.ring.playing;
        if playing.load(Ordering::Relaxed) == active {
            return;
        }
        playing.store(active, Ordering::Release);
        if active {
            let _ = self.tx.send(Command::WakeOutput);
            #[cfg(target_os = "android")]
            let result = device.stream.request_start();
            #[cfg(target_os = "ios")]
            let result = device.stream.play();
            if let Err(err) = result {
                // A rapid return may arrive while the pause is still pending.
                // Leave the stream eligible for the next foreground event.
                playing.store(false, Ordering::Release);
                eprintln!("Audio resume: {err}");
            }
        } else {
            #[cfg(target_os = "android")]
            let result = device.stream.request_pause();
            #[cfg(target_os = "ios")]
            let result = device.stream.pause();
            if let Err(err) = result {
                eprintln!("Audio pause: {err}");
            }
        }
    }
    pub fn advance(&mut self, dt: f64) {
        if self.effects.due(dt) {
            let _ = self.tx.send(Command::ServiceEffects);
        }
        if let Some(s) = &mut self.capture {
            s.step(dt);
        }
    }
}
impl Drop for Output {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Quit);
        if let Some(t) = self.worker.take() {
            let _ = t.join();
        }
    }
}

fn pump(mut mixer: Mixer, rx: Receiver<Command>, mut sink: Option<(Arc<Ring>, BufferPlan)>) {
    let mut buf = [[0.; 2]; MIX_FRAMES];
    let mut deadline = Instant::now();
    let mut last_missing = 0;
    let period = Duration::from_secs_f64(buf.len() as f64 / f64::from(mixer.rate));
    loop {
        #[cfg(any(target_os = "android", target_os = "ios"))]
        if let Some((ring, _)) = &sink
            && !ring.playing.load(Ordering::Acquire)
        {
            // No timer polling in the background. Resume and Quit both
            // arrive on this channel, so a wake cannot be lost.
            match rx.recv() {
                Ok(Command::Quit) | Err(_) => return,
                Ok(cmd) => mixer.handle(cmd),
            }
            continue;
        }
        for cmd in rx.try_iter() {
            if matches!(cmd, Command::Quit) {
                return;
            }
            mixer.handle(cmd);
            // Refill between commands if a large event burst is still queued.
            #[cfg(target_os = "android")]
            if let Some((ring, plan)) = &sink
                && ring.queued() < plan.target.saturating_sub(MIX_FRAMES)
            {
                break;
            }
        }
        let wait = if let Some((ring, plan)) = &mut sink {
            if plan.target < plan.limit {
                let missing = ring.missing.load(Ordering::Relaxed);
                if missing != last_missing {
                    plan.recover(missing.wrapping_sub(last_missing));
                    last_missing = missing;
                }
            }
            if ring.queued() < plan.target {
                mixer.mix(&mut buf);
                ring.push(&buf);
                continue;
            }
            period / 2
        } else {
            // Silent device advances mixer time independently of render cadence.
            let now = Instant::now();
            if now >= deadline {
                mixer.mix(&mut buf);
                deadline += period;
                if now > deadline + period {
                    deadline = now + period;
                }
            }
            deadline.saturating_duration_since(now)
        };
        match rx.recv_timeout(wait) {
            Ok(Command::Quit) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
            Ok(cmd) => mixer.handle(cmd),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mobile_pause_preserves_buffer_and_does_not_count_silence_as_starvation() {
        let ring = Ring::new(8);
        ring.push(&[[0.25, -0.25], [0.5, -0.5]]);
        for (playing, resumed) in [(false, true), (true, false), (false, false), (false, true)] {
            ring.playing.store(playing, Ordering::Release);
            let mut samples = [1f32; 12];
            ring.read_mobile(&mut samples, 2, resumed);
            assert_eq!(samples, [0.; 12]);
            assert_eq!(ring.queued(), 2);
        }
        ring.playing.store(true, Ordering::Release);
        let mut samples = [0f32; 4];
        ring.read_mobile(&mut samples, 2, true);
        assert!(samples[0] > 0.24 && samples[1] < -0.24);
        assert!(samples[2] > 0.49 && samples[3] < -0.49);
        assert_eq!(ring.queued(), 0);
        assert_eq!(ring.missing.load(Ordering::Relaxed), 0);
        assert_eq!(ring.underruns.load(Ordering::Relaxed), 0);
    }
    #[test]
    fn effect_service_is_quantized_to_polls_without_catch_up() {
        let mut clock = EffectClock::default();
        assert!(clock.due(0.));
        assert!(!clock.due(33.6));
        assert!(clock.due(0.5));
        assert!(clock.due(1000.));
        assert!(!clock.due(0.));
        assert!(!clock.due(16.));
        assert!(!clock.due(16.));
        assert!(clock.due(16.));
    }

    #[cfg(not(target_os = "android"))]
    #[test]
    fn fixed_output_keeps_the_requested_latency() {
        let mut plan = BufferPlan::fixed(256);
        plan.recover(4096);
        assert_eq!(plan.target, 512);
    }

    #[test]
    fn output_covers_native_bursts_and_batched_callbacks() {
        // A mixer refill is only possible between batches. Within a batch the
        // device may request a single buffer or split it into many callbacks.
        for (burst, size, capacity, chunk) in [
            (192, 384, 1536, 192),
            (240, 480, 960, 240),
            (1764, 7072, 7072, 256),
            (1920, 7680, 7680, 1920),
        ] {
            let plan = BufferPlan::negotiated(burst, size, capacity);
            let q = Ring::new(plan.limit + MIX_FRAMES);
            let mut out = vec![0f32; size * 2];
            let mut generated = 0;
            let mut played = 0;
            for batch in [size, burst, size / 2, size].into_iter().cycle().take(24) {
                while q.queued() < plan.target {
                    let block = std::array::from_fn::<_, MIX_FRAMES, _>(|i| {
                        let sample = ((generated + i) % 127 + 1) as f32 / 128.;
                        [sample, -sample]
                    });
                    q.push(&block);
                    generated += MIX_FRAMES;
                }
                for data in out[..batch * 2].chunks_mut(chunk * 2) {
                    q.read(data, 2);
                    for &[left, right] in data.as_chunks::<2>().0 {
                        let expected = (played % 127 + 1) as f32 / 128.;
                        assert!((left - expected).abs() < 0.0001);
                        assert_eq!(right, -left);
                        played += 1;
                    }
                }
            }
            assert_eq!(q.underruns.load(Ordering::Relaxed), 0);
            assert_eq!(generated - played, q.queued());
        }
    }

    #[test]
    fn larger_requests_grow_the_reserve_without_exceeding_capacity() {
        let mut plan = BufferPlan::negotiated(192, 384, 1536);
        let q = Ring::new(plan.limit + MIX_FRAMES);
        assert!(plan.target < 1536);
        let mut out = [0f32; 1536 * 2];
        for attempt in 0..2 {
            while q.queued() < plan.target {
                q.push(&[[0.25, 0.5]; MIX_FRAMES]);
            }
            q.read(&mut out, 2);
            let missing = q.missing.swap(0, Ordering::Relaxed);
            if attempt == 0 {
                assert_eq!(missing, 1536 - plan.target);
                plan.recover(missing);
            } else {
                assert_eq!(missing, 0);
                assert!(out.iter().all(|v| *v > 0.));
            }
        }
        plan.recover(100_000);
        assert_eq!(plan.target, plan.limit);
        assert!(plan.target + MIX_FRAMES <= q.data.len());
    }

    #[test]
    fn device_boundary_reads_stereo_wraps_and_silences_underruns() {
        let q = Ring::new(4);
        for n in 1..=100 {
            q.push(&[[0.25, -0.5]; 3]);
            let mut out = [1f32; 8];
            q.read(&mut out, 2);
            assert!(out[0] > 0.24 && out[5] < -0.49);
            assert_eq!(&out[6..], &[0., 0.]);
            assert_eq!(q.queued(), 0);
            assert_eq!(q.underruns.load(Ordering::Relaxed), n);
        }
    }
}
