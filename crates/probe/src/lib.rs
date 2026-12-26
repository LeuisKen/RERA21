//! Synthetic bit patterns exercise both halves of each fingerprint without game data.
use rera21_trace::Frame;

pub fn sample(tick: u32) -> Frame {
    let state = (u64::from(tick) << 32) | u64::from(!tick);
    Frame {
        tick,
        state,
        events: state.rotate_left(17),
    }
}

// SAFETY: This cdylib owns the versioned export name. Only scalar values cross
// the boundary and no memory address or mutable state is shared with the host.
#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
#[unsafe(export_name = "rera21_probe_word_v1")]
pub extern "C" fn probe_word(tick: u32, word: u32) -> u32 {
    let bytes = sample(tick).to_bytes();
    let (words, _) = bytes.as_chunks();
    words
        .get(word as usize)
        .map_or(0, |&word| u32::from_le_bytes(word))
}
