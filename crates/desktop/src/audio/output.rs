//! The device consumes interleaved PCM from a single producer. No allocation,
//! file I/O, event polling or locks on the driver thread.
use super::{Command, mix::Mixer};
use cpal::{
    FromSample, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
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

struct Ring {
    data: Box<[AtomicU32]>,
    produced: AtomicUsize,
    consumed: AtomicUsize,
    underruns: AtomicUsize,
}
impl Ring {
    fn new(size: usize) -> Self {
        Self {
            data: (0..size.next_power_of_two())
                .map(|_| AtomicU32::new(0))
                .collect(),
            produced: AtomicUsize::new(0),
            consumed: AtomicUsize::new(0),
            underruns: AtomicUsize::new(0),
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
        let mut short = false;
        for out in data.chunks_exact_mut(channels) {
            if at == end {
                short = true;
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
        if short {
            self.underruns.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn stream<T: SizedSample + FromSample<f32>>(
    dev: &cpal::Device,
    config: &cpal::StreamConfig,
    ring: Arc<Ring>,
) -> Result<cpal::Stream, String> {
    let ch = usize::from(config.channels);
    dev.build_output_stream(
        config,
        move |data: &mut [T], _| ring.read(data, ch),
        |e| eprintln!("Audio stream: {e}"),
        None,
    )
    .map_err(|e| e.to_string())
}
pub(super) struct Device {
    stream: cpal::Stream,
    ring: Arc<Ring>,
    pub rate: u32,
    target: usize,
}
impl Device {
    pub fn open() -> Result<Self, String> {
        let dev = cpal::default_host()
            .default_output_device()
            .ok_or("No audio output")?;
        let info = dev.default_output_config().map_err(|e| e.to_string())?;
        let rate = info.sample_rate();
        let mut config = info.config();
        let size = match *info.buffer_size() {
            cpal::SupportedBufferSize::Range { min, max } => {
                let size = 256.clamp(min, max);
                config.buffer_size = cpal::BufferSize::Fixed(size);
                size as usize
            }
            _ => 1024,
        };
        let target = (size * 2).max(512);
        let ring = Arc::new(Ring::new(target + 256));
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
            target,
        })
    }
}
struct Capture {
    mixer: Box<Mixer>,
    rx: Receiver<Command>,
    file: BufWriter<File>,
    remainder: f64,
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
            remainder: 0.,
        })
    }
    fn step(&mut self, dt: f64) {
        for cmd in self.rx.try_iter() {
            self.mixer.handle(cmd);
        }
        self.remainder += dt.max(0.) * f64::from(self.mixer.rate) / 1000.;
        let mut todo = self.remainder as usize;
        self.remainder -= todo as f64;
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

/// One presentation poll per frame. Keep the millisecond clock's fractional
/// part across polls, but never replay missed polls after a stalled frame.
#[derive(Default)]
struct EffectClock {
    fraction_ms: f64,
    elapsed_ms: u32,
    started: bool,
}

impl EffectClock {
    fn due(&mut self, dt: f64) -> bool {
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
        let sink = device.as_ref().map(|d| (d.ring.clone(), d.target));
        let worker = thread::Builder::new()
            .name("audio-mix".into())
            .spawn(move || pump(mixer, rx, sink))
            .map_err(|e| eprintln!("Audio worker: {e}"))
            .ok();
        if let Some(d) = &device
            && let Err(e) = d.stream.play()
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

fn pump(mut mixer: Mixer, rx: Receiver<Command>, sink: Option<(Arc<Ring>, usize)>) {
    let mut buf = [[0.; 2]; 256];
    let mut deadline = Instant::now();
    let period = Duration::from_secs_f64(buf.len() as f64 / f64::from(mixer.rate));
    loop {
        for cmd in rx.try_iter() {
            if matches!(cmd, Command::Quit) {
                return;
            }
            mixer.handle(cmd);
        }
        let wait = if let Some((ring, target)) = &sink {
            if ring.queued() < *target {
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
