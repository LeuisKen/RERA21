//! Portable observations for comparing two runs of the same instrumented build.
#![no_std]
#![forbid(unsafe_code)]

/// Wire format v1. Fingerprints are supplied by the producer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    pub tick: u32,
    pub state: u64,
    pub events: u64,
}

impl Frame {
    pub const SIZE: usize = 20;

    pub fn to_bytes(self) -> [u8; Self::SIZE] {
        let mut bytes = [0; Self::SIZE];
        bytes[..4].copy_from_slice(&self.tick.to_le_bytes());
        bytes[4..12].copy_from_slice(&self.state.to_le_bytes());
        bytes[12..].copy_from_slice(&self.events.to_le_bytes());
        bytes
    }

    pub fn from_bytes(bytes: [u8; Self::SIZE]) -> Self {
        Self {
            tick: u32::from_le_bytes(bytes[..4].try_into().unwrap()),
            state: u64::from_le_bytes(bytes[4..12].try_into().unwrap()),
            events: u64::from_le_bytes(bytes[12..].try_into().unwrap()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Difference {
    Empty,
    At {
        index: usize,
        reference: Option<Frame>,
        candidate: Option<Frame>,
    },
}

/// Require nonempty, gapless sequences from tick zero, including equal length.
/// The caller must separately check the planned duration or end condition:
/// identical early termination cannot be inferred from two traces alone.
pub fn compare(reference: &[Frame], candidate: &[Frame]) -> Result<(), Difference> {
    if reference.is_empty() && candidate.is_empty() {
        return Err(Difference::Empty);
    }
    for index in 0..reference.len().max(candidate.len()) {
        let left = reference.get(index).copied();
        let right = candidate.get(index).copied();
        if left != right || left.map(|frame| frame.tick) != u32::try_from(index).ok() {
            return Err(Difference::At {
                index,
                reference: left,
                candidate: right,
            });
        }
    }
    Ok(())
}
