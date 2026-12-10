use crate::{
    clock::{Relation, relation},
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
            .find(|f| {
                ancestors.contains(f.id.as_str())
                    || (f.trace_id == event.trace_id
                        && f.time_ms <= event.time_ms
                        && event.time_ms - f.time_ms < 2_000)
            })
            .copied();
        findings.push(Finding {
            kind: if root.is_some() {
                "timeout_cascade"
            } else {
                "timeout"
            }
            .into(),
            summary: if let Some(f) = root {
                format!(
                    "Timeout propagated from {} {}",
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
    for i in 0..events.len() {
        for j in i + 1..events.len() {
            let (a, b) = (&events[i], &events[j]);
            let keys = match (&a.effect, &b.effect) {
                (Some(Effect::Set { key: x, .. }), Some(Effect::Set { key: y, .. })) => {
                    Some((x, y))
                }
                _ => None,
            };
            if let Some((x, y)) = keys
                && a.service == b.service
                && x == y
                && relation(&a.vector, &b.vector) == Relation::Concurrent
            {
                findings.push(Finding {
                    kind: "concurrent_write".into(),
                    summary: format!(
                        "Concurrent writes to {}/{} have no causal order",
                        a.service, x
                    ),
                    root_event: a.id.clone(),
                    evidence: vec![a.id.clone(), b.id.clone()],
                });
            }
        }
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
        if let Some(reservation) = events.iter().find(|e| {
            e.kind == "inventory_reserved"
                && e.detail.get("order_id").and_then(|v| v.as_str()) == Some(order)
        }) {
            let root = faults
                .iter()
                .find(|f| f.trace_id == event.trace_id)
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
