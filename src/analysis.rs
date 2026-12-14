use crate::{
    clock::{Relation, relation},
    evidence::{discrepancy, write},
    model::{Effect, Event, Finding},
};
use std::collections::{HashMap, HashSet};

pub fn analyze(events: &[Event]) -> Vec<Finding> {
    let by_id: HashMap<&str, &Event> = events.iter().map(|e| (e.id.as_str(), e)).collect();
    let mut findings = Vec::new();
    let mut faults = Vec::new();
    for event in events {
        if matches!(
            event.kind.as_str(),
            "order_total_incorrect"
                | "duplicate_delivery"
                | "message_delayed"
                | "job_failed"
                | "payment_declined"
        ) {
            let root = if event.kind == "order_total_incorrect" {
                let upstream = ancestors(event, &by_id);
                events
                    .iter()
                    .find(|e| discrepancy(e) && upstream.contains(e.id.as_str()))
            } else {
                None
            };
            findings.push(Finding {
                kind: event.kind.clone(),
                summary: match event.kind.as_str() {
                    "order_total_incorrect" => format!(
                        "Order total was {} cents, expected {}. Inspect the recorded discount.",
                        event.detail["actual_cents"], event.detail["expected_cents"]
                    ),
                    "duplicate_delivery" => format!(
                        "A repeated message committed {} charges",
                        event.detail["records"]
                    ),
                    "message_delayed" => format!(
                        "Queue delay {} ms exceeded {} ms",
                        event.detail["delay_ms"], event.detail["budget_ms"]
                    ),
                    "job_failed" => "The capture job failed and its transaction rolled back".into(),
                    _ => "The payment response declined authorization".into(),
                },
                root_event: root.unwrap_or(event).id.clone(),
                evidence: root
                    .into_iter()
                    .chain([event])
                    .map(|e| e.id.clone())
                    .collect(),
            });
        }
        if matches!(
            event.kind.as_str(),
            "service_failure" | "message_dropped" | "database_failure" | "network_delay"
        ) {
            faults.push(event);
            findings.push(Finding {
                kind: event.kind.clone(),
                summary: format!(
                    "{} reported {}",
                    event.service,
                    event.kind.replace('_', " ")
                ),
                root_event: event.id.clone(),
                evidence: vec![event.id.clone()],
            });
        }
    }
    for event in events.iter().filter(|e| e.kind == "timeout") {
        let ancestors = ancestors(event, &by_id);
        let root = faults
            .iter()
            .find(|f| ancestors.contains(f.id.as_str()))
            .copied()
            .or_else(|| {
                faults
                    .iter()
                    .find(|f| {
                        f.trace_id == event.trace_id
                            && f.time_ms <= event.time_ms
                            && event.time_ms - f.time_ms < 2_000
                    })
                    .copied()
            });
        findings.push(Finding {
            kind: if root.is_some() {
                "timeout_cascade"
            } else {
                "timeout"
            }
            .into(),
            summary: if let Some(f) = root {
                format!(
                    "Timeout {} {} {}",
                    if ancestors.contains(f.id.as_str()) {
                        "follows a recorded dependency on"
                    } else {
                        "coincides with (timing only)"
                    },
                    f.service,
                    f.kind.replace('_', " ")
                )
            } else {
                "Request exceeded its deadline".into()
            },
            root_event: root.unwrap_or(event).id.clone(),
            evidence: root
                .map(|f| vec![f.id.clone(), event.id.clone()])
                .unwrap_or_else(|| vec![event.id.clone()]),
        });
    }
    // Track the maximal writers per key. A superseded writer has a later
    // witness for any future unordered conflict in a consistent clock order.
    let mut writes: HashMap<String, Vec<&Event>> = HashMap::new();
    for event in events {
        let Some(key) = write(event) else { continue };
        let frontier = writes.entry(key.clone()).or_default();
        let mut witness = None;
        frontier.retain(|other| match relation(&other.vector, &event.vector) {
            Relation::Before => false,
            Relation::Concurrent => {
                witness = Some(other.id.clone());
                true
            }
            _ => true,
        });
        if let Some(id) = witness {
            findings.push(Finding {
                kind: "concurrent_write".into(),
                summary: format!("Concurrent writes to {key} have no causal order"),
                root_event: id.clone(),
                evidence: vec![id, event.id.clone()],
            });
        }
        frontier.push(event);
    }
    for event in events.iter().filter(|e| e.kind == "order_completed") {
        let order = event
            .detail
            .get("order_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let ancestors = ancestors(event, &by_id);
        let has_inventory = events.iter().any(|e| {
            e.kind == "inventory_reserved"
                && e.detail.get("order_id").and_then(|v| v.as_str()) == Some(order)
                && ancestors.contains(e.id.as_str())
        });
        let has_payment = events.iter().any(|e| {
            e.kind == "payment_authorized"
                && e.detail.get("order_id").and_then(|v| v.as_str()) == Some(order)
                && ancestors.contains(e.id.as_str())
        });
        if !has_inventory || !has_payment {
            findings.push(Finding {
                kind: "inconsistent_state".into(),
                summary: format!(
                    "Order {} completed without causal evidence of {}",
                    order,
                    match (has_inventory, has_payment) {
                        (false, false) => "inventory or payment",
                        (false, true) => "inventory",
                        (true, false) => "payment",
                        _ => unreachable!(),
                    }
                ),
                root_event: event.id.clone(),
                evidence: vec![event.id.clone()],
            });
        }
    }
    for event in events.iter().filter(|e| e.kind == "order_failed") {
        let order = event
            .detail
            .get("order_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let key = format!("reservation/{order}");
        let last = events.iter().rev().find(|e| {
            e.service == "inventory"
                && matches!(
                    &e.effect,Some(Effect::Set{key:k,..}|Effect::Delete{key:k}) if k==&key
                )
        });
        if let Some(reservation) = last
            && matches!(&reservation.effect,Some(Effect::Set{value,..}) if value==true)
        {
            let upstream = ancestors(event, &by_id);
            let root = faults
                .iter()
                .find(|f| upstream.contains(f.id.as_str()))
                .copied()
                .unwrap_or(event);
            findings.push(Finding {
                kind: "orphaned_reservation".into(),
                summary: format!("Failed order {} retains an inventory reservation", order),
                root_event: root.id.clone(),
                evidence: vec![reservation.id.clone(), event.id.clone()],
            });
        }
    }
    findings
}

fn ancestors<'a>(event: &'a Event, by_id: &HashMap<&str, &'a Event>) -> HashSet<&'a str> {
    let mut seen = HashSet::new();
    let mut stack = event.parents.iter().map(String::as_str).collect::<Vec<_>>();
    while let Some(id) = stack.pop() {
        if seen.insert(id)
            && let Some(parent) = by_id.get(id)
        {
            stack.extend(parent.parents.iter().map(String::as_str));
        }
    }
    seen
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Vector;
    use serde_json::json;
    fn event(id: &str, kind: &str, parents: Vec<&str>) -> Event {
        Event {
            id: id.into(),
            run_id: "r".into(),
            service: "s".into(),
            kind: kind.into(),
            lamport: 1,
            vector: Vector::new(),
            parents: parents.into_iter().map(str::to_string).collect(),
            trace_id: "t".into(),
            span_id: "s".into(),
            time_ms: 0,
            detail: json!({}),
            effect: None,
            external: false,
        }
    }
    #[test]
    fn traces_timeout_to_fault() {
        let events = vec![
            event("a", "service_failure", vec![]),
            event("b", "timeout", vec!["a"]),
        ];
        let f = analyze(&events);
        assert!(
            f.iter()
                .any(|f| f.kind == "timeout_cascade" && f.root_event == "a")
        );
    }
}
