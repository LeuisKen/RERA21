//! Capacity indicators use the building or mobile sheet at the appropriate scale.
use super::{Canvas, Ini, Pips};
use rera21_match::battle::{BattleSession, CargoDto, UnitDto};

const EMPTY: usize = 0;
const GREEN: usize = 1;
const YELLOW: usize = 2;
const WHITE: usize = 3;
const RED: usize = 4;
const BLUE: usize = 5;
const BINS: usize = 5;
const VACANT: usize = 6;
const PERSON_GREEN: usize = 7;

// A missing Pip in a reloaded infantry section uses the previous frame
// as an index into the name table. Frame 6 is the vacant person outline.
const PASSENGER_FRAMES: [(&str, usize); 11] = [
    ("green", GREEN),
    ("yellow", YELLOW),
    ("white", WHITE),
    ("red", 4),
    ("blue", BLUE),
    ("persongreen", 7),
    ("personyellow", 8),
    ("personwhite", 9),
    ("personred", 10),
    ("personblue", 11),
    ("personpurple", 12),
];

fn passenger_frame(name: Option<&str>, previous: usize) -> usize {
    match name {
        Some(name) => PASSENGER_FRAMES
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name.trim()))
            .map_or(GREEN, |&(_, frame)| frame),
        // The last two silhouette frame numbers have no corresponding
        // name index. A reopened section takes the unknown-name default.
        None => PASSENGER_FRAMES
            .get(previous)
            .map_or(GREEN, |&(_, frame)| frame),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Scale {
    None,
    Storage,
    MindControl,
    Ammo { wrap: u16 },
    Passengers(u8),
    Absorbed(u8),
}

#[derive(Clone, Copy, Debug)]
struct Style {
    scale: Scale,
    spawner: bool,
    passenger: usize,
    occupant: usize,
    hide_occupants: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Mobile(Vec<(String, Style)>);

impl Mobile {
    pub(super) fn load(ini: &Ini) -> Self {
        let mut rows = Vec::new();
        let infantry = ini.section("InfantryTypes").unwrap_or_default();
        for (id, entries) in ini.sections() {
            let mut pip = None;
            let mut occupy_pip = None;
            let mut hide_occupants = false;
            let mut capacity = 0;
            let mut scale = "";
            let mut wrap = 0;
            let mut spawner = false;
            let mut absorber = false;
            for (key, value) in entries {
                if key.eq_ignore_ascii_case("PipScale") {
                    scale = value.trim();
                } else if key.eq_ignore_ascii_case("PipWrap") {
                    wrap = value.trim().parse::<u16>().unwrap_or(0);
                } else if key.eq_ignore_ascii_case("Spawns") {
                    spawner =
                        !value.trim().is_empty() && !value.trim().eq_ignore_ascii_case("none");
                } else if key.eq_ignore_ascii_case("UnitAbsorb")
                    || key.eq_ignore_ascii_case("InfantryAbsorb")
                {
                    let value = value.trim();
                    absorber |= value == "1"
                        || value.eq_ignore_ascii_case("yes")
                        || value.eq_ignore_ascii_case("true");
                } else if key.eq_ignore_ascii_case("Passengers") {
                    capacity = value.trim().parse::<u8>().unwrap_or(0);
                } else if key.eq_ignore_ascii_case("OccupyPip") {
                    occupy_pip = Some(value.as_str());
                } else if key.eq_ignore_ascii_case("ShowOccupantPips") {
                    let raw = value.trim();
                    hide_occupants = raw == "0"
                        || raw.eq_ignore_ascii_case("no")
                        || raw.eq_ignore_ascii_case("false");
                } else if key.eq_ignore_ascii_case("Pip") {
                    pip = Some(value.as_str());
                }
            }
            let scale = if scale.eq_ignore_ascii_case("Tiberium") {
                Scale::Storage
            } else if scale.eq_ignore_ascii_case("MindControl") {
                Scale::MindControl
            } else if scale.eq_ignore_ascii_case("Ammo") {
                Scale::Ammo { wrap }
            } else if scale.eq_ignore_ascii_case("Passengers") && capacity > 0 {
                if absorber {
                    Scale::Absorbed(capacity)
                } else {
                    Scale::Passengers(capacity)
                }
            } else {
                Scale::None
            };
            if scale != Scale::None
                || spawner
                || pip.is_some()
                || occupy_pip.is_some()
                || hide_occupants
                || infantry
                    .iter()
                    .any(|(_, name)| name.trim().eq_ignore_ascii_case(id))
            {
                let passenger = passenger_frame(pip, GREEN);
                let occupant = passenger_frame(occupy_pip, PERSON_GREEN);
                rows.push((
                    id.to_ascii_uppercase(),
                    Style {
                        scale,
                        spawner,
                        passenger,
                        occupant,
                        hide_occupants,
                    },
                ));
            }
        }
        rows.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        Self(rows)
    }

    fn style(&self, id: &str) -> Style {
        self.0
            .binary_search_by(|(key, _)| {
                key.bytes().cmp(id.bytes().map(|b| b.to_ascii_uppercase()))
            })
            .map(|i| self.0[i].1)
            .unwrap_or(Style {
                scale: Scale::None,
                spawner: false,
                passenger: GREEN,
                occupant: PERSON_GREEN,
                hide_occupants: false,
            })
    }

    // Absorb facilities walk the cargo head first and use one slot per
    // admitted object. Size affects admission only; a vehicle uses frame 4.
    fn absorbed<'a>(
        &'a self,
        people: impl DoubleEndedIterator<Item = (&'a str, u8, bool)> + 'a,
    ) -> impl Iterator<Item = usize> + 'a {
        people.rev().map(
            move |(id, _, vehicle)| {
                if vehicle { 4 } else { self.style(id).passenger }
            },
        )
    }

    fn seats<'a>(
        &'a self,
        people: impl Iterator<Item = (&'a str, u8, bool)> + 'a,
    ) -> impl Iterator<Item = usize> + 'a {
        people.flat_map(move |(id, size, vehicle)| {
            let color = self.style(id).passenger;
            (0..size).map(move |slot| match (vehicle, slot) {
                (true, 0) => BLUE,
                (false, 0) => color,
                _ => WHITE,
            })
        })
    }
}

fn bins(load: u32, capacity: u32) -> usize {
    let capacity = u64::from(capacity);
    (u64::from(load) * BINS as u64 + capacity / 2)
        .checked_div(capacity)
        .unwrap_or(0)
        .min(BINS as u64) as usize
}

impl Pips {
    /// Explicit map values already won the rules merge. Preserve the second
    /// read for an inherited value only when this map reopens its section.
    pub(crate) fn apply_passenger_map(&mut self, map: &Ini) {
        for (id, style) in &mut self.mobile.0 {
            if let Some(entries) = map.section(id) {
                if !entries
                    .iter()
                    .any(|(key, _)| key.eq_ignore_ascii_case("Pip"))
                {
                    style.passenger = passenger_frame(None, style.passenger);
                }
                if !entries
                    .iter()
                    .any(|(key, _)| key.eq_ignore_ascii_case("OccupyPip"))
                {
                    style.occupant = passenger_frame(None, style.occupant);
                }
            }
        }
    }

    pub(crate) fn draw_garrison(
        &self,
        canvas: &mut Canvas,
        at: (i32, i32),
        shape: (i32, i32, i32),
        unit: &UnitDto,
        cargo: &[CargoDto],
        session: &BattleSession,
    ) {
        let style = self
            .mobile
            .style(unit.type_id.as_deref().unwrap_or_default());
        if style.scale == Scale::MindControl {
            if let Some(load) = session.control_load(unit.id) {
                let left = super::roof_corners(at, shape.0, shape.1, 0).3;
                self.building_slots(canvas, left, control_frames(load));
            }
            return;
        }
        if let Scale::Absorbed(capacity) = style.scale {
            if session.can_view_capacity(unit.side) {
                let left = super::roof_corners(at, shape.0, shape.1, 0).3;
                let row = cargo
                    .binary_search_by_key(&unit.id, |row| row.carrier)
                    .ok()
                    .map(|i| &cargo[i]);
                let people = row.into_iter().flat_map(|row| session.boarded_types(row));
                let slots = self.mobile.absorbed(people).chain(std::iter::repeat(EMPTY));
                self.building_slots(canvas, left, slots.take(usize::from(capacity)));
            }
            return;
        }
        let Some((capacity, occupants)) = session.shelter_occupants(unit.id, cargo) else {
            return;
        };
        if style.hide_occupants || style.scale == Scale::Storage {
            return;
        }
        let left = super::roof_corners(at, shape.0, shape.1, 0).3;
        self.draw_occupants(canvas, left, capacity, occupants);
    }

    fn draw_occupants<'a>(
        &self,
        canvas: &mut Canvas,
        left: (i32, i32),
        capacity: u8,
        mut occupants: impl Iterator<Item = Option<&'a str>>,
    ) {
        // One silhouette per real occupant. Vehicle passenger size does not
        // affect a building's row along the left edge of the foundation.
        self.building_slots(
            canvas,
            left,
            (0..capacity).map(|_| match occupants.next() {
                Some(Some(id)) => self.mobile.style(id).occupant,
                Some(None) => PERSON_GREEN,
                None => VACANT,
            }),
        );
    }

    fn building_slots(
        &self,
        canvas: &mut Canvas,
        left: (i32, i32),
        frames: impl Iterator<Item = usize>,
    ) {
        for (seat, frame) in frames.enumerate() {
            let seat = seat as i32;
            if frame < self.layout.heal
                && let Some(Some(pip)) = self.building_sheet.get(frame)
            {
                let anchor = (left.0 + 6 + seat * 4, left.1 - 2 + seat * 2);
                super::blit_centered_crop(canvas, pip, anchor, self.sheet_w, self.sheet_h);
            }
        }
    }

    pub(crate) fn draw_capacity(
        &self,
        canvas: &mut Canvas,
        at: (i32, i32),
        unit: &UnitDto,
        cargo: &[CargoDto],
        session: &BattleSession,
    ) {
        let Some(id) = unit.type_id.as_deref() else {
            return;
        };
        let style = self.mobile.style(id);
        if (style.scale == Scale::None && !style.spawner) || !session.can_view_capacity(unit.side) {
            return;
        }
        if style.spawner {
            if let Some((docked, capacity)) = session.docked_aircraft(unit.id) {
                self.draw_row(canvas, at, capacity, std::iter::repeat_n(GREEN, docked));
            }
        }
        match style.scale {
            Scale::None | Scale::Absorbed(_) => {}
            Scale::MindControl => {
                if let Some(load) = session.control_load(unit.id) {
                    let frames = control_frames(load);
                    self.draw_row(canvas, at, frames.len(), frames);
                }
            }
            Scale::Ammo { wrap } => {
                if let Some((loaded, capacity)) = session.aircraft_ammo(unit.id) {
                    self.draw_ammo(canvas, at, loaded, capacity, wrap);
                }
            }
            Scale::Storage => {
                let Some(mine) = session.miner_view(unit.id) else {
                    return;
                };
                if mine.capacity == 0 {
                    return;
                }
                let gems = bins(mine.gems, mine.capacity);
                let ore = bins(mine.ore, mine.capacity);
                let filled =
                    std::iter::repeat_n(BLUE, gems).chain(std::iter::repeat_n(YELLOW, ore));
                self.draw_row(canvas, at, BINS, filled);
            }
            Scale::Passengers(capacity) => {
                // Snapshot cargo is sorted by carrier and omits empty transports.
                let row = cargo
                    .binary_search_by_key(&unit.id, |row| row.carrier)
                    .ok()
                    .map(|i| &cargo[i]);
                if row.is_some_and(|r| r.used > u16::from(capacity)) {
                    return;
                }
                let people = row.into_iter().flat_map(|r| session.boarded_types(r));
                self.draw_row(canvas, at, usize::from(capacity), self.mobile.seats(people));
            }
        }
    }

    fn draw_ammo(
        &self,
        canvas: &mut Canvas,
        at: (i32, i32),
        loaded: u16,
        capacity: u16,
        wrap: u16,
    ) {
        let (Some(empty), Some(border)) = (
            self.resource.first().and_then(Option::as_ref),
            self.vehicle_brd.as_ref(),
        ) else {
            return;
        };
        // The bullet inset is two pixels higher than the square capacity row.
        let x = at.0 - border.img.w as i32 / 2 - empty.x;
        let y = at.1 + 4 - empty.y;
        let round = self.layout.round;
        let rounds = loaded.min(capacity);
        let columns = if wrap == 0 { rounds } else { wrap };
        for col in 0..columns {
            let column = x + i32::from(col) * empty.img.w as i32;
            if column >= canvas.w as i32 {
                break;
            }
            let frame = if wrap == 0 {
                round
            } else {
                // Each column represents one clip, filled a layer at a time.
                let level = rounds
                    .saturating_sub(col)
                    .div_ceil(wrap)
                    .min(capacity / wrap);
                round + 1 + usize::from(level)
            };
            if let Some(Some(pip)) = self.resource.get(frame) {
                canvas.blit(&pip.img, column + pip.x, y + pip.y);
            }
        }
    }

    fn draw_row(
        &self,
        canvas: &mut Canvas,
        at: (i32, i32),
        slots: usize,
        filled: impl Iterator<Item = usize>,
    ) {
        let (Some(empty), Some(border)) = (
            self.resource.first().and_then(Option::as_ref),
            self.vehicle_brd.as_ref(),
        ) else {
            return;
        };
        let left = at.0 - border.img.w as i32 / 2;
        let row = filled.chain(std::iter::repeat(EMPTY)).take(slots);
        for (i, frame) in row.enumerate() {
            if frame < self.layout.round
                && let Some(Some(pip)) = self.resource.get(frame)
            {
                let x = left + i as i32 * empty.img.w as i32 + pip.x - empty.x;
                let y = at.1 + 6 + pip.y - empty.y;
                canvas.blit(&pip.img, x, y);
            }
        }
    }
}

fn control_frames(load: rera21_match::battle::ControlLoad) -> impl ExactSizeIterator<Item = usize> {
    let slots = load.capacity + usize::from(load.overloaded);
    (0..slots).map(move |i| {
        if i == load.capacity {
            if load.flashing { WHITE } else { RED }
        } else if i < load.held {
            GREEN
        } else {
            EMPTY
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_rounds_at_half_a_cell_without_overflow() {
        let actual = (0..=20).map(|n| bins(n, 20)).collect::<Vec<_>>();
        assert_eq!(
            actual,
            [
                0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5
            ]
        );
        assert_eq!(bins(u32::MAX, u32::MAX), BINS);
        assert_eq!(bins(8, 0), 0);
    }

    #[test]
    fn lower_row_uses_the_vehicle_border_and_pip_dimensions() {
        use super::super::{Crop, Image};
        let crop = |w: usize, shade: u8| Crop {
            img: Image::new(w, 4, [shade, 0, 0, 255].repeat(w * 4)),
            x: 0,
            y: 0,
        };
        let pips = Pips {
            vehicle_brd: Some(crop(36, 30)),
            resource: vec![crop(4, 10), crop(4, 20)]
                .into_iter()
                .map(Some)
                .collect(),
            ..Pips::default()
        };
        let mut c = Canvas::new();
        c.pixels.fill(0);
        pips.draw_row(&mut c, (60, 60), 5, std::iter::once(GREEN));
        let red = |x: usize, y: usize| c.pixels[4 * (y * c.w + x)];
        assert_eq!((red(41, 66), red(42, 65), red(42, 66)), (0, 0, 20));
        assert_eq!((red(45, 69), red(46, 66), red(61, 69)), (20, 10, 10));
        assert_eq!((red(62, 66), red(42, 70)), (0, 0));
    }

    #[test]
    fn inherited_passenger_frames_follow_reopened_sections_in_boarding_order() {
        let mut rules = Ini::parse(
            b"[Tech]\nPip=Blue\n[Rider]\nPip=White\n[Guard]\nPip=red\n[Medic]\nPip=blue\n",
        )
        .unwrap();
        let map =
            Ini::parse(b"[TECH]\nSight=10\n[rider]\nSight=10\n[Guard]\nPip=PersonWhite\n").unwrap();
        rules.merge(&map);
        let mut pips = Pips {
            mobile: Mobile::load(&rules),
            ..Pips::default()
        };
        pips.apply_passenger_map(&map);
        let riders = [
            ("Tech", 1, false),
            ("Rider", 1, false),
            ("Guard", 1, false),
            ("Medic", 1, false),
        ];
        assert!(pips.mobile.seats(riders.into_iter()).eq([7, 4, 9, BLUE]));
        assert!(
            pips.mobile
                .seats(riders.into_iter().rev())
                .eq([BLUE, 9, 4, 7])
        );
    }

    #[test]
    fn taller_passenger_art_uses_the_same_sheet_origin_and_seat_stride() {
        use super::super::{Crop, Image};
        let tile = |x, y, w, h, red| Crop {
            img: Image::new(w, h, [red, 0, 0, 255].repeat(w * h)),
            x,
            y,
        };
        let pips = Pips {
            vehicle_brd: Some(tile(0, 0, 36, 4, 30)),
            resource: vec![tile(1, 4, 4, 4, 10), tile(0, 0, 6, 13, 20)]
                .into_iter()
                .map(Some)
                .collect(),
            ..Pips::default()
        };
        let mut c = Canvas::new();
        c.pixels.fill(0);
        pips.draw_row(&mut c, (60, 60), 2, std::iter::once(1));
        let red = |x: usize, y: usize| c.pixels[4 * (y * c.w + x)];
        assert_eq!((red(41, 61), red(41, 62), red(45, 66)), (0, 20, 20));
        assert_eq!((red(46, 66), red(46, 70), red(46, 75)), (10, 20, 0));
    }

    #[test]
    fn occupant_style_is_independent_of_transport_color_and_respects_map_visibility() {
        let mut rules = Ini::parse(
            b"[InfantryTypes]\n0=GI\n1=Scout\n[GI]\nPip=White\nOccupyPip=PersonRed\n[Scout]\nPip=Blue\n[Private]\nShowOccupantPips=no\n",
        ).unwrap();
        let map = Ini::parse(
            b"[Public]\nShowOccupantPips=0\n[Private]\nShowOccupantPips=yes\n[GI]\nOccupyPip=PersonBlue\n",
        ).unwrap();
        rules.merge(&map);
        let mut pips = Pips {
            mobile: Mobile::load(&rules),
            ..Pips::default()
        };
        pips.apply_passenger_map(&map);
        assert_eq!(pips.mobile.style("gi").occupant, 11);
        assert_eq!(pips.mobile.style("scout").occupant, 9);
        assert_eq!(pips.mobile.style("scout").passenger, BLUE);
        assert!(!pips.mobile.style("private").hide_occupants);
        assert!(pips.mobile.style("PUBLIC").hide_occupants);
        assert!(!pips.mobile.style("other").hide_occupants);
    }

    #[test]
    fn reopened_occupant_styles_use_name_indices_but_explicit_overrides_win() {
        let mut rules = Ini::parse(
            b"[Rifle]\nOccupyPip=PersonBlue\n[Conscript]\nOccupyPip=PersonRed\n[Recruit]\nOccupyPip=PersonPurple\n[Guard]\nOccupyPip=PersonRed\n[Guest]\nOccupyPip=PersonBlue\n",
        ).unwrap();
        let map = Ini::parse(
            b"[Rifle]\nSight=10\n[Conscript]\nSight=10\n[Recruit]\nSight=10\n[Guard]\nOccupyPip=PersonBlue\n",
        ).unwrap();
        rules.merge(&map);
        let mut pips = Pips {
            mobile: Mobile::load(&rules),
            ..Pips::default()
        };
        assert_eq!(pips.mobile.style("Rifle").occupant, 11);
        pips.apply_passenger_map(&map);
        assert_eq!(pips.mobile.style("Rifle").occupant, GREEN);
        assert_eq!(pips.mobile.style("Conscript").occupant, 12);
        assert_eq!(pips.mobile.style("Recruit").occupant, GREEN);
        assert_eq!(pips.mobile.style("Guard").occupant, 11);
        assert_eq!(pips.mobile.style("Guest").occupant, 11);
    }

    #[test]
    fn silhouettes_follow_the_foundation_and_use_only_occupied_slots() {
        use super::super::{Crop, Image};
        let rules = Ini::parse(
            b"[Rifle]\nPip=Red\nOccupyPip=PersonGreen\n[Medic]\nOccupyPip=PersonWhite\n",
        )
        .unwrap();
        let pips = Pips {
            mobile: Mobile::load(&rules),
            sheet_w: 16,
            sheet_h: 16,
            building_sheet: (0..=12u8)
                .map(|index| {
                    let (w, h) = if index == 6 { (7, 14) } else { (6, 13) };
                    Some(Crop {
                        img: Image::new(w, h, [index, 0, 0, 255].repeat(w * h)),
                        x: 5,
                        y: 1,
                    })
                })
                .collect(),
            ..Pips::default()
        };
        let mut canvas = Canvas::new();
        canvas.pixels.fill(0);
        let left = super::super::roof_corners((376, 375), 2, 2, 0).3;
        pips.draw_occupants(&mut canvas, left, 10, std::iter::empty());
        let loaded = [Some("Rifle"), Some("Medic")];
        pips.draw_occupants(&mut canvas, (left.0, left.1 + 40), 3, loaded.into_iter());
        let red = |x: usize, y: usize| canvas.pixels[4 * (y * canvas.w + x)];
        assert_eq!((red(318, 381), red(319, 380), red(319, 381)), (0, 0, 6));
        assert_eq!((red(361, 412), red(362, 412), red(361, 413)), (6, 0, 0));
        assert_eq!((red(319, 421), red(323, 423), red(327, 425)), (7, 9, 6));
        assert_eq!(red(334, 425), 0);
    }

    #[test]
    fn aircraft_ammo_uses_projectile_art_and_disappears_when_spent() {
        use super::super::{Crop, Image};
        let tile = |x, y, w, h, red| Crop {
            img: Image::new(w, h, [red, 0, 0, 255].repeat(w * h)),
            x,
            y,
        };
        use super::super::{PipLayout, ProfileId};
        let layout = PipLayout::for_profile(ProfileId::Yuri);
        let mut resource = vec![tile(1, 4, 4, 4, 10); layout.round];
        for frame in layout.round..=16 {
            resource.push(tile(2, 2, 4, 9, frame as u8));
        }
        let mut pips = Pips {
            vehicle_brd: Some(tile(0, 0, 36, 4, 30)),
            layout,
            resource: resource.into_iter().map(Some).collect(),
            ..Pips::default()
        };
        let mut canvas = Canvas::new();
        canvas.pixels.fill(0);
        pips.draw_ammo(&mut canvas, (60, 60), 1, 3, 0);
        pips.draw_ammo(&mut canvas, (60, 80), 0, 3, 0);
        pips.draw_ammo(&mut canvas, (60, 100), 4, 6, 3);
        pips.resource.remove(layout.round - 1);
        pips.layout = PipLayout::for_profile(ProfileId::Ra2);
        pips.draw_ammo(&mut canvas, (60, 120), 1, 3, 0);
        pips.draw_ammo(&mut canvas, (60, 140), 1, 6, 3);
        let red = |x: usize, y: usize| canvas.pixels[4 * (y * canvas.w + x)];
        assert_eq!((red(42, 62), red(43, 61), red(43, 62)), (0, 0, 13));
        assert_eq!((red(46, 70), red(47, 70), red(46, 71)), (13, 0, 0));
        assert_eq!(red(43, 82), 0);
        assert_eq!((red(43, 102), red(47, 102), red(51, 102)), (16, 15, 15));
        assert_eq!(red(43, 122), 13);
        assert_eq!((red(43, 142), red(47, 142), red(51, 142)), (15, 14, 14));
    }

    #[test]
    fn control_rows_show_a_single_extra_slot_for_overload() {
        use rera21_match::battle::ControlLoad;
        let styles = Mobile::load(&Ini::parse(b"[Tower]\nPipScale=mindCONTROL\n").unwrap());
        assert_eq!(styles.style("tower").scale, Scale::MindControl);
        let mut load = ControlLoad {
            held: 1,
            capacity: 3,
            overloaded: false,
            flashing: false,
        };
        assert!(control_frames(load).eq([GREEN, EMPTY, EMPTY]));
        load.held = 6;
        load.overloaded = true;
        assert!(control_frames(load).eq([GREEN, GREEN, GREEN, RED]));
        load.flashing = true;
        assert!(control_frames(load).eq([GREEN, GREEN, GREEN, WHITE]));
    }

    #[test]
    fn capacity_style_distinguishes_ammo_from_aircraft_berths() {
        let rules = Ini::parse(
            b"[Jet]\nPipScale=aMmO\nPipWrap=2\n[Host]\nSpawns=Jet\nSpawnsNumber=4\n[Empty]\nSpawns=none\n",
        ).unwrap();
        let styles = Mobile::load(&rules);
        assert_eq!(styles.style("jet").scale, Scale::Ammo { wrap: 2 });
        assert!(!styles.style("jet").spawner);
        assert!(styles.style("host").spawner);
        assert_eq!(styles.style("host").scale, Scale::None);
        assert!(!styles.style("empty").spawner);
    }

    #[test]
    fn absorbed_cargo_uses_passenger_colors_not_garrison_silhouettes() {
        let ini = Ini::parse(
            b"[Reactor]\nPassengers=5\nPipScale=Passengers\nInfantryAbsorb=yes\nUnitAbsorb=no\n[Rifle]\nPip=white\nOccupyPip=PersonBlue\n[Medic]\nPip=blue\n[Hero]\nPip=red\n",
        ).unwrap();
        let mobile = Mobile::load(&ini);
        assert_eq!(mobile.style("Reactor").scale, Scale::Absorbed(5));
        let people = [
            ("Rifle", 1, false),
            ("Medic", 1, false),
            ("Hero", 1, false),
            ("Tank", 3, true),
        ];
        assert!(mobile.absorbed(people.into_iter()).eq([4, 4, BLUE, WHITE]));
        assert!(
            mobile
                .seats(people.into_iter())
                .eq([WHITE, BLUE, 4, BLUE, WHITE, WHITE])
        );
    }

    #[test]
    fn map_scale_and_cargo_size_determine_the_row() {
        let mut ini = Ini::parse(b"[Bus]\nPassengers=4\nPipScale=Passengers\n[Mine]\nPipScale=Tiberium\n[Launcher]\nSpawnsNumber=1\n[Rider]\nPip=white\n[Tech]\nPip=blue\n").unwrap();
        ini.merge(&Ini::parse(b"[BUS]\nPassengers=5\n").unwrap());
        let mobile = Mobile::load(&ini);
        assert_eq!(mobile.style("bus").scale, Scale::Passengers(5));
        assert_eq!(mobile.style("MINE").scale, Scale::Storage);
        assert_eq!(mobile.style("Launcher").scale, Scale::None);
        let people = [("rider", 1, false), ("truck", 3, true), ("Tech", 2, false)];
        assert_eq!(
            mobile.seats(people.into_iter()).collect::<Vec<_>>(),
            [WHITE, BLUE, WHITE, WHITE, BLUE, WHITE]
        );
    }
}
