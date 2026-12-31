//! The interactive WebAssembly client already runs in a dedicated worker.
//! Pull frames on demand there, without spawning threads or polling a channel.
use super::{Picture, Pictures, TryRecvError};

pub(super) struct Playback {
    pictures: Option<Box<Pictures>>,
    recycled: Option<Vec<u8>>,
    error: Option<String>,
}

impl Playback {
    pub(super) fn new(pictures: Pictures) -> Result<Self, String> {
        Ok(Self {
            pictures: Some(Box::new(pictures)),
            recycled: None,
            error: None,
        })
    }

    pub(super) fn receive(&mut self, _capture: bool) -> Result<Picture, TryRecvError> {
        let pictures = self.pictures.as_mut().ok_or(TryRecvError::Disconnected)?;
        match pictures.next(self.recycled.take()) {
            Ok(Some(frame)) => return Ok(frame),
            Ok(None) => {}
            Err(error) => self.error = Some(error),
        }
        // A lookahead read can discover EOF before the final frame expires.
        self.pictures = None;
        Err(TryRecvError::Disconnected)
    }

    pub(super) fn recycle(&mut self, pixels: Vec<u8>) {
        self.recycled = Some(pixels);
    }

    pub(super) fn finish(self) -> Option<String> {
        self.error
    }
}
