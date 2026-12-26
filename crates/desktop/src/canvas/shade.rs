//! Ground shadows that already lie on the canvas.
//!
//! Shadows on the same ground do not add up. The shadow of a tree or of a
//! structure leaves its height behind, and a later one only darkens a pixel
//! that is still free or belongs to lower ground. Trees come first, and
//! structures lie above them. The attachments of all structures come last,
//! although every structure is painted together with its own. A body therefore
//! also respects an attachment that was painted before it. Units do not take
//! part.

/// Units of height by which one kind lies above another on the same ground.
const ATTACHMENT: i32 = 2;
const TREE: i32 = 3;
const STRUCTURE: i32 = 4;

const NEAR_BITS: u32 = 8;
const NEAR: u32 = (1 << NEAR_BITS) - 1;
const FRAMES: u32 = 1 << (u32::BITS - 2 * NEAR_BITS);

/// Which part of a composite structure casts a shadow pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Cast {
    Body,
    Attachment,
    /// The body's shadow under an opaque attachment. Nothing to paint.
    Covered,
}

/// One word per canvas pixel: the frame, the nearest attachment and the
/// nearest body or tree. The frame number replaces a clear.
#[derive(Clone, Debug, Default)]
pub(crate) struct Shade {
    marks: Vec<u32>,
    frame: u32,
}

impl Shade {
    pub(crate) fn begin(&mut self, pixels: usize) {
        self.frame = (self.frame + 1) % FRAMES;
        if self.frame == 0 || self.marks.len() != pixels {
            self.marks.clear();
            self.marks.resize(pixels, 0);
            self.frame = 1;
        }
    }

    /// Nearest body or tree and nearest attachment, zero for lit ground.
    fn at(&self, pixel: usize) -> (i32, i32) {
        match self.marks.get(pixel) {
            Some(&word) if word >> (2 * NEAR_BITS) == self.frame => {
                ((word & NEAR) as i32, (word >> NEAR_BITS & NEAR) as i32)
            }
            _ => (0, 0),
        }
    }

    fn set(&mut self, pixel: usize, solid: i32, attached: i32) {
        if let Some(word) = self.marks.get_mut(pixel) {
            let near = |value: i32| value.clamp(0, NEAR as i32) as u32;
            *word = self.frame << (2 * NEAR_BITS) | near(attached) << NEAR_BITS | near(solid);
        }
    }

    /// Whether the shadow of a tree darkens this pixel.
    pub(crate) fn tree(&mut self, pixel: usize, lift: i32) -> bool {
        let (solid, attached) = self.at(pixel);
        let near = lift + TREE;
        let free = near > solid;
        if free {
            self.set(pixel, near, attached);
        }
        free
    }

    /// Whether a shadow of a structure darkens this pixel.
    pub(super) fn structure(&mut self, pixel: usize, lift: i32, cast: Cast) -> bool {
        let (solid, attached) = self.at(pixel);
        if cast == Cast::Attachment {
            let near = lift + ATTACHMENT;
            let free = near > solid;
            if free {
                self.set(pixel, solid, attached.max(near));
            }
            return free;
        }
        let near = lift + STRUCTURE;
        if near <= solid {
            return false;
        }
        self.set(pixel, near, attached);
        attached == 0 || attached > near
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shade() -> Shade {
        let mut shade = Shade::default();
        shade.begin(4);
        shade
    }

    #[test]
    fn shadows_on_one_ground_do_not_add_up() {
        let mut s = shade();
        assert!(s.structure(0, 0, Cast::Body));
        assert!(!s.structure(0, 0, Cast::Body));
        assert!(!s.structure(0, 0, Cast::Attachment));
        assert!(s.tree(1, 0));
        assert!(!s.tree(1, 0));
    }

    #[test]
    fn a_structure_lies_above_a_tree_and_its_attachment_below() {
        let mut s = shade();
        assert!(s.tree(0, 0));
        assert!(!s.structure(0, 0, Cast::Attachment));
        assert!(s.structure(0, 0, Cast::Body));
        assert!(!s.structure(0, 0, Cast::Body));
    }

    #[test]
    fn a_body_and_an_attachment_darken_the_ground_once_in_either_order() {
        let mut s = shade();
        assert!(s.structure(0, 0, Cast::Attachment));
        assert!(!s.structure(0, 0, Cast::Body));
        assert!(!s.structure(0, 0, Cast::Attachment));
        // Attachments do not stop each other.
        assert!(s.structure(1, 0, Cast::Attachment));
        assert!(s.structure(1, 0, Cast::Attachment));
    }

    #[test]
    fn higher_ground_is_darkened_over_lower_ground_only() {
        let mut s = shade();
        assert!(s.structure(0, 15, Cast::Body));
        assert!(!s.structure(0, 0, Cast::Body));
        assert!(s.structure(1, 0, Cast::Body));
        assert!(s.structure(1, 15, Cast::Body));
        assert!(s.structure(1, 30, Cast::Attachment));
        assert!(s.structure(2, 15, Cast::Attachment));
        assert!(s.structure(2, 0, Cast::Body));
    }

    #[test]
    fn every_frame_starts_with_a_lit_ground() {
        let mut s = shade();
        for _ in 0..2 * FRAMES {
            assert!(s.structure(3, 0, Cast::Body));
            assert!(!s.structure(3, 0, Cast::Body));
            s.begin(4);
        }
        assert!(Shade::default().tree(0, 0), "no frame has begun");
    }
}
