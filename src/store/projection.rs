//! Materialized cursor index and incremental state checkpoints.
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize)]
enum Change {
    Set(Value),
    Delete,
}
type Changes = BTreeMap<String, Change>;

pub(super) fn label(e: &Event) -> String {
    let key = match &e.effect {
        Some(Effect::Set { key, .. } | Effect::Delete { key }) => key.as_str(),
        None => "",
    };
    format!("{}\n{}\n{}\n{}/{}", e.id, e.kind, e.service, e.service, key).to_lowercase()
}

pub(super) fn change_key(state: &AppState, e: &Event) -> Option<String> {
    let (key, next) = match &e.effect {
        Some(Effect::Set { key, value }) => (key, Some(value)),
        Some(Effect::Delete { key }) => (key, None),
        None => return None,
    };
    let name = format!("{}/{}", e.service, key);
    (state.get(&name) != next).then_some(name)
}

fn stride(total: usize) -> usize {
    if total < 10_000 { 4 } else { 64 }
}

fn snapshot_digest(id: &str, cursor: usize, full: bool, payload: &[u8]) -> Vec<u8> {
    Sha256::new()
        .chain_update(id.as_bytes())
        .chain_update((cursor as u64).to_be_bytes())
        .chain_update([u8::from(full)])
        .chain_update(payload)
        .finalize()
        .to_vec()
}

pub(super) fn project(db: &Connection, id: &str, verify: bool) -> Result<usize> {
    let total: usize = db.query_row("SELECT COUNT(*) FROM events WHERE run_id=?", [id], |row| {
        row.get(0)
    })?;
    let step = stride(total);
    if !verify {
        db.execute("DELETE FROM projection WHERE run_id=?", [id])?;
        db.execute("DELETE FROM snapshots WHERE run_id=?", [id])?;
    }
    let mut state = AppState::new();
    let mut delta = Changes::new();
    let mut cursor = 0;
    let mut raw = 0usize;
    let mut compressed = 0usize;
    let mut checkpoints = 0usize;
    let mut digest = Sha256::new();
    let mut write = db.prepare(
        "INSERT INTO projection(run_id,cursor,event_id,changed,label) VALUES(?,?,?,?,?)",
    )?;
    let mut inspect = db.prepare(
        "SELECT 1 FROM projection WHERE run_id=? AND cursor=? AND event_id=?
         AND changed IS ? AND label=?",
    )?;
    let mut write_snapshot =
        db.prepare("INSERT INTO snapshots(run_id,cursor,full,payload,digest) VALUES(?,?,?,?,?)")?;
    let mut inspect_snapshot = db.prepare(
        "SELECT 1 FROM snapshots WHERE run_id=? AND cursor=? AND full=? AND payload=? AND digest=?",
    )?;
    log::scan(db, id, |item| {
        let event = item.event;
        cursor += 1;
        raw += item.raw;
        compressed += item.compressed;
        digest.update(item.digest);
        let changed = change_key(&state, event);
        let search = label(event);
        let row = params![id, cursor, event.id, changed, search];
        if verify {
            ensure!(inspect.exists(row)?, "projection mismatch at {cursor}");
        } else {
            write.execute(row)?;
        }
        apply(&mut state, event);
        if let Some(key) = changed {
            let action = match state.get(&key) {
                Some(v) => Change::Set(v.clone()),
                None => Change::Delete,
            };
            delta.insert(key, action);
        }
        if cursor % step == 0 || cursor == total {
            let full = cursor <= step || cursor % (step * 4) == 0;
            let payload = if full {
                serde_json::to_vec(&state)?
            } else {
                serde_json::to_vec(&delta)?
            };
            let hash = snapshot_digest(id, cursor, full, &payload);
            let row = params![id, cursor, full, payload, hash];
            if verify {
                ensure!(
                    inspect_snapshot.exists(row)?,
                    "snapshot mismatch at {cursor}"
                );
            } else {
                write_snapshot.execute(row)?;
            }
            delta.clear();
            checkpoints += 1;
        }
        Ok(())
    })?;
    ensure!(cursor == total, "log count mismatch");
    let hash = digest.finalize().to_vec();
    if verify {
        let valid: bool = db.query_row(
            "SELECT
            (SELECT COUNT(*) FROM projection WHERE run_id=?1)=?2 AND
            (SELECT COUNT(*) FROM snapshots WHERE run_id=?1)=?5 AND
            EXISTS(SELECT 1 FROM receipts WHERE run_id=?1 AND total=?2 AND raw_bytes=?3
            AND compressed_bytes=?4 AND checkpoints=?5 AND digest=?6)",
            params![id, total, raw, compressed, checkpoints, hash],
            |r| r.get(0),
        )?;
        ensure!(valid, "invalid projection counts or receipt");
    } else {
        let changed = db.execute(
            "INSERT INTO receipts(run_id,total,raw_bytes,compressed_bytes,checkpoints,digest)
            VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(run_id) DO UPDATE SET
            compressed_bytes=excluded.compressed_bytes, checkpoints=excluded.checkpoints
            WHERE digest=excluded.digest AND total=excluded.total AND raw_bytes=excluded.raw_bytes",
            params![id, total, raw, compressed, checkpoints, hash],
        )?;
        ensure!(changed == 1, "sealed event digest changed");
    }
    Ok(total)
}

pub(super) fn restore(
    db: &Connection,
    id: &str,
    total: usize,
    cursor: usize,
) -> Result<(AppState, usize)> {
    let step = stride(total);
    let base = if cursor >= 4 * step {
        cursor / (4 * step) * (4 * step)
    } else {
        step.min(total)
    };
    let mut state = AppState::new();
    let mut last = 0;
    if cursor > 0 && cursor >= base {
        let mut stmt = db.prepare_cached(
            "SELECT cursor,full,payload,digest FROM snapshots
            WHERE run_id=? AND cursor BETWEEN ? AND ? ORDER BY cursor",
        )?;
        let mut rows = stmt.query(params![id, base, cursor])?;
        while let Some(row) = rows.next()? {
            let pos: usize = row.get(0)?;
            let full: bool = row.get(1)?;
            let payload = row.get_ref(2)?.as_blob()?;
            let hash = row.get_ref(3)?.as_blob()?;
            ensure!(
                snapshot_digest(id, pos, full, payload) == hash,
                "snapshot checksum mismatch at {pos}"
            );
            // If a snapshot went missing, replay the remaining tail from the last
            // intact link. Never apply a delta against an unrelated base.
            let expected = if last == 0 {
                base
            } else {
                (last + step).min(total)
            };
            if pos != expected {
                break;
            }
            ensure!(full == (last == 0), "invalid snapshot type at {pos}");
            if full {
                state = serde_json::from_slice(payload)?;
            } else {
                for (key, operation) in serde_json::from_slice::<Changes>(payload)? {
                    match operation {
                        Change::Set(value) => {
                            state.insert(key, value);
                        }
                        Change::Delete => {
                            state.remove(&key);
                        }
                    }
                }
            }
            last = pos;
        }
    }
    let mut applied = last;
    while applied < cursor {
        let batch = (cursor - applied).min(256);
        for event in log::range(db, id, applied, batch)? {
            apply(&mut state, &event);
        }
        applied += batch;
    }
    Ok((state, last))
}
