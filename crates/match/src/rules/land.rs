use super::{SectionIndex, parse_millipercent};
use rera21_sim::map::terrain::{LandKind, LandSpeeds, SpeedClass};

const CLASSES: [(&str, SpeedClass); 8] = [
    ("Foot", SpeedClass::Foot),
    ("Track", SpeedClass::Track),
    ("Wheel", SpeedClass::Wheel),
    ("Hover", SpeedClass::Hover),
    ("Float", SpeedClass::Float),
    ("FloatBeach", SpeedClass::FloatBeach),
    ("Amphibious", SpeedClass::Amphibious),
    ("Winged", SpeedClass::Winged),
];

pub(super) fn speed_class(value: &str) -> Option<SpeedClass> {
    let value = value.trim();
    CLASSES
        .iter()
        .find_map(|(name, class)| name.eq_ignore_ascii_case(value).then_some(*class))
}

pub(super) fn read(lookup: &SectionIndex<'_>) -> LandSpeeds {
    let mut speeds = LandSpeeds::default();
    for (section, land) in [
        ("Clear", LandKind::Clear),
        ("Road", LandKind::Road),
        ("Rock", LandKind::Rock),
        ("Beach", LandKind::Beach),
        ("Rough", LandKind::Rough),
        ("Railroad", LandKind::Railroad),
        ("Weeds", LandKind::Weeds),
        ("Water", LandKind::Water),
        ("Wall", LandKind::Wall),
        ("Tiberium", LandKind::Tiberium),
        ("Cliff", LandKind::Cliff),
    ] {
        for (key, class) in CLASSES {
            if let Some(value) = lookup
                .value(section, key)
                .and_then(parse_millipercent)
                .and_then(|v| u16::try_from(v).ok())
            {
                speeds.set(land, class, value);
            }
        }
    }
    speeds
}
