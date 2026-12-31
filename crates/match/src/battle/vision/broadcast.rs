//! Sight disclosed by a completed structure. Its observation ring is shared,
//! not its owner's explored terrain, orders, sensors or satellite coverage.

use super::{ObserverRings, ScreenSight, SightSource, VisionBank};
use crate::battle::{
    Battle, BattleSession, KIND_BASE, SIDE_NEUTRAL, SIDE_PLAYER, Unit, unit_grants_sight,
};
use std::collections::BTreeMap;

struct Site {
    sight: u16,
    // Two different houses can occupy the same tactical side.
    opened_by: Option<(u8, Option<u32>)>,
}

#[derive(Default)]
pub(in crate::battle) struct Broadcasts {
    sites: BTreeMap<u32, Site>,
    shared: Vec<SightSource>,
    alerts: Vec<(i32, i32, u32)>,
}

impl Broadcasts {
    pub(in crate::battle) fn bind(&mut self, id: u32, sight: Option<u16>) {
        if let Some(sight) = sight {
            // Rebinding an unchanged roster must not replay an opening.
            self.sites
                .entry(id)
                .or_insert(Site {
                    sight,
                    opened_by: None,
                })
                .sight = sight;
        } else {
            self.sites.remove(&id);
        }
    }

    /// Record the map's owners before opening triggers can transfer a site.
    /// Its sight still participates in the first observation.
    pub(in crate::battle) fn seed_owners(&mut self, battle: &Battle) {
        for (&id, site) in &mut self.sites {
            if let Some(i) = Unit::index_in_sorted(battle.units(), id)
                && battle.buildup(id).is_none()
            {
                site.opened_by = Some((battle.units()[i].side, battle.mission_house_at(i)));
            }
        }
    }

    pub(in crate::battle) fn is_empty(&self) -> bool {
        self.sites.is_empty()
    }

    pub(in crate::battle) fn observe(
        &mut self,
        battle: &Battle,
        rings: ObserverRings,
        local: &mut Vec<SightSource>,
        mut screen: Option<&mut ScreenSight>,
        mut order: Option<&mut Vec<(u64, usize)>>,
    ) {
        self.shared.clear();
        self.sites.retain(|&id, site| {
            let Some(i) = Unit::index_in_sorted(battle.units(), id) else {
                return false;
            };
            let u = &battle.units()[i];
            if u.hp <= 0 || u.kind != KIND_BASE || u.in_parasite_limbo() {
                return false;
            }
            if battle.buildup(id).is_some() {
                site.opened_by = None;
                return true;
            }
            let house = battle.mission_house(id);
            let owner = (u.side, house);
            let opened = site.opened_by.replace(owner) != Some(owner);
            let controlled = battle.player_controls_at(i);
            if opened && !controlled {
                self.alerts.push((u.x, u.y, battle.tick_count()));
            }
            // Additional controllable campaign houses retain their normal
            // diplomatic vision. Command authority is not a sight grant.
            if (battle.is_campaign() && controlled)
                || house.map_or(u.side == SIDE_NEUTRAL, |slot| battle.passive_house(slot))
                || site.sight == 0
            {
                return true;
            }
            let Some([x, y, height]) = battle.sight_origin(i) else {
                return true;
            };
            let radius = rings.radius(battle, id, Some(site.sight), height);
            if radius == 0 {
                return true;
            }
            let source = SightSource::observer(x, y, radius);
            self.shared.push(source);
            // Use the ordinary projection, including cliff tests and height.
            // The owner and anyone already sharing its sight have a source.
            if !unit_grants_sight(battle, i, u.side) {
                if let Some(visits) = order.as_deref_mut() {
                    visits.push((battle.sight_visit_order(i), local.len()));
                }
                local.push(source);
                if let Some(layer) = screen.as_deref_mut() {
                    layer.sources.push((source, height));
                }
            }
            true
        });
    }

    pub(in crate::battle) fn refresh_bank(&self, bank: &mut VisionBank, opening: bool) {
        if self.shared.is_empty() {
            return;
        }
        for (viewer, plane) in &mut bank.layers {
            // The local bank receives all its observations at the end of a
            // live step. At initialization only the dedicated sight pass runs.
            if opening || *viewer != SIDE_PLAYER {
                plane.refresh_from(&self.shared);
            }
        }
    }
}

impl BattleSession {
    /// Radar notifications for completed or captured structures, in visit
    /// order. Visibility and exploration never depend on draining this queue.
    pub fn drain_structure_announcements(&mut self) -> impl Iterator<Item = (i32, i32, u32)> + '_ {
        self.bindings.broadcasts.alerts.drain(..)
    }
}
