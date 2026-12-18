/// Per-object activity measured in simulation ticks.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Activity {
    pub start: Option<u32>,
    pub duration: u32,
    pub remaining: u32,
}
