//! Stable internal event types (D34). They are recorded as lifecycle log
//! entries (`fields.event`); delivery (D41, `notify.rs`) attaches at
//! that same call for the subscribed kinds and must never block or recurse into it (I16).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    WorkerStarted,
    WorkerStopped,
    StartFailed,
    Crashed,
    Evicted,
    Restarted,
    ModeChanged,
    CooldownStarted,
    Activated,
    ActivationFailed,
    LogsCleared,
    OutputDropped,
    StorageAllowanceExceeded,
    StorageFloorCrossed,
    ResourceLimitExceeded,
    CronWakeFailed,
    CronWakeLate,
    CronWakeMissed,
    EgressBlocked,
    EgressBrokerFailed,
    BackupFailed,
}

impl Event {
    pub const ALL: [Event; 21] = [
        Event::WorkerStarted,
        Event::WorkerStopped,
        Event::StartFailed,
        Event::Crashed,
        Event::Evicted,
        Event::Restarted,
        Event::ModeChanged,
        Event::CooldownStarted,
        Event::Activated,
        Event::ActivationFailed,
        Event::LogsCleared,
        Event::OutputDropped,
        Event::StorageAllowanceExceeded,
        Event::StorageFloorCrossed,
        Event::ResourceLimitExceeded,
        Event::CronWakeFailed,
        Event::CronWakeLate,
        Event::CronWakeMissed,
        Event::EgressBlocked,
        Event::EgressBrokerFailed,
        Event::BackupFailed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Event::WorkerStarted => "app.worker_started",
            Event::WorkerStopped => "app.worker_stopped",
            Event::StartFailed => "app.start_failed",
            Event::Crashed => "app.crashed",
            Event::Evicted => "app.evicted",
            Event::Restarted => "app.restarted",
            Event::ModeChanged => "app.mode_changed",
            Event::CooldownStarted => "app.cooldown_started",
            Event::Activated => "app.activated",
            Event::ActivationFailed => "app.activation_failed",
            Event::LogsCleared => "app.logs_cleared",
            Event::OutputDropped => "app.output_dropped",
            Event::StorageAllowanceExceeded => "app.storage_allowance_exceeded",
            Event::StorageFloorCrossed => "host.storage_floor_crossed",
            Event::ResourceLimitExceeded => "app.resource_limit_exceeded",
            Event::CronWakeFailed => "app.cron_wake_failed",
            Event::CronWakeLate => "app.cron_wake_late",
            Event::CronWakeMissed => "app.cron_wake_missed",
            Event::EgressBlocked => "app.egress_blocked",
            Event::EgressBrokerFailed => "app.egress_broker_failed",
            Event::BackupFailed => "app.backup_failed",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names are a published contract: D34 lists exactly these.
    #[test]
    fn event_names_are_stable_and_documented() {
        let decisions = include_str!("../docs/internals/contract-decisions.md");
        let mut seen = std::collections::HashSet::new();
        for e in Event::ALL {
            assert!(seen.insert(e.as_str()), "duplicate {}", e.as_str());
            assert!(
                decisions.contains(&format!("`{}`", e.as_str())),
                "{} is not documented in D34",
                e.as_str()
            );
        }
    }
}
