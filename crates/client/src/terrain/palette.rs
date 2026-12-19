/// One entry from the selected terrain, unit or animation palette.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IndexedColor {
    pub index: u8,
    /// Decoded eight-bit channels before applying the player's color.
    pub rgb: [u8; 3],
}

/// Full-brightness multipliers for remappable indices 16..=31.
const TEAM_BRIGHTNESS: [u8; 16] = [
    252, 236, 220, 208, 192, 176, 164, 148, 132, 120, 104, 88, 76, 60, 44, 32,
];

impl IndexedColor {
    /// Builds RGBA for one palette entry, optionally remapping team shades.
    ///
    /// Index 0 is transparent but keeps its RGB. Indices 16..=31 replace RGB with
    /// the team color scaled by the fixed brightness table when a team color is
    /// provided. Transparency is decided by index only.
    pub fn rgba(self, team: Option<[u8; 3]>) -> [u8; 4] {
        let alpha = if self.index == 0 { 0 } else { 255 };
        let rgb = match team {
            Some(team) if (16..=31).contains(&self.index) => {
                let level = TEAM_BRIGHTNESS[usize::from(self.index - 16)];
                [
                    scale_channel(team[0], level),
                    scale_channel(team[1], level),
                    scale_channel(team[2], level),
                ]
            }
            _ => self.rgb,
        };
        [rgb[0], rgb[1], rgb[2], alpha]
    }
}

fn scale_channel(channel: u8, level: u8) -> u8 {
    ((u16::from(channel) * u16::from(level)) / 255) as u8
}
