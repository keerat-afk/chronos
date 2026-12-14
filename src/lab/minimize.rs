//! Exact cardinality minimization is affordable for this seven-decision model.
//! Never delete events. Execute each subset against the same root inputs.
use super::{Intervention, Machine, Plan};
use crate::model::{AppState, Event};
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};

pub(super) fn minimize(
    input: &[Event],
    original: &Plan,
    edited: &Plan,
    target: &AppState,
) -> Result<Value> {
    let before = serde_json::to_value(original)?;
    let after = serde_json::to_value(edited)?;
    let changes = after
        .as_object()
        .expect("plan is a struct")
        .iter()
        .filter(|(k, v)| before[k] != **v)
        .map(|(kind, value)| Intervention {
            kind: kind.clone(),
            value: value.clone(),
        })
        .collect::<Vec<_>>();
    ensure!(changes.len() <= 7, "decision budget exhausted");
    let mut trials = 0;
    for size in 0..=changes.len() {
        let mut witnesses = Vec::new();
        for mask in 0u32..1 << changes.len() {
            if mask.count_ones() as usize != size {
                continue;
            }
            let mut plan = original.clone();
            let mut selected = vec![];
            for (i, decision) in changes.iter().enumerate() {
                if (mask & (1 << i)) != 0 {
                    plan.edit(decision)?;
                    selected.push(decision);
                }
            }
            trials += 1;
            let candidate = Machine::run(input, AppState::new(), 0, &plan, "trial")?;
            if &candidate.state == target {
                witnesses.push(selected);
            }
        }
        if !witnesses.is_empty() {
            return Ok(
                json!({"predicate":"equal final state","relative_to":"root","minimum_size":size,"trials":trials,"sets":witnesses}),
            );
        }
    }
    bail!("no subset reproduced this state")
}

// Shortest explicit path from a changed decision to the outcome, in each
// execution independently. Paths are one-based cursors in the model.
pub(super) fn witness(events: &[Event], start: Option<usize>) -> Vec<usize> {
    let Some(n) = start else { return vec![] };
    if n == 0 || n > events.len() {
        return vec![];
    }
    let mut paths = vec![Vec::<usize>::new(); events.len()];
    paths[n - 1].push(n);
    for i in n..events.len() {
        if let Some(path) = events[i]
            .parents
            .iter()
            .filter_map(|id| events[..i].iter().position(|e| e.id == *id))
            .map(|p| &paths[p])
            .filter(|v| !v.is_empty())
            .min_by_key(|v| v.len())
        {
            let mut route = path.clone();
            route.push(i + 1);
            paths[i] = route;
        }
    }
    paths.pop().unwrap_or_default()
}
