//! A bounded decode queue keeps disk reads off the native presentation thread.
use super::{Picture, Pictures, TryRecvError};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};

const FRAME_QUEUE: usize = 3;

pub(super) struct Playback {
    worker: JoinHandle<Result<(), String>>,
    rx: Receiver<Picture>,
    recycle: SyncSender<Vec<u8>>,
}

impl Playback {
    pub(super) fn new(mut pictures: Pictures) -> Result<Self, String> {
        let (tx, rx) = mpsc::sync_channel(FRAME_QUEUE);
        let (recycle, pool) = mpsc::sync_channel(FRAME_QUEUE + 1);
        let builder = thread::Builder::new().name("movie".into());
        #[cfg(any(target_os = "ios", target_os = "android"))]
        let builder = builder.stack_size(8 * 1024 * 1024);
        let worker = builder
            .spawn(move || {
                while let Some(picture) = pictures.next(pool.try_recv().ok())? {
                    if tx.send(picture).is_err() {
                        break;
                    }
                }
                Ok(())
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            worker,
            rx,
            recycle,
        })
    }

    pub(super) fn receive(&mut self, capture: bool) -> Result<Picture, TryRecvError> {
        if !capture {
            return self.rx.try_recv();
        }
        self.rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .map_err(|e| match e {
                mpsc::RecvTimeoutError::Timeout => TryRecvError::Empty,
                mpsc::RecvTimeoutError::Disconnected => TryRecvError::Disconnected,
            })
    }

    pub(super) fn recycle(&mut self, pixels: Vec<u8>) {
        let _ = self.recycle.try_send(pixels);
    }

    // Join only on EOF. Skipping drops the receiver and unblocks the next
    // send without waiting for an in-flight disk read on the UI thread.
    pub(super) fn finish(self) -> Option<String> {
        drop(self.rx);
        self.worker
            .join()
            .unwrap_or_else(|_| Err("movie worker failed".into()))
            .err()
    }
}
