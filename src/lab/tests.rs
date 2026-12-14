use super::*;
use crate::{
    clock::{Relation, relation},
    model::{Effect, Vector},
    replay::{apply, ordered},
};

fn fixture() -> Vec<Event> {
    let rows = [
        (
            "order_received",
            json!({"order_id":"order","scenario":"normal"}),
            Some(("order/order", json!({"status":"pending"}))),
        ),
        (
            "function_call",
            json!({"function":"quote","call_id":"q"}),
            None,
        ),
        (
            "variable_mutation",
            json!({"variable":"quantity"}),
            Some(("quantity", json!(2))),
        ),
        (
            "variable_mutation",
            json!({"variable":"unit_price_cents"}),
            Some(("unit_price_cents", json!(2500))),
        ),
        (
            "variable_mutation",
            json!({"variable":"discount_cents"}),
            Some(("discount_cents", json!(500))),
        ),
    ];
    rows.into_iter()
        .enumerate()
        .map(|(i, (kind, detail, effect))| {
            let n = i as u64 + 1;
            Event {
                id: format!("e{n}"),
                run_id: "root".into(),
                service: "gateway".into(),
                kind: kind.into(),
                lamport: n,
                vector: Vector::from([("gateway".into(), n)]),
                parents: if i == 0 {
                    vec![]
                } else {
                    vec![format!("e{i}")]
                },
                trace_id: "trace".into(),
                span_id: "request".into(),
                time_ms: n,
                detail,
                effect: effect.map(|(key, value)| Effect::Set {
                    key: key.into(),
                    value,
                }),
                external: false,
            }
        })
        .collect()
}

fn plan(bits: u8) -> Plan {
    Plan {
        discount_cents: if bits & 1 == 0 { 500 } else { 0 },
        api_approved: bits & 2 == 0,
        job_success: bits & 4 == 0,
        payment_first: bits & 8 != 0,
        db_success: bits & 16 == 0,
        timeout_ms: if bits & 32 == 0 { 20 } else { 10 },
        duplicate: bits & 64 != 0,
    }
}

// Enumerate two representative values for each of the seven decisions,
// including exact equality at the virtual scheduler's deadline.
#[test]
fn decision_matrix_is_deterministic_from_both_checkpoints() -> Result<()> {
    let history = fixture();
    let mut checkpoint = AppState::new();
    for event in &history[..4] {
        apply(&mut checkpoint, event);
    }
    for bits in 0..128 {
        let p = plan(bits);
        let a = Machine::run(&history, AppState::new(), 0, &p, "a")?;
        let b = Machine::run(&history, checkpoint.clone(), 4, &p, "b")?;
        assert_eq!(a.state, b.state, "{bits}");
        assert_eq!(fingerprint(&a.events)?, fingerprint(&b.events)?);
        assert_eq!(a.events, ordered(&a.events)?);
        let mut actual = AppState::new();
        let mut actors = std::collections::HashMap::new();
        for event in &a.events {
            assert!(!event.external);
            if let Some(previous) = actors.insert(&event.service, &event.vector) {
                assert_eq!(relation(previous, &event.vector), Relation::Before);
            }
            apply(&mut actual, event);
        }
        assert_eq!(a.state, actual);
        let both = p.timeout_ms == 20;
        let stock = (both || !p.payment_first) && p.db_success;
        let authorized = (both || p.payment_first) && p.api_approved;
        let captured = authorized && p.job_success;
        let complete = stock && captured && p.discount_cents == 500 && !p.duplicate;
        let cents = (5000 - p.discount_cents) * if p.duplicate { 2 } else { 1 };
        assert_eq!(actual.contains_key("inventory/reservation/order"), stock);
        assert_eq!(actual.contains_key("payment/payment/order"), authorized);
        assert_eq!(
            actual.get("payment/charged_cents").cloned(),
            captured.then(|| json!(cents))
        );
        assert_eq!(
            status(&actual),
            if complete { "complete" } else { "failed" }
        );
    }
    Ok(())
}

#[test]
fn irrelevant_rescheduling_needs_no_edit_to_reproduce_the_map() -> Result<()> {
    let history = fixture();
    let (baseline, alternative) = (plan(0), plan(8));
    let replay = |p: &Plan| Machine::run(&history, AppState::new(), 0, p, "same");
    let (a, b) = (replay(&baseline)?, replay(&alternative)?);
    assert!(divergence(&a.events, &b.events).is_some());
    assert_eq!(a.state, b.state);
    let result = minimize::minimize(&history, &baseline, &alternative, &b.state)?;
    assert_eq!(result["minimum_size"], 0);
    assert_eq!(result["sets"], json!([[]]));
    Ok(())
}

#[test]
fn failed_control_refuses_to_publish() -> Result<()> {
    let store = Store::open(":memory:")?;
    store.create_run("root", "normal")?;
    store.append_batch(&fixture())?;
    store.seal("root")?;
    let result = fork(
        &store,
        "root",
        &Request {
            cursor: 4,
            label: "bad prefix".into(),
            intervention: Intervention {
                kind: "discount_cents".into(),
                value: json!(0),
            },
        },
    );
    assert!(result.unwrap_err().to_string().contains("fidelity"));
    assert!(store.branches()?.is_empty());
    assert_eq!(store.runs()?.len(), 1);
    Ok(())
}
