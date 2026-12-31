//! Browser output is driven by the presentation frame. The host consumes
//! the borrowed interleaved stereo slice synchronously.
use super::{
    Command,
    clock::{EffectClock, SampleClock},
    mix::Mixer,
};
use std::sync::mpsc::{self, Receiver, Sender};

pub(super) struct Output {
    effects: EffectClock,
    pub tx: Sender<Command>,
    rx: Receiver<Command>,
    mixer: Box<Mixer>,
    samples: SampleClock,
    frames: Vec<[f32; 2]>,
}

impl Output {
    pub fn new(mixer: Mixer) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            effects: EffectClock::default(),
            tx,
            rx,
            mixer: Box::new(mixer),
            samples: SampleClock::default(),
            frames: Vec::new(),
        }
    }

    pub fn advance(&mut self, dt: f64) {
        for command in self.rx.try_iter() {
            self.mixer.handle(command);
        }
        // Don't play an entire suspended tab's backlog on resume.
        let ms = dt.clamp(0., 250.);
        if self.effects.due(ms) {
            self.mixer.handle(Command::ServiceEffects);
        }
        let rate = self.mixer.rate;
        let count = self.samples.frames(ms, rate);
        if count == 0 {
            return;
        }
        self.frames.resize(count, [0.; 2]);
        // Preserve the desktop mixer's block size, then cross into JS once.
        for block in self.frames.chunks_mut(256) {
            self.mixer.mix(block);
        }
        crate::host_audio(self.frames.as_flattened(), rate);
    }
}
