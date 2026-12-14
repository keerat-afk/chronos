//! SQLite log and replay projection. Cursors count applied events. Page offsets
//! count skipped events. All public reads validate that the run exists.
mod log;
mod projection;

use crate::{
    model::{AppState, Effect, Event, ReplayView, Run},
    replay::{apply, ordered},
};
use anyhow::{Context, Result, ensure};
use projection::project;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Each instance serializes access to a single connection. The HTTP layer runs
/// these synchronous methods on blocking workers.
pub struct Store {
    conn: Mutex<Connection>,
    path: String,
}

fn sealed(db: &Connection, id: &str) -> Result<bool> {
    db.prepare_cached("SELECT sealed FROM runs WHERE id=?")?
        .query_row([id], |row| row.get(0))
        .optional()?
        .context("unknown run")
}

fn total(db: &Connection, id: &str) -> Result<usize> {
    let sql = if sealed(db, id)? {
        "SELECT total FROM receipts WHERE run_id=?"
    } else {
        "SELECT COUNT(*) FROM events WHERE run_id=?"
    };
    Ok(db.prepare_cached(sql)?.query_row([id], |row| row.get(0))?)
}

fn seal(db: &Connection, id: &str) -> Result<usize> {
    ensure!(
        db.execute("UPDATE runs SET sealed=1 WHERE id=?", [id])? == 1,
        "unknown run"
    );
    project(db, id, false)
}

impl Store {
    pub fn open(path: &str) -> Result<Self> {
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA foreign_keys=ON;
             PRAGMA synchronous=FULL;
             PRAGMA cache_size=-16384;",
        )?;
        log::migrate(&mut conn)?;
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

    /// Publish a complete, verified projection and its provenance atomically.
    pub fn insert_branch(
        &self,
        id: &str,
        scenario: &str,
        events: &[Event],
        metadata: &Value,
    ) -> Result<()> {
        ensure!(
            events.iter().all(|e| e.run_id == id),
            "branch event identity mismatch"
        );
        let mut db = self.conn.lock().unwrap();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO runs(id,scenario,created_ms) VALUES(?,?,?)",
            params![id, scenario, now_ms()],
        )?;
        ensure!(
            log::insert_batch(&tx, events)? == events.len(),
            "duplicate branch event"
        );
        seal(&tx, id)?;
        tx.execute(
            "INSERT INTO branches(run_id,metadata) VALUES(?,?)",
            params![id, serde_json::to_string(metadata)?],
        )?;
        tx.commit()?;
        Ok(())
    }
    pub fn is_sealed(&self, id: &str) -> Result<bool> {
        sealed(&self.conn.lock().unwrap(), id)
    }

    /// The run key is authoritative, even if the JSON has been damaged.
    pub fn branch(&self, id: &str) -> Result<Option<Value>> {
        let db = self.conn.lock().unwrap();
        let (kind,raw):(String,Option<String>)=db.query_row(
            "SELECT r.scenario,b.metadata FROM runs r LEFT JOIN branches b ON r.id=b.run_id WHERE r.id=?",
            [id],|row|Ok((row.get(0)?,row.get(1)?)))?;
        let meta = raw
            .as_deref()
            .map(serde_json::from_str::<Value>)
            .transpose()?;
        if kind == "experiment" {
            let m = meta.as_ref().context("missing experiment metadata")?;
            ensure!(
                m["id"] == id && m["parent_id"].as_str().is_some_and(|p| p != id),
                "invalid branch identity"
            );
        }
        Ok(meta)
    }
    pub fn branches(&self) -> Result<Vec<Value>> {
        let db = self.conn.lock().unwrap();
        let mut stmt = db.prepare("SELECT metadata FROM branches ORDER BY rowid")?;
        let mut rows = stmt.query([])?;
        let mut entries = vec![];
        while let Some(row) = rows.next()? {
            entries.push(serde_json::from_str(row.get_ref(0)?.as_str()?)?);
        }
        Ok(entries)
    }
    /// Identical redelivery is a no-op even after a run seals.
    pub fn append(&self, event: &Event) -> Result<bool> {
        Ok(self.append_batch(std::slice::from_ref(event))? == 1)
    }
    /// One transaction for the entire batch. Returns the number of new events.
    pub fn append_batch(&self, events: &[Event]) -> Result<usize> {
        let mut db = self.conn.lock().unwrap();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let added = log::insert_batch(&tx, events)?;
        tx.commit()?;
        Ok(added)
    }
    /// Look up SHA-256 of the compact JSON encoding of the complete event.
    pub fn event_by_digest(&self, digest: &[u8; 32]) -> Result<Event> {
        log::by_digest(&self.conn.lock().unwrap(), digest)
    }
    /// Validate and visit a consistent history in cursor order without allocating a
    /// Vec<Event>. The callback runs under the connection lock and must not re-enter Store.
    pub fn visit_ordered(
        &self,
        id: &str,
        mut visit: impl FnMut(&Event) -> Result<()>,
    ) -> Result<()> {
        let db = self.conn.lock().unwrap();
        sealed(&db, id)?;
        log::scan(&db, id, |item| visit(item.event))
    }
    pub fn events(&self, id: &str) -> Result<Vec<Event>> {
        log::all(&self.conn.lock().unwrap(), id)
    }
    pub fn ordered_events(&self, id: &str) -> Result<Vec<Event>> {
        self.page(id, 0, usize::MAX)
    }
    /// Validate the immutable source log and replace its derived projection.
    /// Re-sealing requires the same ordered event digest.
    pub fn seal(&self, id: &str) -> Result<usize> {
        let mut db = self.conn.lock().unwrap();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let count = seal(&tx, id)?;
        tx.commit()?;
        Ok(count)
    }
    pub fn count(&self, id: &str) -> Result<usize> {
        total(&self.conn.lock().unwrap(), id)
    }
    /// Indexed cursor range on sealed runs. A live run still sorts in memory.
    pub fn page(&self, id: &str, offset: usize, limit: usize) -> Result<Vec<Event>> {
        let db = self.conn.lock().unwrap();
        if !sealed(&db, id)? {
            return Ok(ordered(&log::all(&db, id)?)?
                .into_iter()
                .skip(offset)
                .take(limit)
                .collect());
        }
        let n = total(&db, id)?.saturating_sub(offset).min(limit);
        log::range(&db, id, offset, n)
    }
    pub fn search(&self, id: &str, q: &str, limit: usize) -> Result<Vec<(usize, Event)>> {
        let db = self.conn.lock().unwrap();
        let needle = q.to_lowercase();
        if !sealed(&db, id)? {
            return Ok(ordered(&log::all(&db, id)?)?
                .into_iter()
                .enumerate()
                .filter(|(_, event)| projection::label(event).contains(&needle))
                .take(limit)
                .map(|(i, e)| (i + 1, e))
                .collect());
        }
        log::matches(&db, id, &needle, limit, |_| true)
    }
    /// One-based cursor for an exact kind, optionally constrained by detail.function.
    pub fn locate(&self, id: &str, kind: &str, function: Option<&str>) -> Result<Option<usize>> {
        let db = self.conn.lock().unwrap();
        let accept = |event: &Event| {
            event.kind == kind
                && function
                    .is_none_or(|f| event.detail.get("function").and_then(Value::as_str) == Some(f))
        };
        if !sealed(&db, id)? {
            return Ok(ordered(&log::all(&db, id)?)?
                .iter()
                .position(accept)
                .map(|i| i + 1));
        }
        let needle = format!("\n{}\n", kind.to_lowercase());
        Ok(log::matches(&db, id, &needle, 1, accept)?
            .pop()
            .map(|(pos, _)| pos))
    }
    /// First actual change to a fully-qualified service/key, ignoring no-op writes.
    pub fn first_change(&self, id: &str, key: &str) -> Result<Option<usize>> {
        let db = self.conn.lock().unwrap();
        if !sealed(&db, id)? {
            let mut state = AppState::new();
            for (i, event) in ordered(&log::all(&db, id)?)?.iter().enumerate() {
                if projection::change_key(&state, event).as_deref() == Some(key) {
                    return Ok(Some(i + 1));
                }
                apply(&mut state, event);
            }
            return Ok(None);
        }
        let mut stmt = db.prepare_cached(
            "SELECT cursor FROM projection WHERE run_id=? AND changed=? ORDER BY cursor LIMIT 1",
        )?;
        Ok(stmt.query_row(params![id, key], |r| r.get(0)).optional()?)
    }
    pub fn checkpoints(&self, id: &str) -> Result<Vec<usize>> {
        self.checkpoints_page(id, usize::MAX)
    }
    /// Return a bounded prefix including the implicit empty state at cursor zero.
    pub fn checkpoints_page(&self, id: &str, limit: usize) -> Result<Vec<usize>> {
        let db = self.conn.lock().unwrap();
        sealed(&db, id)?;
        if limit == 0 {
            return Ok(vec![]);
        }
        let mut stmt =
            db.prepare("SELECT cursor FROM snapshots WHERE run_id=? ORDER BY cursor LIMIT ?")?;
        let mut checkpoints = vec![0];
        let available = (limit - 1).min(i64::MAX as usize);
        for row in stmt.query_map(params![id, available], |r| r.get::<_, usize>(0))? {
            checkpoints.push(row?);
        }
        Ok(checkpoints)
    }
    pub fn stats(&self, id: &str) -> Result<Value> {
        let db = self.conn.lock().unwrap();
        let sealed = sealed(&db, id)?;
        let sql = if sealed {
            "SELECT total,raw_bytes,compressed_bytes,checkpoints FROM receipts WHERE run_id=?"
        } else {
            "SELECT COUNT(*),COALESCE(SUM(raw_size),0),COALESCE(SUM(length(body)),0),0 FROM events WHERE run_id=?"
        };
        Ok(db.query_row(sql, [id], |r| {
            Ok(json!({
                "events":r.get::<_,usize>(0)?,
                "raw_bytes":r.get::<_,usize>(1)?,
                "compressed_bytes":r.get::<_,usize>(2)?,
                "checkpoints":r.get::<_,usize>(3)?,
                "sealed":sealed
            }))
        })?)
    }
    /// Recompute all sealed event, ordering, change-index and checkpoint invariants.
    pub fn verify(&self, id: &str) -> Result<Value> {
        let db = self.conn.lock().unwrap();
        ensure!(sealed(&db, id)?, "verification requires a sealed run");
        let count = project(&db, id, true)?;
        let digest: String = db.query_row(
            "SELECT lower(hex(digest)) FROM receipts WHERE run_id=?",
            [id],
            |row| row.get(0),
        )?;
        Ok(json!({"ok":true,"verified":true,"events":count,"schema":2,"log_sha256":digest}))
    }
    /// Include every ordered ID for callers of the original replay API.
    pub fn state_at(&self, id: &str, cursor: usize) -> Result<ReplayView> {
        self.restore(id, cursor, true)
    }
    /// Restore state without materializing an ordered ID list. Use page for IDs.
    pub fn state_fast(&self, id: &str, cursor: usize) -> Result<ReplayView> {
        self.restore(id, cursor, false)
    }
    fn restore(&self, id: &str, cursor: usize, include_ids: bool) -> Result<ReplayView> {
        let db = self.conn.lock().unwrap();
        let total = total(&db, id)?;
        ensure!(cursor <= total, "cursor exceeds event count");
        let mut ordered_ids = vec![];
        let (state, checkpoint_cursor) = if sealed(&db, id)? {
            if include_ids {
                let mut stmt =
                    db.prepare("SELECT event_id FROM projection WHERE run_id=? ORDER BY cursor")?;
                ordered_ids = stmt
                    .query_map([id], |r| r.get(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                ensure!(ordered_ids.len() == total, "projection incomplete");
            }
            projection::restore(&db, id, total, cursor)?
        } else {
            let events = ordered(&log::all(&db, id)?)?;
            let mut state = AppState::new();
            for event in &events[..cursor] {
                apply(&mut state, event);
            }
            if include_ids {
                ordered_ids = events.into_iter().map(|e| e.id).collect();
            }
            (state, 0)
        };
        Ok(ReplayView {
            cursor,
            total,
            state,
            ordered_ids,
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
    use crate::model::Vector;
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
