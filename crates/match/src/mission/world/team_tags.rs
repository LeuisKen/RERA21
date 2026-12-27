//! Object tags outlive script ownership. Each team shares one set of
//! trigger latches across its members, isolated from other teams and map objects.
use super::{
    Battle, CampaignEvent, HashMap, HashSet, Mission, RepeatMode, TagBind, TargetId, WorldEvents,
    conditions,
};
use crate::mission::TriggerInst;

#[derive(Default)]
pub(super) struct TeamTags {
    listeners: HashMap<String, Listeners>,
    instances: HashMap<u32, Instance>,
    group_of: HashMap<u32, u32>,
    flights: HashSet<u32>,
    retiring: Vec<u32>,
    empty: Vec<u32>,
    free: Vec<usize>,
    static_count: usize,
}

#[derive(Default)]
struct Listeners {
    // Allocate slots and arm random delays in trigger table order.
    definitions: Vec<Listener>,
    // Indices into definitions in the static tag's notification order.
    dispatch: Vec<usize>,
}

struct Listener {
    source: usize,
    initially_disabled: bool,
}

struct Instance {
    key: String,
    members: usize,
    slots: Vec<usize>,
}

impl TeamTags {
    fn release(&mut self, id: u32) -> bool {
        let Some(group) = self.group_of.remove(&id) else {
            return false;
        };
        let instance = self.instances.get_mut(&group).expect("live member");
        instance.members -= 1;
        if instance.members == 0 {
            self.empty.push(group);
        }
        true
    }
}

impl WorldEvents {
    pub(in crate::mission) fn track_tag_flight(&mut self, group: u32, active: bool) {
        if group != 0 && active {
            self.team_tags.flights.insert(group);
        } else {
            self.team_tags.flights.remove(&group);
        }
    }

    pub(in crate::mission) fn index_team_tags(&mut self, triggers: &[TriggerInst]) {
        self.team_tags.static_count = triggers.len();
        for (slot, binding) in self.binds.iter().enumerate() {
            let Some(bind) = binding else { continue };
            let t = &triggers[slot];
            // A map-wide condition with only global actions must not be run
            // once more for every reinforcement sharing the same tag.
            if t.events
                .iter()
                .any(|ev| matches!(ev.kind, 1 | 4 | 6 | 7 | 29 | 33 | 38..=44 | 48 | 49 | 59))
                || t.actions
                    .iter()
                    .any(|a| matches!(a.kind, 14 | 32 | 60..=62 | 81 | 111))
            {
                self.team_tags
                    .listeners
                    .entry(bind.tag.clone())
                    .or_default()
                    .definitions
                    .push(Listener {
                        source: slot,
                        initially_disabled: t.disabled,
                    });
            }
        }

        for pos in 0..self.live_tags.len() {
            let mut polled = false;
            let mut next = Some(self.live_tags[pos]);
            while let Some(slot) = next {
                polled |= triggers[slot]
                    .events
                    .iter()
                    .any(|ev| conditions::notice(ev.kind).is_none());
                next = self.binds[slot].as_ref().and_then(|b| b.next);
            }
            let mut next = Some(self.live_tags[pos]);
            while let Some(slot) = next {
                let bind = self.binds[slot].as_mut().expect("bound tag");
                bind.polled = polled;
                next = bind.next;
            }
        }

        // Follow the resolved chain once, before a map tag can retire.
        // A global-only listener is omitted but must not break the chain.
        for &tail in &self.live_tags {
            let tag = &self.binds[tail].as_ref().expect("bound tag").tag;
            let Some(listeners) = self.team_tags.listeners.get_mut(tag) else {
                continue;
            };
            let mut next = Some(tail);
            while let Some(source) = next {
                if let Ok(index) = listeners
                    .definitions
                    .binary_search_by_key(&source, |l| l.source)
                {
                    listeners.dispatch.push(index);
                }
                next = self.binds[source].as_ref().and_then(|b| b.next);
            }
        }
    }

    fn attach_member(
        &mut self,
        group: u32,
        id: u32,
        tag: &str,
        (tick, delays): (u32, &mut crate::mission::delays::Delays),
        triggers: &mut Vec<TriggerInst>,
        run_order: &mut Vec<usize>,
    ) {
        if self.team_tags.group_of.get(&id) == Some(&group)
            || !self.team_tags.listeners.contains_key(tag)
        {
            return;
        }
        // Reassignment is not a destruction event. A reattached passenger
        // must not reopen a target already consumed by this same instance.
        self.team_tags.release(id);
        self.team_tags.group_of.insert(id, group);
        let Some(listeners) = self.team_tags.listeners.get(tag) else {
            return;
        };
        let instance = self.team_tags.instances.entry(group).or_insert_with(|| {
            // The map reader terminates text at NUL. Keep runtime pulse keys
            // in a disjoint namespace without changing authored tag names.
            let key = format!("\0{group}");
            let mut slots = Vec::with_capacity(listeners.definitions.len());
            for listener in &listeners.definitions {
                let source = listener.source;
                let slot = self.team_tags.free.pop().unwrap_or(triggers.len());
                slots.push(slot);
                let mut t = triggers[source].clone();
                t.timer_origin = tick;
                delays.arm_random(slot, &t);
                // Enable, disable and removal belong to existing instances.
                // A later reinforcement starts from the map definition.
                t.disabled = listener.initially_disabled;
                t.destroyed = false;
                t.finished = false;
                t.last_executed_tick = None;
                t.execution_count = 0;
                let authored = self.binds[source].as_ref().expect("authored tag");
                let (repeat, polled) = (authored.repeat, authored.polled);
                let binding = Some(TagBind {
                    tag: key.clone(),
                    repeat,
                    prototype: Some(source),
                    head: slot,
                    next: None,
                    finished_at: None,
                    polled,
                    losses: None,
                });
                // Keep discrete delivery before state polls, and preserve the
                // authored order among attached triggers and their instances.
                let position = run_order.partition_point(|&i| {
                    let other = self.binds[i]
                        .as_ref()
                        .and_then(|b| b.prototype)
                        .unwrap_or(i);
                    (!triggers[i].event_driven, other) <= (!t.event_driven, source)
                });
                run_order.insert(position, slot);
                if slot == triggers.len() {
                    triggers.push(t);
                    self.binds.push(binding);
                } else {
                    triggers[slot] = t;
                    self.binds[slot] = binding;
                }
            }
            // Recycled slots need not be contiguous or follow either order.
            let mut tail = None;
            let mut head = None;
            for &index in listeners.dispatch.iter().rev() {
                let slot = slots[index];
                let bind = self.binds[slot].as_mut().expect("new team listener");
                bind.head = *head.get_or_insert(slot);
                bind.next = tail;
                tail = Some(slot);
            }
            if let Some(tail) = tail {
                self.live_tags.push(tail);
            }
            Instance {
                key,
                slots,
                members: 0,
            }
        });
        instance.members += 1;
        if self.object_tags.insert(id, instance.key.clone()).is_some() {
            for set in self.once_all.values_mut() {
                set.remove(&TargetId::Unit(id));
            }
        }
        if let Err(pos) = self.unseen.binary_search(&id) {
            self.unseen.insert(pos, id);
        }
        for &slot in &instance.slots {
            if self.binds[slot]
                .as_ref()
                .is_some_and(|b| b.repeat == RepeatMode::OnceAll)
            {
                self.once_all
                    .entry(slot)
                    .or_default()
                    .insert(TargetId::Unit(id));
            }
        }
    }
}

impl Mission {
    /// The static slot heads the contiguous group of its live team instances.
    /// Search by authored order rather than physical slot (which can be reused).
    pub(in crate::mission) fn trigger_family(&self, source: usize) -> std::ops::Range<usize> {
        let key = (!self.triggers[source].event_driven, source);
        let start = self.run_order.partition_point(|&slot| {
            let prototype = self
                .world
                .bind(slot)
                .and_then(|bind| bind.prototype)
                .unwrap_or(slot);
            (!self.triggers[slot].event_driven, prototype) < key
        });
        let mut end = start + 1;
        while let Some(&slot) = self.run_order.get(end) {
            if self.world.bind(slot).and_then(|bind| bind.prototype) != Some(source) {
                break;
            }
            end += 1;
        }
        start..end
    }

    // Defer destruction until the complete event window has been observed.
    // A flight may have no passengers on the ground between consecutive drops.
    pub(in crate::mission) fn recycle_team_tags(&mut self) {
        let tags = &mut self.world.team_tags;
        let mut retiring = std::mem::take(&mut tags.retiring);
        for id in retiring.drain(..) {
            if tags.release(id) {
                self.world.object_tags.remove(&id);
                if let Ok(pos) = self.world.unseen.binary_search(&id) {
                    self.world.unseen.remove(pos);
                }
            }
        }
        tags.retiring = retiring;
        if tags.empty.is_empty() {
            return;
        }
        let mut changed = false;
        tags.empty.retain(|group| {
            if tags
                .instances
                .get(group)
                .is_none_or(|instance| instance.members != 0)
            {
                return false;
            }
            if tags.flights.contains(group) || self.scripted.group_alive(*group) {
                return true;
            }
            let instance = tags.instances.remove(group).expect("empty group");
            for band in self
                .world
                .health_combat
                .iter_mut()
                .chain(&mut self.world.health_any)
            {
                band.remove(&instance.key);
            }
            for slot in instance.slots {
                self.world.once_all.remove(&slot);
                self.world.binds[slot] = None;
                self.triggers[slot].finished = true;
                tags.free.push(slot);
            }
            changed = true;
            false
        });
        if changed {
            self.world
                .live_tags
                .retain(|&head| self.world.binds[head].is_some());
            self.run_order
                .retain(|&slot| slot < tags.static_count || self.world.binds[slot].is_some());
        }
    }

    pub(in crate::mission) fn note_team_losses(&mut self, battle: &Battle) {
        let tags = &mut self.world.team_tags;
        if tags.group_of.is_empty() {
            return;
        }
        for &event in battle.campaign_events() {
            match event {
                CampaignEvent::Destroyed { id, .. }
                | CampaignEvent::Deleted { id }
                | CampaignEvent::Consumed { id }
                | CampaignEvent::Sold { id } => tags.retiring.push(id),
                _ => {}
            }
        }
    }

    pub(in crate::mission) fn bind_team_tags(&mut self, battle: &Battle) {
        let tick = battle.tick_count();
        self.scripted.drain_tags(|group, id, tag, transports_only| {
            if !transports_only || battle.passenger_capacity(id) > 0 {
                self.world.attach_member(
                    group,
                    id,
                    tag,
                    (tick, &mut self.delays),
                    &mut self.triggers,
                    &mut self.run_order,
                );
            }
        });
    }
}
