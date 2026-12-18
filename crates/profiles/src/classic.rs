//! Built-in RTS data. Local archive requirements are separate from CDN policy.
use super::{Catalog, GameModule, Profile};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Economy {
    Classic,
    StockResources,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClassicRts {
    pub rules: &'static str,
    pub art: &'static str,
    pub ai: &'static str,
    pub map_extensions: &'static [&'static str],
    /// Map theater name and the associated tile definitions.
    pub theaters: &'static [(&'static str, &'static str)],
    pub required_local_archives: &'static [&'static str],
    /// Promote these only when already present, highest priority first.
    pub prefer_local_archives: &'static [&'static str],
    pub economy: Economy,
}

impl GameModule for ClassicRts {
    fn key(&self) -> &'static str {
        "classic-rts"
    }
}

impl ClassicRts {
    pub fn supports_extension(&self, extension: &str) -> bool {
        self.map_extensions
            .iter()
            .any(|x| x.eq_ignore_ascii_case(extension))
    }

    pub fn theater_ini(&self, theater: &str) -> Option<&'static str> {
        self.theaters
            .iter()
            .find_map(|&(key, path)| key.eq_ignore_ascii_case(theater).then_some(path))
    }
}

pub const RA2: Profile<ClassicRts> = Profile {
    id: "ra2",
    name: "Red Alert 2",
    revision: 1,
    module: ClassicRts {
        rules: "rules.ini",
        art: "art.ini",
        ai: "ai.ini",
        map_extensions: &["mpr", "map"],
        theaters: &[
            ("temperate", "temperat.ini"),
            ("snow", "snow.ini"),
            ("urban", "urban.ini"),
        ],
        required_local_archives: &["language.mix", "ra2.mix", "multi.mix"],
        prefer_local_archives: &[],
        economy: Economy::Classic,
    },
};

pub const YURI: Profile<ClassicRts> = Profile {
    id: "yuri",
    name: "Yuri's Revenge",
    revision: 1,
    module: ClassicRts {
        rules: "rulesmd.ini",
        art: "artmd.ini",
        ai: "aimd.ini",
        map_extensions: &["mpr", "map", "yrm"],
        theaters: &[
            ("temperate", "temperatmd.ini"),
            ("snow", "snowmd.ini"),
            ("urban", "urbanmd.ini"),
            ("newurban", "urbannmd.ini"),
            ("desert", "desertmd.ini"),
            ("lunar", "lunarmd.ini"),
        ],
        required_local_archives: &["langmd.mix", "ra2md.mix", "multimd.mix"],
        prefer_local_archives: &["expandmd01.mix", "localmd.mix", "loadmd.mix"],
        economy: Economy::StockResources,
    },
};

pub fn builtins() -> Catalog<'static, ClassicRts> {
    Catalog::new(&[RA2, YURI]).expect("built-in profile definitions must be valid")
}
