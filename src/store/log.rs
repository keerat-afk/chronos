//! The event log is immutable. Its projections are disposable.
use super::*;
use crate::clock::{Relation, relation};
use anyhow::Context;
use rusqlite::Row;
use zstd::bulk::{Compressor, Decompressor};

const VERSION: i64 = 2;
const MAX_EVENT: usize = 16 * 1024 * 1024;
const FIELDS: &str = "e.id,e.run_id,e.clock,e.service,e.version,e.digest,e.raw_size,e.body";

pub(super) fn migrate(db: &mut Connection) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version == VERSION {
        return Ok(());
    }
    ensure!(
        version == 0 || version == 1,
        "unsupported Chronos schema {version}"
    );
    let legacy = tx.table_exists(None, "events")?;
    if legacy {
        tx.execute_batch(
            "ALTER TABLE events RENAME TO legacy_events;
            DROP TABLE snapshots;",
        )?;
    }
    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS runs(
            id TEXT PRIMARY KEY, scenario TEXT NOT NULL, created_ms INTEGER NOT NULL,
            sealed INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE events(
            id TEXT PRIMARY KEY, run_id TEXT NOT NULL REFERENCES runs(id),
            clock BLOB NOT NULL, service TEXT NOT NULL, version INTEGER NOT NULL,
            digest BLOB NOT NULL UNIQUE, raw_size INTEGER NOT NULL,
            body BLOB NOT NULL, inserted_ms INTEGER NOT NULL
        );
        CREATE INDEX chronological ON events(run_id, clock, service, id);
        CREATE TABLE branches(
            run_id TEXT PRIMARY KEY REFERENCES runs(id), metadata TEXT NOT NULL
        );
        CREATE TABLE projection(
            run_id TEXT NOT NULL REFERENCES runs(id), cursor INTEGER NOT NULL,
            event_id TEXT NOT NULL REFERENCES events(id), changed TEXT, label TEXT NOT NULL,
            PRIMARY KEY(run_id, cursor)
        ) WITHOUT ROWID;
        CREATE INDEX first_change ON projection(run_id,changed,cursor) WHERE changed IS NOT NULL;
        CREATE TABLE snapshots(
            run_id TEXT NOT NULL REFERENCES runs(id), cursor INTEGER NOT NULL,
            full INTEGER NOT NULL, payload BLOB NOT NULL, digest BLOB NOT NULL,
            PRIMARY KEY(run_id,cursor)
        ) WITHOUT ROWID;
        CREATE TABLE receipts(
            run_id TEXT PRIMARY KEY REFERENCES runs(id), total INTEGER NOT NULL,
            raw_bytes INTEGER NOT NULL, compressed_bytes INTEGER NOT NULL,
            checkpoints INTEGER NOT NULL, digest BLOB NOT NULL
        );
    ",
    )?;
    if legacy {
        // v1 deltas conflate a deleted key with a JSON null. Rebuild from the source.
        {
            let mut old = tx.prepare("SELECT id,run_id,payload,inserted_ms FROM legacy_events")?;
            let mut rows = old.query([])?;
            let mut encoder = Compressor::new(1)?;
            while let Some(row) = rows.next()? {
                let event: Event = serde_json::from_str(row.get_ref(2)?.as_str()?)?;
                ensure!(
                    event.id == row.get_ref(0)?.as_str()?
                        && event.run_id == row.get_ref(1)?.as_str()?,
                    "legacy identity mismatch"
                );
                insert(&tx, &mut encoder, &event, row.get(3)?, true)?;
            }
        }
        tx.execute_batch("DROP TABLE legacy_events")?;
        let mut stmt = tx.prepare("SELECT id FROM runs WHERE sealed=1")?;
        let mut runs = stmt.query([])?;
        while let Some(row) = runs.next()? {
            project(&tx, row.get_ref(0)?.as_str()?, false)?;
        }
    }
    tx.pragma_update(None, "user_version", VERSION)?;
    tx.commit()?;
    Ok(())
}

fn validate(event: &Event) -> Result<()> {
    ensure!(
        !event.id.is_empty()
            && !event.run_id.is_empty()
            && !event.service.is_empty()
            && event.lamport > 0,
        "invalid event fields"
    );
    ensure!(
        event.vector.get(&event.service).copied().unwrap_or(0) > 0,
        "event vector lacks local clock"
    );
    Ok(())
}

pub(super) fn insert_batch(db: &Connection, events: &[Event]) -> Result<usize> {
    let mut encoder = Compressor::new(1)?;
    let mut added = 0;
    for event in events {
        if insert(db, &mut encoder, event, now_ms(), false)? {
            added += 1;
        }
    }
    Ok(added)
}

fn insert(
    db: &Connection,
    encoder: &mut Compressor<'_>,
    event: &Event,
    at: u64,
    migrating: bool,
) -> Result<bool> {
    validate(event)?;
    let bytes = serde_json::to_vec(event)?;
    ensure!(bytes.len() <= MAX_EVENT, "event exceeds 16 MiB");
    let hash = Sha256::digest(&bytes);
    if !migrating {
        let existing: Option<Vec<u8>> = db
            .prepare_cached("SELECT digest FROM events WHERE id=?")?
            .query_row([&event.id], |row| row.get(0))
            .optional()?;
        if let Some(previous) = existing {
            ensure!(previous == hash[..], "conflicting duplicate event ID");
            return Ok(false);
        }
        ensure!(!sealed(db, &event.run_id)?, "run is sealed");
    }
    // Unsigned big-endian blobs preserve Lamport order above i64::MAX too.
    db.prepare_cached(
        "INSERT INTO events(id,run_id,clock,service,version,digest,raw_size,body,inserted_ms)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
    )?
    .execute(params![
        event.id,
        event.run_id,
        event.lamport.to_be_bytes(),
        event.service,
        VERSION,
        &hash[..],
        bytes.len(),
        encoder.compress(&bytes)?,
        at
    ])?;
    Ok(true)
}

fn decode(row: &Row<'_>, decoder: &mut Decompressor<'_>) -> Result<Event> {
    ensure!(row.get::<_, i64>(4)? == VERSION, "unsupported event schema");
    let size: usize = row.get(6)?;
    ensure!(size <= MAX_EVENT, "invalid uncompressed event size");
    let raw = decoder.decompress(row.get_ref(7)?.as_blob()?, size)?;
    ensure!(
        raw.len() == size && Sha256::digest(&raw)[..] == *row.get_ref(5)?.as_blob()?,
        "event checksum mismatch"
    );
    let event: Event = serde_json::from_slice(&raw)?;
    ensure!(
        event.id == row.get_ref(0)?.as_str()?
            && event.run_id == row.get_ref(1)?.as_str()?
            && event.lamport.to_be_bytes() == row.get_ref(2)?.as_blob()?
            && event.service == row.get_ref(3)?.as_str()?,
        "event index mismatch"
    );
    validate(&event)?;
    Ok(event)
}

pub(super) fn by_digest(db: &Connection, digest: &[u8; 32]) -> Result<Event> {
    let mut stmt = db.prepare_cached(&format!("SELECT {FIELDS} FROM events e WHERE e.digest=?"))?;
    let mut rows = stmt.query([digest])?;
    decode(
        rows.next()?.context("unknown digest")?,
        &mut Decompressor::new()?,
    )
}

pub(super) fn all(db: &Connection, id: &str) -> Result<Vec<Event>> {
    sealed(db, id)?;
    let mut stmt = db.prepare_cached(&format!(
        "SELECT {FIELDS} FROM events e WHERE e.run_id=? ORDER BY e.rowid"
    ))?;
    let mut rows = stmt.query([id])?;
    let mut decoder = Decompressor::new()?;
    let mut events = vec![];
    while let Some(row) = rows.next()? {
        events.push(decode(row, &mut decoder)?);
    }
    Ok(events)
}

pub(super) fn range(db: &Connection, id: &str, offset: usize, n: usize) -> Result<Vec<Event>> {
    if n == 0 {
        return Ok(vec![]);
    }
    let mut stmt = db.prepare_cached(&format!(
        "SELECT {FIELDS},p.cursor FROM projection p
        JOIN events e ON e.id=p.event_id AND e.run_id=p.run_id
        WHERE p.run_id=?1 AND p.cursor>?2 AND p.cursor<=?3 ORDER BY p.cursor"
    ))?;
    let mut rows = stmt.query(params![id, offset, offset + n])?;
    let mut decoder = Decompressor::new()?;
    let mut events = Vec::new();
    while let Some(row) = rows.next()? {
        ensure!(
            row.get::<_, usize>(8)? == offset + events.len() + 1,
            "projection gap"
        );
        events.push(decode(row, &mut decoder)?);
    }
    ensure!(events.len() == n, "projection incomplete");
    Ok(events)
}

/// Filter the compact labels before fetching potentially large event bodies.
/// There is no full text index. A negative search scans the run's labels.
pub(super) fn matches(
    db: &Connection,
    id: &str,
    needle: &str,
    limit: usize,
    accept: impl Fn(&Event) -> bool,
) -> Result<Vec<(usize, Event)>> {
    let mut stmt = db.prepare_cached(&format!(
        "SELECT {FIELDS},p.cursor FROM projection p
         JOIN events e ON e.id=p.event_id AND e.run_id=p.run_id
         WHERE p.run_id=? AND instr(p.label,?)>0 ORDER BY p.cursor"
    ))?;
    let mut rows = stmt.query(params![id, needle])?;
    let mut decoder = Decompressor::new()?;
    let mut result = vec![];
    while result.len() < limit {
        let Some(row) = rows.next()? else {
            break;
        };
        let event = decode(row, &mut decoder)?;
        if accept(&event) {
            result.push((row.get(8)?, event));
        }
    }
    Ok(result)
}

// Every valid edge strictly increases Lamport time. Thus the first item in the
// remaining sorted suffix must also be Kahn's least ready (clock,service,id).
pub(super) fn scan(
    db: &Connection,
    id: &str,
    mut visit: impl FnMut(EventReference<'_>) -> Result<()>,
) -> Result<()> {
    let mut decoder = Decompressor::new()?;
    let mut previous: Option<Event> = None;
    let mut stmt = db.prepare(&format!(
        "SELECT {FIELDS} FROM events e WHERE e.run_id=? ORDER BY e.clock,e.service,e.id"
    ))?;
    let mut lookup = db.prepare(&format!(
        "SELECT {FIELDS} FROM events e WHERE e.run_id=?1 AND e.id=?2"
    ))?;
    let mut rows = stmt.query([id])?;
    while let Some(row) = rows.next()? {
        let event = decode(row, &mut decoder)?;
        for parent_id in &event.parents {
            let loaded;
            let parent = match previous.as_ref().filter(|e| e.id == *parent_id) {
                Some(e) => e,
                None => {
                    let mut parents = lookup.query(params![id, parent_id])?;
                    let item = parents.next()?.with_context(|| {
                        format!("event {} has missing parent {parent_id}", event.id)
                    })?;
                    loaded = decode(item, &mut decoder)?;
                    &loaded
                }
            };
            ensure!(
                parent.lamport < event.lamport,
                "Lamport violation: {parent_id} -> {}",
                event.id
            );
            ensure!(
                relation(&parent.vector, &event.vector) == Relation::Before,
                "vector clock violation: {parent_id} -> {}",
                event.id
            );
        }
        visit(EventReference {
            event: &event,
            digest: row.get_ref(5)?.as_blob()?,
            raw: row.get(6)?,
            compressed: row.get_ref(7)?.as_blob()?.len(),
        })?;
        previous = Some(event);
    }
    Ok(())
}

pub(super) struct EventReference<'a> {
    pub event: &'a Event,
    pub digest: &'a [u8],
    pub raw: usize,
    pub compressed: usize,
}
