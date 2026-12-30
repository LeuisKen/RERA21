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
        if let Scale::Ammo { wrap } = style.scale
            && let Some((remaining, capacity)) = session.armory_ammo(unit.id)
        {
            let left = super::roof_corners(at, shape.0, shape.1, 0).3;
            self.draw_building_ammo(canvas, left, remaining, capacity, wrap);
            return;
        }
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
                Some(Some(id)) if self.layout.occupant_colors => self.mobile.style(id).occupant,
                Some(_) => PERSON_GREEN,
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
            let anchor = (left.0 + 6 + seat * 4, left.1 - 2 + seat * 2);
            if anchor.0 - self.sheet_w / 2 >= canvas.w as i32
                || anchor.1 - self.sheet_h / 2 >= canvas.h as i32
            {
                break;
            }
            if frame < self.layout.heal
                && let Some(Some(pip)) = self.building_sheet.get(frame)
            {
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
        if style.spawner
            && let Some((docked, capacity)) = session.docked_aircraft(unit.id)
        {
            self.draw_row(canvas, at, capacity, std::iter::repeat_n(GREEN, docked));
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

    /// Magazine pips use the round sprites even on a building. Positions
    /// follow the left foundation edge and unwrapped rows omit spent rounds.
    fn draw_building_ammo(
        &self,
        canvas: &mut Canvas,
        left: (i32, i32),
        loaded: u32,
        capacity: u32,
        wrap: u16,
    ) {
        let (w, h) = self.resource_size;
        let frames = self.ammo_frames(loaded, capacity, wrap);
        for (seat, frame) in frames.enumerate() {
            let seat = seat as i32;
            let anchor = (left.0 + 6 + seat * 4, left.1 - 4 + seat * 2);
            if anchor.0 - w >= canvas.w as i32 || anchor.1 - h >= canvas.h as i32 {
                break;
            }
            if let Some(Some(pip)) = self.resource.get(frame) {
                super::blit_centered_crop(canvas, pip, anchor, w, h);
            }
        }
    }

    fn ammo_frames(&self, loaded: u32, capacity: u32, wrap: u16) -> impl Iterator<Item = usize> {
        let round = self.layout.round;
        let rounds = loaded.min(capacity);
        let wrap = u32::from(wrap);
        let columns = if wrap == 0 { rounds } else { wrap };
        (0..columns).map(move |col| {
            if wrap == 0 {
                return round;
            }
            // Each column represents a clip, filled a layer at a time.
            let level = rounds
                .saturating_sub(col)
                .div_ceil(wrap)
                .min(capacity / wrap);
            round + 1 + level as usize
        })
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
        for (col, frame) in self
            .ammo_frames(u32::from(loaded), u32::from(capacity), wrap)
            .enumerate()
        {
            let column = x + col as i32 * empty.img.w as i32;
            if column >= canvas.w as i32 {
                break;
            }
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
        let left = at.0 - border.img.w as i32 / 2 - empty.x;
        if empty.img.w == 0 {
            return;
        }
        let row = filled.chain(std::iter::repeat(EMPTY)).take(slots);
        for (i, frame) in row.enumerate() {
            let column = left + i as i32 * empty.img.w as i32;
            if column >= canvas.w as i32 {
                break;
            }
            if frame < self.layout.round
                && let Some(Some(pip)) = self.resource.get(frame)
            {
                let x = column + pip.x;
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
mod tests;
