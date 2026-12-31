//! Common, bounded Bink 1 playback for desktop streams and in-memory web assets.
use std::io::{Cursor, Read};

mod resample;
pub use bik::Decoder;
pub use resample::Resampler;
use serde_json::{Value, json};

/// Read the packet index once, before allocating pictures or opening a sound bus.
/// The caller supplies a reader limited to a single file or archive entry.
pub fn open<R: Read>(mut source: R, len: u64, audio: bool) -> Result<Decoder<R>, String> {
    let index = bik::Index::read(&mut source).map_err(|e| e.to_string())?;
    if u64::from(index.byte_len()) != len {
        return Err("BIK length does not match the asset".into());
    }
    let info = index.info();
    if info.width > 1920 || info.height > 1080 {
        return Err(format!(
            "unsupported BIK size {}x{}",
            info.width, info.height
        ));
    }
    // Bound the time and resampled audio carried by a single presentation.
    if info.fps_num < info.fps_den || info.fps_num > info.fps_den.saturating_mul(240) {
        return Err("unsupported BIK frame rate".into());
    }
    let track = (audio && !info.tracks.is_empty()).then_some(0);
    let mut movie = Decoder::from_index(source, index, track).map_err(|e| e.to_string())?;
    movie.sync_audio().map_err(|e| e.to_string())?;
    Ok(movie)
}

/// Keep ownership of the ABI input, with byte zero at the start of the BIK.
pub(super) struct Body {
    pub bytes: Vec<u8>,
    pub start: usize,
}

impl AsRef<[u8]> for Body {
    fn as_ref(&self) -> &[u8] {
        &self.bytes[self.start..]
    }
}

#[derive(Default)]
pub(super) struct Player(Option<Box<Playback>>);

struct Playback {
    decoder: Decoder<Cursor<Body>>,
    output: Option<Resampler>,
}

impl Player {
    pub fn start(&mut self, cmd: &Value, body: Body) -> Result<Value, String> {
        self.0 = None;
        let len = body.as_ref().len();
        if len > super::MAX_MOVIE_BYTES {
            return Err("movie too large".into());
        }
        let audio = match cmd.get("audio") {
            None => true,
            Some(v) => v.as_bool().ok_or("invalid audio option")?,
        };
        let movie = open(Cursor::new(body), len as u64, audio)?;
        let info = movie.info();
        let meta = json!({
            "width": info.width, "height": info.height, "frames": info.frames,
            "fpsNum": info.fps_num, "fpsDen": info.fps_den,
            "channels": movie.track().map_or(0, |t| t.channels),
            "sampleRate": movie.track().map_or(0, |t| t.rate),
        });
        self.0 = Some(Box::new(Playback {
            decoder: movie,
            output: None,
        }));
        Ok(meta)
    }

    pub fn seek(&mut self, frame: usize) -> Result<(), String> {
        let player = self.0.as_mut().ok_or("no movie open")?;
        player
            .decoder
            .seek_frame(frame)
            .map_err(|e| e.to_string())?;
        player.output = None;
        Ok(())
    }

    /// Write into the caller's reusable output. The WebAssembly ABI prefixes
    /// its header here so the full RGBA picture never needs a second copy.
    pub fn next(
        &mut self,
        cmd: &Value,
        out: &mut Vec<u8>,
        header: impl FnOnce(&Value, &mut Vec<u8>),
    ) -> Result<Value, String> {
        let Playback { decoder, output } = &mut **self.0.as_mut().ok_or("no movie open")?;
        // Browser audio buffers must already match the device clock. Converting
        // each buffer independently in the host loses history at every seam.
        if let (Some(rate), Some(track)) = (cmd.get("outputRate"), decoder.track()) {
            let hz = rate
                .as_u64()
                .filter(|n| (8000..=384000).contains(n))
                .ok_or("invalid audio output rate")? as u32;
            if output.as_ref().is_none_or(|r| r.output_rate() != hz) {
                *output = Some(Resampler::new(track.rate, usize::from(track.channels), hz));
            }
        } else {
            *output = None;
        }
        let Some(frame) = decoder.next_frame().map_err(|e| e.to_string())? else {
            let meta = json!({"done": true});
            header(&meta, out);
            return Ok(meta);
        };
        let len = frame.info.width * frame.info.height * 4;
        let pcm = frame.timed_pcm.unwrap_or_default();
        let stereo;
        let pcm = if let Some(converter) = output {
            stereo = converter.convert(pcm);
            stereo.as_flattened()
        } else {
            pcm
        };
        let meta = json!({"index":frame.index,"rgbaBytes":len});
        header(&meta, out);
        let start = out.len();
        out.reserve(len + pcm.len() * 2);
        out.resize(start + len, 0);
        frame.rgba(&mut out[start..]).map_err(|e| e.to_string())?;
        out.extend(pcm.iter().flat_map(|s| s.to_le_bytes()));
        Ok(meta)
    }
}

#[cfg(test)]
mod tests {
    use crate::Media;
    use serde_json::json;

    #[test]
    fn movie_pack_order_protects_shared_filenames_in_a_mixed_installation() {
        let mut media = Media::default();
        let mut order = |profile| {
            let cmd = json!({"op":"bikSources", "profile":profile,
                "names":["movies02.mix", "language.mix", "langMD.MIX", "movies01.mix",
                         "movmd03.mix", "expandmd01.mix", "note.txt"]});
            media
                .run(&cmd, &[])
                .map(|(meta, _)| meta["sources"].clone())
        };
        assert_eq!(order("ra2").unwrap(), json!([1, 3, 0]));
        assert_eq!(order("yuri").unwrap(), json!([5, 2, 1, 4, 3, 0]));
        assert!(order("other").is_err());
    }

    // A single 8x8 white keyframe with 22,050 Hz mono audio at 30 fps.
    // One transform yields 960 samples, of which only 735 are due on this frame.
    fn sample() -> Vec<u8> {
        let mut bytes = b"BIKi".to_vec();
        let header: [u32; 16] = [
            188,
            1,
            132,
            1,
            8,
            8,
            30,
            1,
            0,
            1, // Header, one track
            1920,
            22050,
            7, // Maximum decoded bytes, mono RDFT, track ID
            64 | 1,
            196, // Keyframe offset and end
            40,  // Compressed audio packet length
        ];
        bytes.extend(header.into_iter().flat_map(u32::to_le_bytes));
        bytes.extend(1920u32.to_le_bytes());
        let mut sound = [0u8; 36];
        // Negative DC, zero band gains and two 512-bin runs with no AC values.
        sound[0] = 16;
        sound[3] = 0b0001_1000;
        sound[30..32].copy_from_slice(&[31 << 2, 31 << 3]);
        bytes.extend(sound);
        bytes.extend(32u32.to_le_bytes());
        for value in [235u8, 128, 128] {
            // Single fill block per plane, default alphabets, high nibble first.
            let mut plane = [0u8; 28];
            plane[11] = 1 << 4;
            plane[12] = 1 << 6;
            plane[13] = 3;
            plane[14] = 1 << 4;
            plane[15] = 1 << 6 | (value >> 4) << 7;
            plane[16] = (value >> 5) | (value & 15) << 3;
            bytes.extend(plane);
        }
        bytes
    }

    #[test]
    fn movie_commands_deliver_rgba_then_timed_pcm_and_rewind_after_eof() {
        let mut media = Media::default();
        let next = json!({"op": "bikNext"});
        let rewind = json!({"op": "bikSeek", "frame": 0});
        assert!(media.run(&next, &[]).is_err());
        assert!(media.run(&rewind, &[]).is_err());
        let (meta, body) = media.run(&json!({"op": "bikOpen"}), &sample()).unwrap();
        assert!(body.is_empty());
        assert_eq!(
            meta,
            json!({"width": 8, "height": 8, "frames": 1, "fpsNum": 30, "fpsDen": 1,
                   "sampleRate": 22050, "channels": 1})
        );
        let first = media.run(&next, &[]).unwrap();
        assert_eq!(first.0, json!({"index": 0, "rgbaBytes": 256}));
        let (rgba, pcm) = first.1.split_at(256);
        assert_eq!(rgba, [255; 256]);
        assert_eq!(pcm, (-1024i16).to_le_bytes().repeat(735));
        assert_eq!(
            media.run(&next, &[]).unwrap(),
            (json!({"done": true}), vec![])
        );
        for frame in [json!(-1), json!(1), json!("0")] {
            assert!(
                media
                    .run(&json!({"op": "bikSeek", "frame": frame}), &[])
                    .is_err()
            );
        }
        media.run(&rewind, &[]).unwrap();
        assert_eq!(media.run(&next, &[]).unwrap(), first);
        media.run(&json!({"op": "bikClose"}), &[]).unwrap();
        assert!(media.run(&next, &[]).is_err());
    }

    #[test]
    fn device_output_is_stereo_and_preserves_the_picture_duration() {
        let mut media = Media::default();
        media.run(&json!({"op":"bikOpen"}), &sample()).unwrap();
        let next = json!({"op":"bikNext", "outputRate":48000});
        assert!(
            media
                .run(&json!({"op":"bikNext","outputRate":0}), &[])
                .is_err()
        );
        let first = media.run(&next, &[]).unwrap();
        assert_eq!(first.1[256..], (-724i16).to_le_bytes().repeat(1600 * 2));
        media.run(&json!({"op":"bikSeek","frame":0}), &[]).unwrap();
        assert_eq!(media.run(&next, &[]).unwrap(), first);
    }

    #[test]
    fn muted_movie_has_no_pcm_and_reset_releases_the_reader() {
        let mut media = Media::default();
        let cmd = json!({"op": "bikOpen", "audio": false});
        let (meta, _) = media.run(&cmd, &sample()).unwrap();
        assert_eq!(meta["sampleRate"], 0);
        assert_eq!(meta["channels"], 0);
        let next = json!({"op": "bikNext"});
        assert_eq!(media.run(&next, &[]).unwrap().1, [255; 256]);
        media.run(&cmd, &sample()).unwrap();
        media.run(&json!({"op": "reset"}), &[]).unwrap();
        assert!(media.run(&next, &[]).is_err());
    }

    #[test]
    fn invalid_movie_open_cannot_leave_an_old_session_playing() {
        let mut media = Media::default();
        let open = json!({"op": "bikOpen"});
        let valid = sample();
        let mut extra = valid.clone();
        extra.push(0);
        for bytes in [&valid[..43], &valid[..valid.len() - 1], &extra[..]] {
            media.run(&open, &valid).unwrap();
            assert!(media.run(&open, bytes).is_err());
            assert!(media.run(&json!({"op": "bikNext"}), &[]).is_err());
        }
        for (offset, value) in [(20, 1921u32), (24, 1081), (28, 241), (32, 31), (32, 0)] {
            let mut bytes = valid.clone();
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert!(media.run(&open, &bytes).is_err(), "{offset}={value}");
        }
        assert!(
            media
                .run(&json!({"op": "bikOpen", "audio": 1}), &valid)
                .is_err()
        );
    }

    #[test]
    fn corrupt_picture_is_an_error_not_eof_and_can_be_replaced() {
        let mut media = Media::default();
        let open = json!({"op": "bikOpen"});
        let next = json!({"op": "bikNext"});
        let mut corrupt = sample();
        corrupt[112..].fill(0xff);
        media.run(&open, &corrupt).unwrap();
        assert!(media.run(&next, &[]).is_err());
        media.run(&open, &sample()).unwrap();
        assert_eq!(media.run(&next, &[]).unwrap().0["index"], 0);
    }
}
