//! What the player has found out about each object. One notice serves event 4
//! on the tag of the object and event 5 on its house.
//!
//! An object is noticed once: when it enters a visible cell, or when the map
//! opens around it. An object that is visible without a notice becomes known
//! as well, and its triggers have then missed the event.
use std::collections::HashSet;

use super::{Battle, Mission, RepeatMode, TargetId, WorldEvents, normalize};
use crate::battle::{MAX_MAP_AXIS, MapMarker};

/// Why the host looks at the objects.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Survey {
    /// Tick zero. The scenario places its objects without events.
    Opening,
    /// Once per step, against the sight of the previous step.
    Step,
    /// Right before a feed, which comes earlier in the step than its survey.
    /// It finds what the last sight has opened and what has moved since.
    BeforeFeed,
    /// Objects that a trigger of this step has placed.
    Placed,
    /// An action has opened a part of the map.
    Reveal,
    /// A satellite or a crate has opened the map without any notice.
    Feed,
}

/// How an object appears to the player at this moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Glimpse {
    Hidden,
    /// Visible, but the opening of its cell does not report the object.
    Unreported,
    Reported,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MarkerState {
    Hidden,
    BeforeFeed,
    Known,
}

struct Marker {
    origin: [i32; 2],
    foundation: [i32; 2],
    owner: Option<usize>,
    tag: String,
    state: MarkerState,
}

#[derive(Default)]
pub(super) struct Discovery {
    markers: Vec<Marker>,
    /// Whether any trigger waits for event 4.
    watched: bool,
    known: HashSet<u32>,
    /// Objects whose arrival has already been surveyed in the step before.
    placed: Vec<u32>,
    /// Reports from before a feed. The tags hear them in the survey of the step.
    early: Vec<u32>,
}

impl WorldEvents {
    pub(in crate::mission) fn watch_discovery(&mut self) {
        self.discovery.watched = true;
    }

    /// A sourced kill reveals its victim, known or not.
    pub(super) fn report(&mut self, id: u32) {
        if let Some(tag) = self.object_tags.get(&id) {
            self.discovered
                .entry(tag.clone())
                .or_default()
                .push(TargetId::Unit(id));
        }
    }
}

impl Mission {
    /// A map marker retains its object tag but never enters combat or pathfinding.
    pub(crate) fn register_markers(&mut self, markers: Vec<MapMarker>) {
        for marker in markers {
            let tag = normalize(&marker.tag);
            if tag.is_empty()
                || !marker
                    .foundation
                    .iter()
                    .all(|axis| (1..=MAX_MAP_AXIS).contains(axis))
                || !marker
                    .origin
                    .iter()
                    .all(|axis| (0..MAX_MAP_AXIS).contains(axis))
            {
                continue;
            }
            let owner = self.house_pop_index.get(&normalize(&marker.owner)).copied();
            let id = self.world.discovery.markers.len();
            for (idx, bind) in self.world.binds.iter().enumerate() {
                if let Some(bind) = bind
                    && bind.repeat == RepeatMode::OnceAll
                    && bind.tag == tag
                {
                    self.world
                        .once_all
                        .entry(idx)
                        .or_default()
                        .insert(TargetId::Marker(id));
                }
            }
            self.world.discovery.markers.push(Marker {
                origin: marker.origin,
                foundation: marker.foundation,
                owner,
                tag,
                state: MarkerState::Hidden,
            });
        }
    }

    /// Static markers use the same opening, reveal and feed rules as buildings.
    pub(crate) fn discover_markers(
        &mut self,
        survey: Survey,
        visible: impl Fn([i32; 2], [i32; 2]) -> bool,
    ) {
        if survey == Survey::Placed || (!self.world.discovery.watched && !self.awaits_house()) {
            return;
        }
        for id in 0..self.world.discovery.markers.len() {
            let marker = &self.world.discovery.markers[id];
            match marker.state {
                MarkerState::Known => continue,
                MarkerState::BeforeFeed if survey != Survey::Step => continue,
                MarkerState::BeforeFeed => {}
                MarkerState::Hidden => {
                    if !visible(marker.origin, marker.foundation) {
                        continue;
                    }
                    let owner = marker.owner;
                    self.world.discovery.markers[id].state = MarkerState::Known;
                    if survey == Survey::Feed || (owner.is_some() && owner == self.basic_player_idx)
                    {
                        continue;
                    }
                    if let Some(slot) = owner {
                        self.discover_house(slot);
                    }
                    match survey {
                        Survey::Opening => continue,
                        Survey::BeforeFeed => {
                            self.world.discovery.markers[id].state = MarkerState::BeforeFeed;
                            continue;
                        }
                        _ => {}
                    }
                }
            }
            let marker = &mut self.world.discovery.markers[id];
            marker.state = MarkerState::Known;
            self.world
                .discovered
                .entry(marker.tag.clone())
                .or_default()
                .push(TargetId::Marker(id));
        }
    }

    /// Survey the objects that the player does not know yet. `glimpse` takes
    /// the roster index and whether the object has just entered its cell.
    /// Returns whether a tag received event 4.
    pub(crate) fn discover(
        &mut self,
        battle: &Battle,
        survey: Survey,
        glimpse: impl Fn(usize, bool) -> Glimpse,
    ) -> bool {
        if !self.world.discovery.watched && !self.awaits_house() {
            return false;
        }
        let player = self.basic_player_idx;
        if survey == Survey::Step {
            for id in std::mem::take(&mut self.world.discovery.early) {
                self.world.report(id);
            }
            // The player loses track of a foreign object that leaves the map.
            for (_, rider) in battle.passengers() {
                if self.owner_by_unit.get(&rider.id) != player.as_ref() {
                    self.world.discovery.known.remove(&rider.id);
                }
            }
        }
        for (i, unit) in battle.units().iter().enumerate() {
            let id = unit.id;
            if unit.hp <= 0 || unit.in_parasite_limbo() || self.world.discovery.known.contains(&id)
            {
                continue;
            }
            let world = &mut self.world;
            let (mut arrived, mut moved) = (false, false);
            match survey {
                Survey::Step | Survey::BeforeFeed => {
                    // The positions of the step before. The step moves them on.
                    let before = match survey {
                        Survey::Step => &world.next_pos,
                        _ => &world.prev_pos,
                    };
                    match before.get(&id) {
                        Some(&cell) => moved = cell != (unit.x, unit.y),
                        None => arrived = !world.discovery.placed.contains(&id),
                    }
                }
                Survey::Placed if world.prev_pos.contains_key(&id) => continue,
                Survey::Placed => {
                    arrived = true;
                    world.discovery.placed.push(id);
                }
                Survey::Opening | Survey::Reveal | Survey::Feed => {}
            }
            let seen = glimpse(i, moved);
            if seen == Glimpse::Hidden {
                continue;
            }
            world.discovery.known.insert(id);
            let owner = self.owner_by_unit.get(&id).copied();
            if survey == Survey::Feed || (owner.is_some() && owner == player) {
                continue;
            }
            // An arrival in sight shows the house. Only its tag stays silent.
            if (arrived || seen == Glimpse::Reported)
                && let Some(slot) = owner
            {
                self.discover_house(slot);
            }
            if !arrived && seen == Glimpse::Reported {
                match survey {
                    Survey::Opening => {}
                    Survey::BeforeFeed => self.world.discovery.early.push(id),
                    _ => self.world.report(id),
                }
            }
        }
        if survey == Survey::Step {
            self.world.discovery.placed.clear();
        }
        !self.world.discovered.is_empty()
    }
}
