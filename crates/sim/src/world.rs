//! World-level diplomacy and shared sight kernels.
//! Seat presence and team ids stay independent — teams live in match settlement / sim diplomacy.

pub mod alliances;
pub mod vision;

pub use alliances::{Alliance, AllianceStatus, AllianceTable, Direction, SIDE_MAX};
pub use vision::{
    IntelShare, VisionLink, VisionParty, VisionShare, link_from_table, reveals_allied_base,
};

/// Combined relation board: alliance edges + live-sight / intel matrices.
/// Match settlement owns seat / team / defeat; this board only answers share queries.
#[derive(Clone, Debug, Default)]
pub struct WorldRelations {
    pub alliances: AllianceTable,
    pub vision: VisionShare,
    pub intel: IntelShare,
}

impl WorldRelations {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.alliances.clear();
        self.vision.clear();
        self.intel.clear();
    }

    /// Register a combatant without binding team (team stays in the seat table).
    pub fn set_combatant(&mut self, side: u8, present: bool, ai: bool) {
        self.alliances.set_combatant(side, present, ai);
    }

    /// Refresh live-sight and intelligence bits after alliance or party-flag changes.
    pub fn refresh_vision<F>(&mut self, mut party: F)
    where
        F: FnMut(u8) -> Option<VisionParty>,
    {
        self.vision.rebuild(&self.alliances, &mut party);
        self.intel.rebuild(&self.alliances, &mut party);
    }

    pub fn shares_sight(&self, viewer: u8, peer: u8) -> bool {
        self.vision.shares(viewer, peer)
    }

    /// Full intelligence share (stricter than live sight).
    pub fn shares_intel(&self, viewer: u8, peer: u8) -> bool {
        self.intel.shares(viewer, peer)
    }

    /// AllyReveal: expose an ally base footprint without granting full shared intel.
    ///
    /// Builds the [`VisionLink`] from this board's alliance table, then applies
    /// [`reveals_allied_base`].
    pub fn reveals_allied_base(
        &self,
        viewer: VisionParty,
        owner: VisionParty,
        ally_reveal: bool,
    ) -> bool {
        let Some(viewer_side) = side_from_party(viewer.id) else {
            return false;
        };
        let Some(owner_side) = side_from_party(owner.id) else {
            return false;
        };
        let link = link_from_table(&self.alliances, viewer_side, owner_side);
        vision::reveals_allied_base(viewer, owner, link, ally_reveal)
    }

    pub fn are_allied(&self, from: u8, to: u8) -> bool {
        self.alliances.are_allied(from, to)
    }

    pub fn are_mutual(&self, a: u8, b: u8) -> bool {
        self.alliances.are_mutual(a, b)
    }
}

#[inline]
fn side_from_party(id: u16) -> Option<u8> {
    u8::try_from(id).ok().filter(|&s| s <= SIDE_MAX)
}
