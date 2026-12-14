//! Resume must validate the generator and time only new writes. Construct a
//! real, unsealed prefix identical to the first generated counter observation.
use anyhow::Result;
use chronos::{
    model::{Effect, Event, Vector},
    store::Store,
};
use serde_json::{Value, json};
use std::{
    path::Path,
    process::{Command, Output},
};

fn prefix(path: &Path, amount: usize) -> Result<()> {
    let store = Store::open(path.to_str().unwrap())?;
    store.create_run("benchmark", "synthetic")?;
    store.append(&Event {
        id: "e00000000".into(),
        run_id: "benchmark".into(),
        service: "bench".into(),
        kind: "counter".into(),
        lamport: 1,
        vector: Vector::from([("bench".into(), 1)]),
        parents: vec![],
        trace_id: "benchmark".into(),
        span_id: "benchmark".into(),
        time_ms: 101,
        detail: json!({"index":0}),
        effect: Some(Effect::Set {
            key: "counter".into(),
            value: json!(amount),
        }),
        external: false,
    })?;
    Ok(())
}
fn resume(path: &Path) -> Result<Output> {
    Ok(Command::new(env!("CARGO_BIN_EXE_chronos-bench"))
        .arg("24")
        .arg(path)
        .args(["8", "--resume"])
        .output()?)
}

#[test]
fn resumed_benchmark_counts_new_work_and_preserves_prefix() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("prefix.db");
    prefix(&path, 0)?;
    let output = resume(&path)?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(report["resumed_from"], 1);
    assert_eq!(report["new_events"], 23);
    assert_eq!(report["payload"]["events"], 24);
    assert!(
        !resume(&path)?.status.success(),
        "sealed recording accepted twice"
    );
    let store = Store::open(path.to_str().unwrap())?;
    assert_eq!(store.page("benchmark", 0, 1)?[0].time_ms, 101);
    assert_eq!(store.verify("benchmark")?["verified"], true);
    Ok(())
}

#[test]
fn refuse_foreign_counter_values_before_appending() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("unrelated.db");
    prefix(&path, 77)?;
    let output = resume(&path)?;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unexpected event"));
    let store = Store::open(path.to_str().unwrap())?;
    assert_eq!(store.count("benchmark")?, 1);
    assert!(!store.is_sealed("benchmark")?);
    Ok(())
}
