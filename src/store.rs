use crate::{
    model::{AppState, Event, ReplayView, Run},
    replay::{apply, ordered},
};
use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, from_str, to_string};
use std::{
    collections::BTreeMap,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub struct Store {
    conn: Mutex<Connection>,
    path: String,
}

fn load_events(conn: &Connection, run_id: &str) -> Result<Vec<Event>> {
    let exists: Option<i64> = conn
        .query_row("SELECT 1 FROM runs WHERE id=?1", [run_id], |r| r.get(0))
        .optional()?;
    if exists.is_none() {
        bail!("unknown run");
    }
    let mut stmt = conn.prepare("SELECT payload FROM events WHERE run_id=?1")?;
    let strings = stmt
        .query_map([run_id], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    strings.into_iter().map(|s| Ok(from_str(&s)?)).collect()
}

impl Store {
    pub fn open(path: &str) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;
          CREATE TABLE IF NOT EXISTS runs(id TEXT PRIMARY KEY, scenario TEXT NOT NULL, created_ms INTEGER NOT NULL, sealed INTEGER NOT NULL DEFAULT 0);
          CREATE TABLE IF NOT EXISTS events(id TEXT PRIMARY KEY, run_id TEXT NOT NULL REFERENCES runs(id), payload TEXT NOT NULL, inserted_ms INTEGER NOT NULL);
          CREATE INDEX IF NOT EXISTS idx_events_run ON events(run_id);
          CREATE TABLE IF NOT EXISTS snapshots(run_id TEXT NOT NULL REFERENCES runs(id), cursor INTEGER NOT NULL, full INTEGER NOT NULL, payload TEXT NOT NULL, PRIMARY KEY(run_id,cursor));")?;
        Ok(Self {
            conn: Mutex::new(conn),
            path: path.into(),
        })
    }
    pub fn create_run(&self, id: &str, scenario: &str) -> Result<Run> {
        let run = Run {
            id: id.into(),
            scenario: scenario.into(),
            created_ms: now_ms(),
            sealed: false,
        };
        self.conn.lock().unwrap().execute(
            "INSERT INTO runs(id,scenario,created_ms,sealed) VALUES(?1,?2,?3,0)",
            params![id, scenario, run.created_ms],
        )?;
        Ok(run)
    }
    pub fn runs(&self) -> Result<Vec<Run>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id,scenario,created_ms,sealed FROM runs ORDER BY created_ms DESC")?;
        Ok(stmt
            .query_map([], |r| {
                Ok(Run {
                    id: r.get(0)?,
                    scenario: r.get(1)?,
                    created_ms: r.get(2)?,
                    sealed: r.get::<_, i64>(3)? != 0,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }
    pub fn append(&self, event: &Event) -> Result<bool> {
        if event.id.is_empty()
            || event.run_id.is_empty()
            || event.service.is_empty()
            || event.lamport == 0
        {
            bail!("invalid event fields");
        }
        if event.vector.get(&event.service).copied().unwrap_or(0) == 0 {
            bail!("event vector lacks local clock");
        }
        let payload = to_string(event)?;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT payload FROM events WHERE id=?1",
                [event.id.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(previous) = existing {
            if previous == payload {
                return Ok(false);
            }
            bail!("conflicting duplicate event ID");
        }
        let sealed: Option<i64> = tx
            .query_row(
                "SELECT sealed FROM runs WHERE id=?1",
                [event.run_id.as_str()],
                |r| r.get(0),
            )
            .optional()?;
        match sealed {
            None => bail!("unknown run"),
            Some(1) => bail!("run is sealed"),
            _ => {}
        }
        tx.execute(
            "INSERT INTO events(id,run_id,payload,inserted_ms) VALUES(?1,?2,?3,?4)",
            params![event.id, event.run_id, payload, now_ms()],
        )?;
        tx.commit()?;
        Ok(true)
    }
    pub fn events(&self, run_id: &str) -> Result<Vec<Event>> {
        let conn = self.conn.lock().unwrap();
        load_events(&conn, run_id)
    }
    pub fn ordered_events(&self, run_id: &str) -> Result<Vec<Event>> {
        ordered(&self.events(run_id)?)
    }
    pub fn seal(&self, run_id: &str) -> Result<usize> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let count = tx.execute("UPDATE runs SET sealed=1 WHERE id=?1", [run_id])?;
        if count == 0 {
            bail!("unknown run");
        }
        let events = ordered(&load_events(&tx, run_id)?)?;
        tx.execute("DELETE FROM snapshots WHERE run_id=?1", [run_id])?;
        let mut state = AppState::new();
        let mut previous = AppState::new();
        for (i, event) in events.iter().enumerate() {
            apply(&mut state, event);
            let cursor = i + 1;
            if cursor % 4 == 0 || cursor == events.len() {
                let full = cursor % 16 == 0 || cursor == 4;
                let data = if full {
                    serde_json::to_value(&state)?
                } else {
                    let mut delta = BTreeMap::<String, Option<Value>>::new();
                    for key in state.keys().chain(previous.keys()) {
                        if state.get(key) != previous.get(key) {
                            delta.insert(key.clone(), state.get(key).cloned());
                        }
                    }
                    serde_json::to_value(delta)?
                };
                tx.execute(
                    "INSERT INTO snapshots(run_id,cursor,full,payload) VALUES(?1,?2,?3,?4)",
                    params![run_id, cursor, if full { 1 } else { 0 }, to_string(&data)?],
                )?;
                previous = state.clone();
            }
        }
        tx.commit()?;
        Ok(events.len())
    }
    pub fn state_at(&self, run_id: &str, cursor: usize) -> Result<ReplayView> {
        let conn = self.conn.lock().unwrap();
        let events = ordered(&load_events(&conn, run_id)?)?;
        if cursor > events.len() {
            bail!("cursor exceeds event count");
        }
        let mut state = AppState::new();
        let mut applied = 0usize;
        let mut checkpoint_cursor = 0usize;
        let full: Option<(usize,String)> = conn.query_row("SELECT cursor,payload FROM snapshots WHERE run_id=?1 AND cursor<=?2 AND full=1 ORDER BY cursor DESC LIMIT 1",params![run_id,cursor],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        if let Some((at, payload)) = full {
            state = from_str(&payload)?;
            applied = at;
            checkpoint_cursor = at;
        }
        let mut stmt = conn.prepare("SELECT cursor,payload FROM snapshots WHERE run_id=?1 AND cursor>?2 AND cursor<=?3 AND full=0 ORDER BY cursor")?;
        let deltas = stmt
            .query_map(params![run_id, applied, cursor], |r| {
                Ok((r.get::<_, usize>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (at, payload) in deltas {
            let delta: BTreeMap<String, Option<Value>> = from_str(&payload)?;
            for (key, value) in delta {
                match value {
                    Some(v) => {
                        state.insert(key, v);
                    }
                    None => {
                        state.remove(&key);
                    }
                }
            }
            applied = at;
            checkpoint_cursor = at;
        }
        drop(stmt);
        drop(conn);
        for event in &events[applied..cursor] {
            apply(&mut state, event);
        }
        Ok(ReplayView {
            cursor,
            total: events.len(),
            state,
            ordered_ids: events.iter().map(|e| e.id.clone()).collect(),
            checkpoint_cursor,
        })
    }
    pub fn bytes(&self) -> Result<u64> {
        Ok([
            self.path.clone(),
            format!("{}-wal", self.path),
            format!("{}-shm", self.path),
        ]
        .iter()
        .map(|path| std::fs::metadata(path).map(|m| m.len()).unwrap_or(0))
        .sum())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Effect, Vector};
    use serde_json::json;
    #[test]
    fn durable_snapshots_match_reduction() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let path = file.path().to_str().unwrap();
        let store = Store::open(path)?;
        store.create_run("r", "normal")?;
        for i in 1..=25 {
            let mut v = Vector::new();
            v.insert("s".into(), i);
            store.append(&Event {
                id: format!("e{i}"),
                run_id: "r".into(),
                service: "s".into(),
                kind: "set".into(),
                lamport: i,
                vector: v,
                parents: if i == 1 {
                    vec![]
                } else {
                    vec![format!("e{}", i - 1)]
                },
                trace_id: "t".into(),
                span_id: "x".into(),
                time_ms: i,
                detail: json!({}),
                effect: Some(Effect::Set {
                    key: "count".into(),
                    value: json!(i),
                }),
                external: false,
            })?;
        }
        store.append(&Event {
            id: "e26".into(),
            run_id: "r".into(),
            service: "s".into(),
            kind: "delete".into(),
            lamport: 26,
            vector: Vector::from([("s".into(), 26)]),
            parents: vec!["e25".into()],
            trace_id: "t".into(),
            span_id: "x".into(),
            time_ms: 26,
            detail: json!({}),
            effect: Some(Effect::Delete {
                key: "count".into(),
            }),
            external: false,
        })?;
        assert_eq!(store.seal("r")?, 26);
        drop(store);
        let reopened = Store::open(path)?;
        for i in 0..=25 {
            let v = reopened.state_at("r", i)?;
            assert_eq!(
                v.state.get("s/count").cloned(),
                if i == 0 { None } else { Some(json!(i)) }
            );
        }
        assert!(!reopened.state_at("r", 26)?.state.contains_key("s/count"));
        assert!(reopened.state_at("r", 27).is_err());
        Ok(())
    }
    #[test]
    fn duplicate_ids_and_delete_effect() -> Result<()> {
        let store = Store::open(":memory:")?;
        store.create_run("r", "normal")?;
        let mut first = Event {
            id: "a".into(),
            run_id: "r".into(),
            service: "s".into(),
            kind: "set".into(),
            lamport: 1,
            vector: Vector::from([("s".into(), 1)]),
            parents: vec![],
            trace_id: "t".into(),
            span_id: "x".into(),
            time_ms: 0,
            detail: json!({}),
            effect: Some(Effect::Set {
                key: "key".into(),
                value: json!(42),
            }),
            external: false,
        };
        assert!(store.append(&first)?);
        assert!(!store.append(&first)?);
        first.detail = json!({"changed":true});
        assert!(store.append(&first).is_err());
        let second = Event {
            id: "b".into(),
            run_id: "r".into(),
            service: "s".into(),
            kind: "delete".into(),
            lamport: 2,
            vector: Vector::from([("s".into(), 2)]),
            parents: vec!["a".into()],
            trace_id: "t".into(),
            span_id: "x".into(),
            time_ms: 1,
            detail: json!({}),
            effect: Some(Effect::Delete { key: "key".into() }),
            external: false,
        };
        store.append(&second)?;
        store.seal("r")?;
        let unchanged_first = Event {
            detail: json!({}),
            ..first
        };
        assert!(!store.append(&unchanged_first)?);
        assert_eq!(store.state_at("r", 1)?.state.get("s/key"), Some(&json!(42)));
        assert!(!store.state_at("r", 2)?.state.contains_key("s/key"));
        Ok(())
    }
    #[test]
    fn concurrent_append_and_seal_are_atomic() -> Result<()> {
        use std::sync::{Arc, Barrier};
        let store = Arc::new(Store::open(":memory:")?);
        store.create_run("r", "normal")?;
        let first = Event {
            id: "a".into(),
            run_id: "r".into(),
            service: "s".into(),
            kind: "set".into(),
            lamport: 1,
            vector: Vector::from([("s".into(), 1)]),
            parents: vec![],
            trace_id: "t".into(),
            span_id: "x".into(),
            time_ms: 0,
            detail: json!({}),
            effect: Some(Effect::Set {
                key: "key".into(),
                value: json!(1),
            }),
            external: false,
        };
        store.append(&first)?;
        let second = Event {
            id: "b".into(),
            lamport: 2,
            vector: Vector::from([("s".into(), 2)]),
            parents: vec!["a".into()],
            effect: Some(Effect::Set {
                key: "key".into(),
                value: json!(2),
            }),
            ..first
        };
        let barrier = Arc::new(Barrier::new(3));
        let append_store = store.clone();
        let append_barrier = barrier.clone();
        let append = std::thread::spawn(move || {
            append_barrier.wait();
            append_store.append(&second)
        });
        let seal_store = store.clone();
        let seal_barrier = barrier.clone();
        let seal = std::thread::spawn(move || {
            seal_barrier.wait();
            seal_store.seal("r")
        });
        barrier.wait();
        let inserted = append.join().unwrap().is_ok();
        let sealed_count = seal.join().unwrap()?;
        assert_eq!(sealed_count, if inserted { 2 } else { 1 });
        assert_eq!(store.state_at("r", sealed_count)?.total, sealed_count);
        assert_eq!(store.events("r")?.len(), sealed_count);
        Ok(())
    }
}
