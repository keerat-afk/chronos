use anyhow::Result;
use chronos::{
    model::{AppState, Effect, Event, Vector},
    replay::{apply, ordered},
    store::Store,
};
use proptest::prelude::*;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn event(index: u64, value: Option<Value>) -> Event {
    Event {
        id: format!("e{index}"),
        run_id: "r".to_owned(),
        service: "cart".to_owned(),
        kind: "mutation".to_owned(),
        lamport: index,
        vector: Vector::from([("cart".to_string(), index)]),
        parents: if index > 1 {
            vec![format!("e{}", index - 1)]
        } else {
            vec![]
        },
        trace_id: "trace".into(),
        span_id: "span".into(),
        time_ms: index,
        detail: json!({}),
        effect: Some(match value {
            Some(value) => Effect::Set {
                key: "amount".into(),
                value,
            },
            None => Effect::Delete {
                key: "amount".into(),
            },
        }),
        external: false,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]
    #[test]
    fn every_cursor_matches_forward_reduction(actions in proptest::collection::vec(0u8..=5,0..50)){
        let store=Store::open(":memory:").unwrap();
        store.create_run("r","test").unwrap();
        let mut events:Vec<_>=actions.iter().enumerate().map(|(i,op)|event(i as u64+1,match op{
            0=>None,1=>Some(Value::Null),2=>Some(json!({"nested":[null,true]})),_=>Some(json!(op))
        })).collect();
        events.reverse();
        store.append_batch(&events).unwrap();
        store.seal("r").unwrap();
        let ordered=ordered(&events).unwrap();
        prop_assert_eq!(&store.ordered_events("r").unwrap(),&ordered);
        let mut state=AppState::new();
        prop_assert!(store.state_fast("r",0).unwrap().state.is_empty());
        for (i,e) in ordered.iter().enumerate(){
            apply(&mut state,e);
            let result=store.state_fast("r",i+1).unwrap();
            prop_assert_eq!(&result.state,&state);
            prop_assert!(result.ordered_ids.is_empty());
        }
        let expected=actions.iter().position(|op|*op!=0).map(|i|i+1);
        prop_assert_eq!(store.first_change("r","cart/amount").unwrap(),expected);
        prop_assert!(store.verify("r").is_ok());
    }
}

#[test]
fn indexes_null_content_addressing_and_cursor_boundaries() -> Result<()> {
    let store = Store::open(":memory:")?;
    store.create_run("r", "test")?;
    let events: Vec<_> = (1..=12)
        .map(|i| {
            event(
                i,
                match i {
                    1 | 2 | 9..=12 => None,
                    3..=4 => Some(json!(0)),
                    _ => Some(Value::Null),
                },
            )
        })
        .collect();
    store.append_batch(&events)?;
    let digest: [u8; 32] = Sha256::digest(serde_json::to_vec(&events[0])?).into();
    assert_eq!(store.event_by_digest(&digest)?, events[0]);
    assert!(store.event_by_digest(&[0; 32]).is_err());
    assert_eq!(store.first_change("r", "cart/amount")?, Some(3));
    store.seal("r")?;
    assert_eq!(store.checkpoints("r")?, vec![0, 4, 8, 12]);
    assert_eq!(store.checkpoints_page("r", 2)?, vec![0, 4]);
    assert!(store.checkpoints_page("r", 0)?.is_empty());
    assert!(store.checkpoints_page("unknown", 0).is_err());
    assert_eq!(
        store.state_fast("r", 8)?.state.get("cart/amount"),
        Some(&Value::Null)
    );
    assert!(store.state_fast("r", 12)?.state.is_empty());
    assert_eq!(store.first_change("r", "cart/amount")?, Some(3));
    assert_eq!(store.first_change("r", "missing")?, None);
    assert_eq!(
        store.search("r", "CART/Amount", 1)?[0],
        (1, events[0].clone())
    );
    assert_eq!(store.search("r", "e12", 10)?[0], (12, events[11].clone()));
    assert_eq!(store.page("r", 10, usize::MAX)?, events[10..]);
    assert!(store.page("r", usize::MAX, 10)?.is_empty());
    assert_eq!(store.stats("r")?["checkpoints"], 3);
    assert_eq!(store.state_at("r", 4)?.ordered_ids.len(), 12);
    store.verify("r")?;
    Ok(())
}

#[test]
fn bad_seal_and_partial_batch_do_not_publish() -> Result<()> {
    let store = Store::open(":memory:")?;
    let e = event(1, Some(json!(1)));
    let mut bad = event(2, None);
    bad.vector.clear();
    store.create_run("r", "test")?;
    assert!(store.append_batch(&[e.clone(), bad]).is_err());
    assert_eq!(store.count("r")?, 0);
    store.append(&event(2, None))?;
    assert!(store.seal("r").is_err());
    assert!(!store.runs()?[0].sealed);
    store.append(&e)?;
    store.seal("r")?;
    store.verify("r")?;
    let branch = Event {
        id: "b".into(),
        run_id: "fork".into(),
        ..event(3, None)
    };
    let metadata = json!({"parent":"r","checkpoint":0});
    assert!(
        store
            .insert_branch("fork", "test", std::slice::from_ref(&branch), &metadata)
            .is_err()
    );
    assert!(store.branches()?.is_empty());
    assert!(store.count("fork").is_err());
    store.insert_branch(
        "fork",
        "test",
        &[Event {
            parents: vec![],
            ..branch
        }],
        &metadata,
    )?;
    assert_eq!(store.branches()?, vec![metadata]);
    store.verify("fork")?;
    Ok(())
}

#[test]
fn missing_deltas_replay_from_intact_prefix_and_reseal_repairs() -> Result<()> {
    let file = tempfile::NamedTempFile::new()?;
    let path = file.path().to_str().unwrap();
    let store = Store::open(path)?;
    store.create_run("r", "test")?;
    let events: Vec<_> = (1..=12).map(|i| event(i, Some(json!(i.min(8))))).collect();
    store.append_batch(&events)?;
    store.seal("r")?;
    let db = Connection::open(path)?;
    db.execute("DELETE FROM snapshots WHERE cursor=8", [])?;
    assert!(store.verify("r").is_err());
    assert_eq!(store.state_fast("r", 12)?.state["cart/amount"], 8);
    store.seal("r")?;
    store.verify("r")?;
    db.execute("UPDATE snapshots SET payload=x'00' WHERE cursor=4", [])?;
    assert!(store.state_fast("r", 4).is_err());
    assert!(store.verify("r").is_err());
    store.seal("r")?;
    db.execute("UPDATE projection SET changed='no' WHERE cursor=2", [])?;
    assert!(store.verify("r").is_err());
    store.seal("r")?;
    db.execute("UPDATE events SET body=x'00' WHERE id='e1'", [])?;
    assert!(store.verify("r").is_err());
    assert!(store.page("r", 0, 1).is_err());
    // A late seek only reads its own checkpoints and tail.
    assert_eq!(store.state_fast("r", 11)?.state["cart/amount"], 8);
    assert!(store.seal("r").is_err());
    Ok(())
}

#[test]
fn legacy_migration_rebuilds_deltas_and_fails_atomically_on_invalid_log() -> Result<()> {
    let file = tempfile::NamedTempFile::new()?;
    let path = file.path().to_str().unwrap();
    let db = Connection::open(path)?;
    db.execute_batch("CREATE TABLE runs(id TEXT PRIMARY KEY,scenario TEXT,created_ms INTEGER,sealed INTEGER DEFAULT 0);
    CREATE TABLE events(id TEXT PRIMARY KEY,run_id TEXT,payload TEXT,inserted_ms INTEGER);
    CREATE TABLE snapshots(run_id TEXT,cursor INTEGER,full INTEGER,payload TEXT);
    INSERT INTO runs VALUES('r','test',0,1);
    INSERT INTO snapshots VALUES('r',8,0,'{}');
    INSERT INTO events VALUES('bad','r','not JSON',0);")?;
    assert!(Store::open(path).is_err());
    db.execute("DELETE FROM events WHERE id='bad'", [])?;
    for i in 1..=8 {
        let e = event(i, Some(if i == 8 { Value::Null } else { json!(i) }));
        db.execute(
            "INSERT INTO events VALUES(?,'r',?,0)",
            params![e.id, serde_json::to_string(&e)?],
        )?;
    }
    drop(db);
    let store = Store::open(path)?;
    assert_eq!(
        store.state_fast("r", 8)?.state.get("cart/amount"),
        Some(&Value::Null)
    );
    store.verify("r")?;
    drop(store);
    let db = Connection::open(path)?;
    db.pragma_update(None, "user_version", 999)?;
    assert!(Store::open(path).is_err());
    Ok(())
}

#[test]
fn unsigned_lamport_and_simultaneous_services_match_kahn() -> Result<()> {
    let store = Store::open(":memory:")?;
    store.create_run("r", "test")?;
    let events: Vec<_> = ["z", "a", "b"]
        .into_iter()
        .map(|s| Event {
            id: s.into(),
            service: s.into(),
            vector: Vector::from([(s.into(), 1)]),
            lamport: if s == "b" { 1 } else { u64::MAX },
            ..event(1, None)
        })
        .collect();
    store.append_batch(&events)?;
    store.seal("r")?;
    assert_eq!(store.ordered_events("r")?, ordered(&events)?);
    Ok(())
}

#[test]
fn wal_recovers_commits_after_an_abrupt_writer_exit() -> Result<()> {
    const CHILD_DB: &str = "CHRONOS_TEST_CHILD_WAL_DB";
    if let Ok(path) = std::env::var(CHILD_DB) {
        let store = Store::open(&path)?;
        store.create_run("r", "test")?;
        store.append(&event(1, Some(json!(123))))?;
        // Simulate the start of a seal, then exit without running destructors or
        // committing. The committed event must survive, the seal must not.
        let db = Connection::open(&path)?;
        db.execute_batch("BEGIN IMMEDIATE; UPDATE runs SET sealed=1 WHERE id='r';")?;
        std::process::exit(73);
    }
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("crash.db");
    let status = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "wal_recovers_commits_after_an_abrupt_writer_exit",
        ])
        .env(CHILD_DB, &path)
        .status()?;
    assert_eq!(status.code(), Some(73));
    let recovered = Store::open(path.to_str().unwrap())?;
    assert_eq!(recovered.count("r")?, 1);
    assert!(!recovered.runs()?[0].sealed);
    recovered.append(&event(2, None))?;
    recovered.seal("r")?;
    recovered.verify("r")?;
    Ok(())
}

#[test]
fn large_run_seek_decodes_at_most_one_checkpoint_interval() -> Result<()> {
    let file = tempfile::NamedTempFile::new()?;
    let path = file.path().to_str().unwrap();
    let store = Store::open(path)?;
    store.create_run("r", "test")?;
    let events: Vec<_> = (1..=10_000).map(|i| event(i, Some(json!(i)))).collect();
    store.append_batch(&events)?;
    store.seal("r")?;
    let db = Connection::open(path)?;
    // Poison all event bodies except the 63-event tail [9665,9727]. This is a
    // deterministic regression guard against decoding the log on every seek.
    db.execute(
        "UPDATE events SET body=x'ff' WHERE rowid NOT BETWEEN 9665 AND 9727",
        [],
    )?;
    let view = store.state_fast("r", 9727)?;
    assert_eq!(view.checkpoint_cursor, 9664);
    assert_eq!(view.state["cart/amount"], 9727);
    assert!(view.ordered_ids.is_empty());
    assert_eq!(store.first_change("r", "cart/amount")?, Some(1));
    assert_eq!(store.page("r", 9726, 1)?[0].id, "e9727");
    assert!(store.page("r", 10, 1).is_err());
    Ok(())
}

#[test]
fn temporal_kind_lookup_confirms_exact_function_and_kind() -> Result<()> {
    let store = Store::open(":memory:")?;
    assert!(store.locate("r", "call", None).is_err());
    store.create_run("r", "test")?;
    let events: Vec<_> = ["CALL", "call", "call", "call"]
        .iter()
        .enumerate()
        .map(|(i, kind)| Event {
            kind: (*kind).into(),
            detail: json!({"function":if i==1 {"other"}else{"reserve"}}),
            ..event((i + 1) as u64, None)
        })
        .collect();
    store.append_batch(&events)?;
    for sealed in [false, true] {
        if sealed {
            store.seal("r")?;
        }
        assert_eq!(store.locate("r", "call", None)?, Some(2));
        assert_eq!(store.locate("r", "call", Some("reserve"))?, Some(3));
        assert_eq!(store.locate("r", "call", Some("Reserve"))?, None);
        assert_eq!(store.locate("r", "unknown", None)?, None);
        assert_eq!(store.search("r", "call", 2)?.len(), 2);
        assert!(store.search("r", "call", 0)?.is_empty());
    }
    Ok(())
}
