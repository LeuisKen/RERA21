#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Forward,
    Reverse,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Alliance {
    pub formed: bool,
    pub directions: Option<[bool; 2]>,
}

impl Alliance {
    /// Whether this alliance permits travel in `direction`.
    /// Unformed links refuse both ways. `None` directions mean mutual assent.
    pub fn allows(self, direction: Direction) -> bool {
        if !self.formed {
            return false;
        }
        match self.directions {
            None => true,
            Some(flags) => match direction {
                Direction::Forward => flags[0],
                Direction::Reverse => flags[1],
            },
        }
    }
}
