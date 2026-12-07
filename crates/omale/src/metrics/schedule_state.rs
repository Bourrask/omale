//! Schedule health classification, kept pure (no clock, no database) to be
//! tested on its own.

use std::time::{Duration, SystemTime};

#[derive(Debug, Clone)]
pub struct ScheduleClaim {
    pub slot: SystemTime,
    pub finished: bool,
    pub failed: bool,
    /// Since the last heartbeat (or the claim, before the first one).
    pub heartbeat_age: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleState {
    /// Timing `off`.
    Off,
    Ok,
    Running,
    /// Unfinished, heartbeat older than [`crate::schedule::STALE_AFTER`].
    Stuck,
    /// A slot came due (after `boot`) with no claim for it.
    Overdue,
    /// The latest finished run failed.
    Failing,
}

/// `due` is the latest slot that should have
/// started by now (slot instant plus a grace period in the past), `None`
/// for timing `off`; `boot` is when this host started — a slot due before
/// it is not held against the schedule (a first deploy starts from the
/// next slot, and catch-up covers the rest).
pub fn schedule_state(
    due: Option<SystemTime>,
    boot: SystemTime,
    latest: Option<&ScheduleClaim>,
) -> ScheduleState {
    let Some(due) = due else {
        return ScheduleState::Off;
    };
    if let Some(c) = latest {
        if !c.finished {
            return if c.heartbeat_age > crate::schedule::STALE_AFTER {
                ScheduleState::Stuck
            } else {
                ScheduleState::Running
            };
        }
    }
    let claimed_through = latest.map(|c| c.slot);
    if due >= boot && claimed_through.is_none_or(|slot| slot < due) {
        return ScheduleState::Overdue;
    }
    match latest {
        Some(c) if c.failed => ScheduleState::Failing,
        _ => ScheduleState::Ok,
    }
}
