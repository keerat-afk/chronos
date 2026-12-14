//! Backward dynamic slices over explicit edges and declared reads.
use crate::{
    clock::{Relation, relation},
    model::{Effect, Event},
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};

pub const MAX_SLICE: usize = 4096;

pub fn write(e: &Event) -> Option<String> {
    let (Effect::Set { key, .. } | Effect::Delete { key }) = e.effect.as_ref()?;
    Some(format!("{}/{key}", e.service))
}

pub fn discrepancy(e: &Event) -> bool {
    e.detail.get("expected_cents").is_some_and(
        |expected| matches!(&e.effect,Some(Effect::Set { value, .. }) if value != expected),
    )
}

fn fault(e: &Event) -> bool {
    discrepancy(e)
        || matches!(
            e.kind.as_str(),
            "exception"
                | "network_delay"
                | "service_failure"
                | "database_failure"
                | "message_dropped"
                | "job_failed"
                | "order_total_incorrect"
                | "message_delayed"
                | "duplicate_delivery"
                | "timeout"
                | "payment_declined"
        )
}

// The most recent log row is not necessarily the writer seen by the reader.
// Retain all maximal happens-before writes. Concurrent candidates are ambiguous.
pub fn explain(events: &[Event], cursor: usize) -> Result<Value> {
    ensure!(
        (1..=events.len()).contains(&cursor),
        "choose an event in 1..={}",
        events.len()
    );
    ensure!(
        cursor <= MAX_SLICE,
        "causal slices support the first {MAX_SLICE} events"
    );
    let events = &events[..cursor];
    let index: HashMap<_, _> = events
        .iter()
        .enumerate()
        .map(|(i, e)| (e.id.as_str(), i))
        .collect();
    let mut writes: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, e) in events.iter().enumerate() {
        if let Some(key) = write(e) {
            writes.entry(key).or_default().push(i);
        }
    }
    let target = cursor - 1;
    let mut next = vec![None; cursor];
    next[target] = Some(target);
    let mut queue = VecDeque::from([target]);
    let mut edges = Vec::new();
    let mut disputed = false;
    let mut source = None;
    let mut fallback = None;
    let mut checks = 0usize;
    while let Some(i) = queue.pop_front() {
        let event = &events[i];
        if discrepancy(event)
            || (i != target
                && fault(event)
                && !matches!(event.kind.as_str(), "job_failed" | "order_total_incorrect"))
        {
            source.get_or_insert(i);
        }
        if i != target && fault(event) {
            fallback.get_or_insert(i);
        }
        let mut links = vec![];
        if let Some(reads) = event.detail["reads"].as_array() {
            for key in reads.iter().filter_map(Value::as_str) {
                let mut frontier: Vec<usize> = vec![];
                for &w in writes
                    .get(key)
                    .into_iter()
                    .flatten()
                    .rev()
                    .filter(|&&w| w < i)
                {
                    checks += 1 + frontier.len();
                    ensure!(checks <= 250_000, "read dependency budget exhausted");
                    if relation(&events[w].vector, &event.vector) != Relation::Before {
                        continue;
                    }
                    if !frontier.iter().any(|&later| {
                        relation(&events[w].vector, &events[later].vector) == Relation::Before
                    }) {
                        frontier.push(w);
                    }
                }
                let ambiguous = frontier.len() != 1;
                disputed |= ambiguous;
                for w in frontier {
                    links.push((w, if ambiguous { "candidate read" } else { "read" }));
                }
            }
        }
        for parent in &event.parents {
            if let Some(&p) = index.get(parent.as_str())
                && !links.iter().any(|(k, _)| *k == p)
            {
                links.push((p, "parent"));
            }
        }
        for (p, kind) in links {
            ensure!(edges.len() < 16_384, "dependency edge budget exhausted");
            edges.push(json!({"from":events[p].id,"to":event.id,"kind":kind}));
            if next[p].is_none() {
                next[p] = Some(i);
                queue.push_back(p);
            }
        }
    }
    let root = source.or(fallback);
    let mut node = root.unwrap_or(target);
    let mut path = vec![node];
    while node != target {
        node = next[node].expect("BFS discovery has a successor");
        path.push(node);
    }
    let evidence = path.iter().map(|&i| &events[i].id).collect::<Vec<_>>();
    let summary = if let Some(i) = root {
        let e = &events[i];
        if discrepancy(e) {
            let key = write(e).unwrap();
            let Some(Effect::Set { value, .. }) = &e.effect else {
                unreachable!()
            };
            format!(
                "{key} was {value} cents at event {}, expected {}. The shortest recorded dependency path to {} spans {} edges.",
                i + 1,
                e.detail["expected_cents"],
                events[target].kind,
                path.len() - 1
            )
        } else {
            format!(
                "{} on {} at event {} reaches {} through {} recorded dependencies.",
                e.kind,
                e.service,
                i + 1,
                events[target].kind,
                path.len() - 1
            )
        }
    } else {
        format!(
            "{} recorded {}. No earlier fault is established by the captured dependencies.",
            events[target].service, events[target].kind
        )
    };
    let mut alternatives =
        vec!["Unrecorded inputs or missing instrumentation could change the explanation."];
    if disputed {
        alternatives.push(
            "A declared read has missing or concurrent writers. Its exact origin is unknown.",
        );
    }
    if root.is_some_and(|i| discrepancy(&events[i])) {
        alternatives.push("The expected promotion may itself be incorrect. Check the pricing rule before changing the discount.");
    }
    if events[target].kind == "timeout" {
        alternatives.push("Queueing or scheduling delay may have consumed the deadline.");
    }
    let influences:Vec<_>=next.iter().enumerate().take(target).filter_map(|(i,n)|n.map(|_|json!({"cursor":i+1,"id":events[i].id,"kind":events[i].kind,"service":events[i].service}))).collect();
    Ok(
        json!({"summary":summary,"confidence":if disputed{"ambiguous"}else if root.is_some(){"supported"}else{"observation only"},"alternatives":alternatives,"evidence":evidence,"path":path.iter().map(|i|i+1).collect::<Vec<_>>(),"edges":edges,"influences":influences}),
    )
}
