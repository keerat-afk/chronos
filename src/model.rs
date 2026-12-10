use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub type Vector = BTreeMap<String, u64>;
pub type AppState = BTreeMap<String, Value>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Effect {
    Set { key: String, value: Value },
    Delete { key: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Event {
    pub id: String,
    pub run_id: String,
    pub service: String,
    pub kind: String,
    pub lamport: u64,
    pub vector: Vector,
    pub parents: Vec<String>,
    pub trace_id: String,
    pub span_id: String,
    pub time_ms: u64,
    pub detail: Value,
    pub effect: Option<Effect>,
    pub external: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub scenario: String,
    pub created_ms: u64,
    pub sealed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Finding {
    pub kind: String,
    pub summary: String,
    pub root_event: String,
    pub evidence: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayView {
    pub cursor: usize,
    pub total: usize,
    pub state: AppState,
    pub ordered_ids: Vec<String>,
    pub checkpoint_cursor: usize,
}
