//! Draw lists keep indices, never references into a previous snapshot.

use super::{AIR_LAYER, Art, Pose, UnitDto, depth_key, unit_in_view};
use crate::motion::PoseIndex;

#[derive(Default)]
pub(crate) struct DrawList {
    pub samples: crate::motion::PoseBatch,
    pub alpha: f64,
    pub(super) masked: Vec<(Pose, UnitDto)>,
    pub(super) appearances: Vec<Option<super::MaskedMobile>>,
    pub profile: Option<Box<super::Profile>>,
    ground: Vec<PoseIndex>,
    above: Vec<PoseIndex>,
    pub(super) attachments: crate::art::AttachmentLayer,
    pub(super) status: Vec<super::StatusMark>,
    pub(super) groups: Vec<Option<u8>>,
}

#[derive(Clone, Copy)]
pub(super) struct Roster<'a> {
    pub poses: &'a [Pose],
    pub units: &'a [UnitDto],
    pub shrouded: &'a [(Pose, UnitDto)],
}

impl<'a> Roster<'a> {
    fn at(self, index: PoseIndex) -> (&'a Pose, &'a UnitDto) {
        if index.shrouded() {
            let (pose, unit) = &self.shrouded[index.pose];
            (pose, unit)
        } else {
            (&self.poses[index.pose], &self.units[index.unit])
        }
    }
}

impl DrawList {
    /// Candidates were paired during interpolation. Recheck the final height
    /// after hover and bridge falls, using the full foundation for buildings.
    pub(super) fn sort<'a>(
        &mut self,
        roster: Roster<'a>,
        art: &Art,
        size: (i32, i32),
        on_deck: impl Fn(&UnitDto) -> bool,
    ) -> (Order<'a>, usize) {
        // A second pass over the same poses may have different fog rows.
        // Keep the paired candidates independent of this pass's hidden objects.
        let mut ground = std::mem::take(&mut self.ground);
        let above = &mut self.above;
        ground.clear();
        above.clear();
        let covered = (0..roster.shrouded.len()).map(PoseIndex::hidden);
        for index in self.samples.candidates.iter().copied().chain(covered) {
            let (pose, unit) = roster.at(index);
            if !unit_in_view(unit, pose.x, pose.y, art, size) {
                continue;
            }
            if unit.air_height != 0 || on_deck(unit) {
                above.push(index);
            } else {
                ground.push(index);
            }
        }

        // The last two fields encode the original insertion order for a tie,
        // so the in-place sorts are stable even with coincident depth keys.
        ground.sort_unstable_by_key(|&index| {
            let (pose, unit) = roster.at(index);
            (depth_key(pose, unit.sortie), index.shrouded(), index.pose)
        });
        let first_above = ground.len();
        above.sort_unstable_by_key(|&index| {
            let (pose, unit) = roster.at(index);
            let flying = unit.air_height > 0;
            (
                flying,
                unit.air_height >= AIR_LAYER,
                depth_key(pose, !flying && unit.sortie),
                index.shrouded(),
                index.pose,
            )
        });
        ground.append(above);
        (
            Order {
                roster,
                indices: ground,
            },
            first_above,
        )
    }

    pub(super) fn recycle(&mut self, order: Order<'_>) {
        self.ground = order.indices;
    }
}

pub(super) struct Order<'a> {
    pub roster: Roster<'a>,
    pub indices: Vec<PoseIndex>,
}

impl<'a> Order<'a> {
    pub fn at(&self, i: usize) -> (&'a Pose, &'a UnitDto) {
        self.roster.at(self.indices[i])
    }

    pub fn iter(&self) -> impl Iterator<Item = (&'a Pose, &'a UnitDto)> + Clone {
        let roster = self.roster;
        self.indices.iter().map(move |&i| roster.at(i))
    }
}
