//! Run events (02 §6.1, 07 §4): what a run streams to the operator. Port of the event names and
//! the wire shape of `jobs/events.py`; persisting and publishing them is `heimdall-jobs`'.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The stored event types (`EVENT_TYPES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventType {
    JobStatus,
    RunStatus,
    Progress,
    Result,
    Evidence,
    Entity,
    NeedsHuman,
    Log,
    WaitingForInput,
    Geoint,
}

impl EventType {
    pub const ALL: [EventType; 10] = [
        EventType::JobStatus,
        EventType::RunStatus,
        EventType::Progress,
        EventType::Result,
        EventType::Evidence,
        EventType::Entity,
        EventType::NeedsHuman,
        EventType::Log,
        EventType::WaitingForInput,
        EventType::Geoint,
    ];

    /// The name stored in `run_event.type` and sent on the wire.
    pub const fn as_str(self) -> &'static str {
        match self {
            EventType::JobStatus => "job_status",
            EventType::RunStatus => "run_status",
            EventType::Progress => "progress",
            EventType::Result => "result",
            EventType::Evidence => "evidence",
            EventType::Entity => "entity",
            EventType::NeedsHuman => "needs_human",
            EventType::Log => "log",
            EventType::WaitingForInput => "waiting_for_input",
            EventType::Geoint => "geoint",
        }
    }

    /// A stored name; anything else is `unknown event type …`, as `add_event` refuses it.
    pub fn parse(name: &str) -> Result<Self, String> {
        Self::ALL.into_iter().find(|t| t.as_str() == name).ok_or_else(|| format!("unknown event type {name}"))
    }
}

/// The Redis channel a job's events are published on.
pub fn channel(job_id: &str) -> String {
    format!("job:{job_id}")
}

/// An event as published and as the SSE stream sends it (`to_wire`). `ts` is ISO 8601 with `Z`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireEvent {
    pub id: i64,
    pub job_id: String,
    pub run_id: Option<String>,
    pub adapter: Option<String>,
    #[serde(rename = "type")]
    pub event_type: EventType,
    pub ts: String,
    pub payload: Map<String, Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_names_are_the_stored_names() {
        let names: Vec<&str> = EventType::ALL.iter().map(|t| t.as_str()).collect();
        assert_eq!(
            names,
            [
                "job_status",
                "run_status",
                "progress",
                "result",
                "evidence",
                "entity",
                "needs_human",
                "log",
                "waiting_for_input",
                "geoint"
            ]
        );
        for t in EventType::ALL {
            assert_eq!(serde_json::to_value(t).unwrap(), t.as_str());
            assert_eq!(EventType::parse(t.as_str()), Ok(t));
        }
        assert_eq!(EventType::parse("nope"), Err("unknown event type nope".to_owned()));
        assert_eq!(channel("01J"), "job:01J");
    }
}
