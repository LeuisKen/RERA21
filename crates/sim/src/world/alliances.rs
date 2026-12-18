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
