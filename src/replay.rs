use crate::{
    clock::{Relation, relation},
    model::{AppState, Effect, Event},
};
use anyhow::{Result, bail};
use std::collections::{BTreeSet, HashMap};

pub fn ordered(events: &[Event]) -> Result<Vec<Event>> {
    let by_id: HashMap<&str, usize> = events
        .iter()
        .enumerate()
        .map(|(i, e)| (e.id.as_str(), i))
        .collect();
    if by_id.len() != events.len() {
        bail!("duplicate event ID");
    }
    let mut degree = vec![0usize; events.len()];
    let mut children = vec![Vec::<usize>::new(); events.len()];
    for (i, event) in events.iter().enumerate() {
        let mut unique = BTreeSet::new();
        for parent in &event.parents {
            let Some(&p) = by_id.get(parent.as_str()) else {
                bail!("event {} has missing parent {}", event.id, parent);
            };
            if unique.insert(p) {
                if event.lamport <= events[p].lamport {
                    bail!("Lamport violation: {} -> {}", parent, event.id);
                }
                if relation(&events[p].vector, &event.vector) != Relation::Before {
                    bail!("vector clock violation: {} -> {}", parent, event.id);
                }
                degree[i] += 1;
                children[p].push(i);
            }
        }
    }
    let mut ready = BTreeSet::new();
    for (i, e) in events.iter().enumerate() {
        if degree[i] == 0 {
            ready.insert((e.lamport, e.service.clone(), e.id.clone(), i));
        }
    }
    let mut out = Vec::with_capacity(events.len());
    while let Some(item) = ready.pop_first() {
        let i = item.3;
        out.push(events[i].clone());
        for &child in &children[i] {
            degree[child] -= 1;
            if degree[child] == 0 {
                let e = &events[child];
                ready.insert((e.lamport, e.service.clone(), e.id.clone(), child));
            }
        }
    }
    if out.len() != events.len() {
        bail!("causal graph has a cycle");
    }
    Ok(out)
}

pub fn apply(state: &mut AppState, event: &Event) {
    match &event.effect {
        Some(Effect::Set { key, value }) => {
            state.insert(format!("{}/{}", event.service, key), value.clone());
        }
        Some(Effect::Delete { key }) => {
            state.remove(&format!("{}/{}", event.service, key));
        }
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Vector;
    use serde_json::json;
    fn e(id: &str, parent: &[&str], lamport: u64) -> Event {
        Event {
            id: id.into(),
            run_id: "r".into(),
            service: "s".into(),
            kind: "test".into(),
            lamport,
            vector: Vector::from([("s".into(), lamport)]),
            parents: parent.iter().map(|x| x.to_string()).collect(),
            trace_id: "t".into(),
            span_id: "s".into(),
            time_ms: 0,
            detail: json!({}),
            effect: None,
            external: false,
        }
    }
    #[test]
    fn topological_and_missing_parent() {
        assert_eq!(
            ordered(&[e("b", &["a"], 2), e("a", &[], 1)])
                .unwrap()
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "b"]
        );
        assert!(ordered(&[e("b", &["absent"], 2)]).is_err());
    }
    #[test]
    fn rejects_bad_clock_and_cycle() {
        assert!(ordered(&[e("a", &["b"], 1), e("b", &["a"], 2)]).is_err());
    }
    #[test]
    fn rejects_vector_violation() {
        let parent = e("a", &[], 1);
        let mut child = e("b", &["a"], 2);
        child.vector = Vector::from([("other".into(), 1)]);
        assert!(ordered(&[parent, child]).is_err());
    }
}
