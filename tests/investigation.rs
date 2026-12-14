//! Adversarial small histories for the query engine and evidence semantics.
use chronos::{
    analysis::analyze,
    capture, cql, evidence, lab,
    model::{Effect, Event, Vector},
    store::Store,
};
use serde_json::{Value, json};

fn event(n: u64, kind: &str, parents: &[u64]) -> Event {
    Event {
        id: format!("e{n}"),
        run_id: "investigate".into(),
        kind: kind.into(),
        service: "demo".into(),
        vector: Vector::from([("demo".into(), n)]),
        lamport: n,
        parents: parents.iter().map(|p| format!("e{p}")).collect(),
        trace_id: "trace".into(),
        span_id: "span".into(),
        time_ms: n,
        detail: json!({}),
        effect: None,
        external: false,
    }
}
fn write(n: u64, value: Value) -> Event {
    let mut e = event(n, "variable_mutation", &[]);
    e.effect = Some(Effect::Set {
        key: "amount".into(),
        value,
    });
    e
}

#[test]
fn queries_preserve_null_missing_and_order() -> anyhow::Result<()> {
    let store = Store::open(":memory:")?;
    store.create_run("investigate", "test")?;
    let mut call = event(2, "function_call", &[1]);
    call.detail = json!({"function":"checkout"});
    let mut error = event(4, "exception", &[2]);
    error.detail = json!({"reads":["demo/amount"]});
    let mut delete = event(5, "clear", &[4]);
    delete.effect = Some(Effect::Delete {
        key: "amount".into(),
    });
    store.append_batch(&[
        error,
        write(1, Value::Null),
        call,
        write(3, json!(99)),
        delete,
    ])?;
    store.seal("investigate")?;
    let ask = |q: &str| cql::execute(&store, "investigate", q);
    assert_eq!(ask("FIRST CHANGE \"demo/amount\"")?["cursor"], 1);
    assert_eq!(
        ask("BEFORE CALL \"checkout\"")?["state"],
        json!({"demo/amount":null})
    );
    assert_eq!(ask("BEFORE 1")?["state"], json!({}));
    assert_eq!(ask("STATE AT 3")?["state"]["demo/amount"], 99);
    assert_eq!(ask("PRECEDING EXCEPTION")?["events"][2]["cursor"], 3);
    assert_eq!(ask("PRECEDING 1")?["events"], json!([]));
    assert_eq!(ask("INFLUENCES 4")?["influences"][2]["id"], "e3");
    let delta = ask("DIFF 1 5")?;
    assert_eq!(delta["changes"][0]["before_present"], true);
    assert_eq!(delta["changes"][0]["after_present"], false);
    assert_eq!(ask("BRANCHES")?, json!([]));
    assert_eq!(ask("FIRST CHANGE \"demo/nothing\"")?["cursor"], Value::Null);
    for q in [
        "BEFORE 0",
        "STATE AT 6",
        "PRECEDING 0",
        "INFLUENCES 0",
        "BEFORE CALL \"unknown\"",
    ] {
        assert!(ask(q).is_err(), "{q}");
    }
    assert!(
        lab::fork(
            &store,
            "investigate",
            &lab::Request {
                cursor: 0,
                label: "unsupported".into(),
                intervention: lab::Intervention {
                    kind: "job_success".into(),
                    value: json!(true)
                }
            }
        )
        .is_err()
    );
    assert!(store.branches()?.is_empty());
    Ok(())
}

#[test]
fn incomparable_writers_are_marked_ambiguous() -> anyhow::Result<()> {
    let mut a = write(1, json!(1));
    let mut b = write(2, json!(2));
    a.vector.insert("a".into(), 1);
    b.vector.insert("b".into(), 1);
    let mut reader = event(3, "function_return", &[]);
    reader.vector.insert("a".into(), 1);
    reader.vector.insert("b".into(), 1);
    reader.detail = json!({"reads":["demo/amount"]});
    let events = [a, b, reader];
    let result = evidence::explain(&events, 3)?;
    assert_eq!(result["confidence"], "ambiguous");
    assert_eq!(result["edges"].as_array().unwrap().len(), 2);
    assert!(
        result["edges"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["kind"] == "candidate read")
    );
    assert_eq!(analyze(&events)[0].kind, "concurrent_write");
    Ok(())
}

#[test]
fn data_edges_shorten_paths_and_time_is_not_an_edge() -> anyhow::Result<()> {
    let mut mutation = write(1, json!(0));
    mutation.detail = json!({"expected_cents":500});
    let mut returned = event(4, "function_return", &[3]);
    returned.detail = json!({"reads":["demo/amount"]});
    let events = [
        mutation,
        event(2, "step", &[1]),
        event(3, "step", &[2]),
        returned,
        event(5, "order_failed", &[4]),
    ];
    assert_eq!(evidence::explain(&events, 5)?["path"], json!([1, 4, 5]));
    let pair = [event(1, "network_delay", &[]), event(2, "timeout", &[])];
    assert!(
        analyze(&pair)
            .iter()
            .any(|f| f.summary.contains("timing only"))
    );
    assert_eq!(evidence::explain(&pair, 2)?["edges"], json!([]));
    Ok(())
}

#[test]
fn capture_policy_precedes_storage() -> anyhow::Result<()> {
    let mut e = write(1, json!({"apiKey":"fake","x":"a@example.org"}));
    let allow = ["demo".to_string()];
    assert!(capture::prepare(&mut e, &[]).is_err());
    capture::prepare(&mut e, &allow)?;
    assert!(!serde_json::to_string(&e)?.contains("fake"));
    assert!(!serde_json::to_string(&e)?.contains("@"));
    e.detail = json!({"schema_version":88});
    assert!(capture::prepare(&mut e, &allow).is_err());
    e.kind = "file_write".into();
    e.detail = json!({"file":"../example"});
    assert!(capture::prepare(&mut e, &allow).is_err());
    Ok(())
}

#[test]
fn final_reservation_effect_controls_the_orphan_finding() {
    let mut failed = event(1, "order_failed", &[]);
    failed.detail = json!({"order_id":"o"});
    let mut late = event(2, "inventory_reserved", &[]);
    late.service = "inventory".into();
    late.detail = failed.detail.clone();
    late.effect = Some(Effect::Set {
        key: "reservation/o".into(),
        value: json!(true),
    });
    let mut events = vec![failed, late];
    assert!(
        analyze(&events)
            .iter()
            .any(|f| f.kind == "orphaned_reservation")
    );
    let mut released = event(3, "reservation_released", &[2]);
    released.service = "inventory".into();
    released.effect = Some(Effect::Delete {
        key: "reservation/o".into(),
    });
    events.push(released);
    assert!(
        !analyze(&events)
            .iter()
            .any(|f| f.kind == "orphaned_reservation")
    );
}

#[test]
fn sealed_queries_and_branch_provenance_fail_closed() -> anyhow::Result<()> {
    let file = tempfile::NamedTempFile::new()?;
    let store = Store::open(file.path().to_str().unwrap())?;
    store.create_run("investigate", "test")?;
    store.append(&event(1, "recorded", &[]))?;
    assert!(cql::execute(&store, "investigate", "STATE AT 1").is_err());
    assert!(lab::compare(&store, "investigate", "investigate").is_err());
    store.seal("investigate")?;
    let mut branch = event(2, "recorded", &[]);
    branch.run_id = "fork".into();
    store.insert_branch(
        "fork",
        "experiment",
        &[branch],
        &json!({"id":"fork","parent_id":"investigate"}),
    )?;
    let db = rusqlite::Connection::open(file.path())?;
    db.execute("UPDATE branches SET metadata='{}' WHERE run_id='fork'", [])?;
    assert!(lab::verify(&store, "fork").is_err());
    db.execute("DELETE FROM branches WHERE run_id='fork'", [])?;
    assert!(lab::verify(&store, "fork").is_err());
    assert!(lab::verify(&store, "investigate").is_ok());
    Ok(())
}
