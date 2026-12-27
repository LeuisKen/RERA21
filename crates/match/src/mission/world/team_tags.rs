//! Object tags outlive script ownership. Each team shares one set of
//! trigger latches across its members, isolated from other teams and map objects.
use super::{Battle, HashMap, Mission, RepeatMode, TagBind, TargetId, WorldEvents};
use crate::mission::TriggerInst;

#[derive(Default)]
pub(super) struct TeamTags {
    /// Authored object listeners by tag, including attached triggers in map order.
    listeners: HashMap<String, Vec<usize>>,
    instances: HashMap<u32, Instance>,
}

struct Instance {
    key: String,
    slots: std::ops::Range<usize>,
}

impl WorldEvents {
    pub(in crate::mission) fn index_team_tags(&mut self, triggers: &[TriggerInst]) {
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
                    .push(slot);
            }
        }
    }

    fn attach_member(
        &mut self,
        group: u32,
        id: u32,
        tag: &str,
        tick: u32,
        triggers: &mut Vec<TriggerInst>,
        run_order: &mut Vec<usize>,
    ) {
        let Some(listeners) = self.team_tags.listeners.get(tag) else {
            return;
        };
        let instance = self.team_tags.instances.entry(group).or_insert_with(|| {
            // The map reader terminates text at NUL. Keep runtime pulse keys
            // in a disjoint namespace without changing authored tag names.
            let key = format!("\0{group}");
            let start = triggers.len();
            for &source in listeners {
                let slot = triggers.len();
                let mut t = triggers[source].clone();
                t.timer_origin = tick;
                t.finished = false;
                t.fired_edge = false;
                t.last_executed_tick = None;
                t.execution_count = 0;
                let repeat = self.binds[source].as_ref().unwrap().repeat;
                self.binds.push(Some(TagBind {
                    tag: key.clone(),
                    repeat,
                    prototype: Some(source),
                }));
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
                triggers.push(t);
            }
            Instance {
                key,
                slots: start..triggers.len(),
            }
        });
        if self.object_tags.get(&id) == Some(&instance.key) {
            return;
        }
        // Retagging releases the previous binding, without fabricating a
        // destruction pulse. Landing an already tagged passenger is idempotent.
        if self.object_tags.insert(id, instance.key.clone()).is_some() {
            for set in self.once_all.values_mut() {
                set.remove(&TargetId::Unit(id));
            }
        }
        if let Err(pos) = self.unseen.binary_search(&id) {
            self.unseen.insert(pos, id);
        }
        for slot in instance.slots.clone() {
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
    pub(in crate::mission) fn bind_team_tags(&mut self, battle: &Battle) {
        let tick = battle.tick_count();
        self.scripted.drain_tags(|group, id, tag, transports_only| {
            if !transports_only || battle.passenger_capacity(id) > 0 {
                self.world.attach_member(
                    group,
                    id,
                    tag,
                    tick,
                    &mut self.triggers,
                    &mut self.run_order,
                );
            }
        });
    }
}
