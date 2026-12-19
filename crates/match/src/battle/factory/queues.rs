//! Independent production FIFOs; HUD tabs: structures / defenses / infantry / vehicles / aircraft.
//! Vehicles still split land/naval as two FIFOs sharing the vehicles tab.

use std::collections::VecDeque;

use super::{Current, Job, TAB_AIRCRAFT, TAB_DEFENSES, TAB_INFANTRY, TAB_STRUCTURES, TAB_VEHICLES};

/// Visible sidebar tab count (structures / defenses / infantry / vehicles / aircraft).
pub(super) const TAB_COUNT: usize = 5;

/// Internal production FIFOs: vehicles split into land then naval; aircraft is last.
pub(super) const QUEUE_COUNT: usize = 6;

const _: () = assert!(QUEUE_COUNT == TAB_COUNT + 1);

pub(super) const Q_STRUCTURES: usize = 0;
pub(super) const Q_DEFENSES: usize = 1;
pub(super) const Q_INFANTRY: usize = 2;
pub(super) const Q_LAND: usize = 3;
pub(super) const Q_NAVAL: usize = 4;
pub(super) const Q_AIRCRAFT: usize = 5;

#[derive(Default, Clone)]
pub(super) struct TabQueue {
    pub items: VecDeque<Job>,
    pub paused: bool,
}

impl TabQueue {
    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn head(&self) -> Option<&Job> {
        self.items.front()
    }

    pub fn head_mut(&mut self) -> Option<&mut Job> {
        self.items.front_mut()
    }
}

/// HUD tab for a production queue index (land + naval both report vehicles).
pub(super) fn hud_tab(queue: usize) -> u8 {
    match queue {
        Q_STRUCTURES => TAB_STRUCTURES,
        Q_DEFENSES => TAB_DEFENSES,
        Q_INFANTRY => TAB_INFANTRY,
        Q_LAND | Q_NAVAL => TAB_VEHICLES,
        Q_AIRCRAFT => TAB_AIRCRAFT,
        _ => TAB_STRUCTURES,
    }
}

pub(super) fn queue_capacity(queue: usize, queue_capacity: usize, air_slots: usize) -> usize {
    match queue {
        Q_STRUCTURES | Q_DEFENSES => 1,
        Q_INFANTRY | Q_LAND | Q_NAVAL => queue_capacity.max(1),
        // Aircraft FIFO tracks free helipad docks (may be 0).
        Q_AIRCRAFT => air_slots,
        _ => 1,
    }
}

pub(super) fn job_to_current(job: &Job) -> Current {
    Current {
        type_id: job.type_id.clone(),
        remaining: job.remaining,
        total: job.total,
        ready: job.ready,
        w: job.w,
        h: job.h,
        water_bound: job.water_bound,
        adjacent: job.adjacent,
    }
}

/// Ready heads first (queue ascending: land before naval before air), else first non-empty head.
pub(super) fn project_current(queues: &[TabQueue; QUEUE_COUNT]) -> Option<(u8, &Job)> {
    for (qi, queue) in queues.iter().enumerate() {
        if let Some(job) = queue.head() {
            if job.ready {
                return Some((qi as u8, job));
            }
        }
    }
    for (qi, queue) in queues.iter().enumerate() {
        if let Some(job) = queue.head() {
            return Some((qi as u8, job));
        }
    }
    None
}

/// Single pass over every FIFO job. Used by BuildLimit tallies (no per-card rescan).
pub(super) fn for_each_job(queues: &[TabQueue; QUEUE_COUNT], mut visit: impl FnMut(&Job)) {
    for queue in queues {
        for job in &queue.items {
            visit(job);
        }
    }
}
