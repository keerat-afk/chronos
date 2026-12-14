//! A single local payment consumer. The HTTP handler awaits an acknowledgement
//! so that the gateway can seal a complete history, including worker failures.
use super::{Clock, Context, Effect, Outcome, Service, Work, in_span};
use anyhow::{Result, anyhow};
use rusqlite::{Connection, params};
use serde_json::json;
use std::path::Path;
use std::sync::Weak;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

pub(super) struct Job {
    work: Work,
    message_id: String,
    sent: Instant,
    ack: oneshot::Sender<Result<Outcome>>,
}

pub(super) async fn dispatch(
    s: &Service,
    w: &Work,
    clock: &mut Clock,
    mut parent: Context,
) -> Result<Outcome> {
    let message_id = Uuid::new_v4().to_string();
    let mut attempt = 1;
    loop {
        let scheduled = s
            .event(
                &w.run_id,
                clock,
                &parent.trace_id,
                "task_scheduled",
                vec![parent.event_id],
                json!({"queue":"captures","message_id":message_id,"attempt":attempt,
                "order_id":w.order_id,"reads":["gateway/total_cents"]}),
                None,
                false,
            )
            .await?;
        let sent = Instant::now();
        if w.scenario == "delayed_message" {
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        let (ack, result) = oneshot::channel();
        let job = Job {
            work: Work {
                context: scheduled,
                ..w.clone()
            },
            message_id: message_id.clone(),
            sent,
            ack,
        };
        s.captures
            .send(job)
            .await
            .map_err(|_| anyhow!("capture queue closed"))?;
        let outcome = result.await??;
        clock.receive(outcome.context.lamport, &outcome.context.vector);
        if w.scenario != "duplicate" || attempt == 2 || !outcome.ok {
            return Ok(outcome);
        }
        // Redeliver the original message ID after a successful commit.
        parent = outcome.context;
        attempt += 1;
    }
}

pub(super) async fn consume(service: Weak<Service>, mut queue: mpsc::Receiver<Job>) {
    while let Some(job) = queue.recv().await {
        let Some(s) = service.upgrade() else { break };
        let result = in_span(
            "payment.capture".into(),
            &job.work.context,
            execute(&s, &job.work, &job.message_id, job.sent.elapsed()),
        )
        .await;
        // If the HTTP caller left, the capture still ran and recorded its result.
        let _ = job.ack.send(result);
    }
}

#[derive(Debug)]
enum Capture {
    Committed { records: i64, total: i64 },
    RolledBack(String),
}

fn capture(conn: &mut Connection, w: &Work, message_id: &str) -> Result<Capture> {
    let tx = conn.transaction()?;
    // Intentionally missing a unique index on message_id. A duplicate delivery
    // commits twice, letting the consumer detect a genuine ledger mismatch.
    tx.execute(
        "INSERT INTO charges(run_id,order_id,message_id,cents) VALUES(?1,?2,?3,?4)",
        params![w.run_id, w.order_id, message_id, w.total_cents],
    )?;
    if w.scenario == "job_failure" {
        let failure = tx
            .execute(
                "UPDATE charges SET cents=0 WHERE id=last_insert_rowid()",
                [],
            )
            .err()
            .ok_or_else(|| anyhow!("expected SQLite to reject a zero charge"))?;
        if failure.sqlite_error_code() != Some(rusqlite::ErrorCode::ConstraintViolation) {
            return Err(failure.into());
        }
        tx.rollback()?;
        return Ok(Capture::RolledBack(failure.to_string()));
    }
    let (records, total) = tx.query_row(
        "SELECT count(*),sum(cents) FROM charges WHERE run_id=?1 AND message_id=?2",
        params![w.run_id, message_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    tx.commit()?;
    Ok(Capture::Committed { records, total })
}

async fn execute(s: &Service, w: &Work, message_id: &str, elapsed: Duration) -> Result<Outcome> {
    let mut clock = s.receive(&w.context);
    let trace = &w.context.trace_id;
    let mut parent = s
        .event(
            &w.run_id,
            &mut clock,
            trace,
            "task_started",
            vec![w.context.event_id.clone()],
            json!({
                "queue":"captures", "message_id":message_id, "order_id":w.order_id,
                "wait_ms":elapsed.as_millis()
            }),
            None,
            true,
        )
        .await?;
    if w.scenario == "delayed_message" && elapsed > Duration::from_millis(50) {
        parent = s
            .event(
                &w.run_id,
                &mut clock,
                trace,
                "message_delayed",
                vec![parent.event_id],
                json!({
                    "message_id":message_id, "order_id":w.order_id,
                    "delay_ms":elapsed.as_millis(), "budget_ms":50
                }),
                None,
                true,
            )
            .await?;
    }

    let call_id = Uuid::new_v4().to_string();
    let call = s
        .event(
            &w.run_id,
            &mut clock,
            trace,
            "function_call",
            vec![parent.event_id],
            json!({"function":"capture","call_id":call_id,"message_id":message_id}),
            None,
            false,
        )
        .await?;
    let ledger = s.clone();
    let input = w.clone();
    let id = message_id.to_string();
    let result =
        tokio::task::spawn_blocking(move || capture(&mut ledger.db()?, &input, &id)).await??;
    let (operation, committed) = match result {
        Capture::RolledBack(message) => {
            let exception = s
                .event(
                    &w.run_id,
                    &mut clock,
                    trace,
                    "exception",
                    vec![call.event_id],
                    json!({"function":"capture","class":"SQLiteConstraint","message":message,
                    "transaction":"rolled_back","message_id":message_id,"order_id":w.order_id}),
                    None,
                    true,
                )
                .await?;
            (exception, None)
        }
        Capture::Committed { records, total } => {
            let mut reads = vec!["gateway/total_cents"];
            if records > 1 {
                reads.push("payment/charged_cents");
            }
            let write = s.event(
                &w.run_id, &mut clock, trace, "database_operation", vec![call.event_id],
                json!({
                    "operation":"INSERT charge", "transaction":"committed", "order_id":w.order_id,
                    "message_id":message_id, "records":records, "amount_cents":w.total_cents,
                    "reads":reads
                }),
                Some(Effect::Set {key:"charged_cents".into(),value:json!(total)}),
                true,
            ).await?;
            (write, Some((records, total)))
        }
    };
    let returned = s
        .event(
            &w.run_id,
            &mut clock,
            trace,
            "function_return",
            vec![operation.event_id],
            json!({"function":"capture","call_id":call_id,"ok":committed.is_some()}),
            None,
            false,
        )
        .await?;
    match committed {
        None => {
            let context = s
                .event(
                    &w.run_id,
                    &mut clock,
                    trace,
                    "job_failed",
                    vec![returned.event_id],
                    json!({"queue":"captures","message_id":message_id,"order_id":w.order_id}),
                    None,
                    false,
                )
                .await?;
            Ok(Outcome {
                ok: false,
                reason: "capture rolled back".into(),
                context,
            })
        }
        Some((records, total)) => {
            let receipt = spool(s, w, &mut clock, returned, message_id, total).await?;
            let duplicate = records > 1;
            let status = if duplicate {
                "duplicate_delivery"
            } else {
                "job_completed"
            };
            let context = s
                .event(
                    &w.run_id,
                    &mut clock,
                    trace,
                    status,
                    vec![receipt.event_id],
                    json!({
                        "queue":"captures", "order_id":w.order_id, "message_id":message_id,
                        "records":records, "actual_cents":total,"expected_cents":w.total_cents,
                        "reads":["payment/charged_cents"]
                    }),
                    None,
                    false,
                )
                .await?;
            Ok(Outcome {
                ok: !duplicate,
                reason: if duplicate {
                    "duplicate charge"
                } else {
                    "captured"
                }
                .into(),
                context,
            })
        }
    }
}

// Only a freshly created temporary receipt beside the configured service DB.
// Neither the pathname nor the payload accepts a user-supplied file or order ID.
async fn spool(
    s: &Service,
    w: &Work,
    clock: &mut Clock,
    parent: Context,
    message_id: &str,
    total: i64,
) -> Result<Context> {
    let file = format!(".chronos-{}.receipt", Uuid::new_v4());
    let path = Path::new(&s.db).with_file_name(&file);
    let mut output = tokio::fs::File::create_new(&path).await?;
    let bytes = format!("{message_id} {total}\n");
    let result = async {
        output.write_all(bytes.as_bytes()).await?;
        output.flush().await?;
        s.event(
            &w.run_id,
            clock,
            &parent.trace_id,
            "file_write",
            vec![parent.event_id],
            json!({"file":file,"bytes":bytes.len(),"reads":["payment/charged_cents"]}),
            None,
            true,
        )
        .await
    }
    .await;
    drop(output);
    tokio::fs::remove_file(&path).await?;
    s.event(
        &w.run_id,
        clock,
        &parent.trace_id,
        "file_delete",
        vec![result?.event_id],
        json!({"file":file}),
        None,
        true,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{default_total, open_db};

    fn order(scenario: &str) -> Work {
        Work {
            run_id: "run".to_string(),
            order_id: "order".to_string(),
            scenario: scenario.to_string(),
            context: Context {
                event_id: "parent".to_string(),
                lamport: 1,
                vector: Default::default(),
                trace_id: String::new(),
                span_id: String::new(),
            },
            total_cents: default_total(),
        }
    }

    #[test]
    fn same_message_commits_twice_in_the_faulty_consumer() -> Result<()> {
        let mut db = open_db(":memory:")?;
        let w = order("duplicate");
        assert!(matches!(
            capture(&mut db, &w, "m")?,
            Capture::Committed {
                records: 1,
                total: 4500
            }
        ));
        assert!(matches!(
            capture(&mut db, &w, "m")?,
            Capture::Committed {
                records: 2,
                total: 9000
            }
        ));
        let other = Work {
            run_id: "other".into(),
            ..w
        };
        assert!(matches!(
            capture(&mut db, &other, "m")?,
            Capture::Committed {
                records: 1,
                total: 4500
            }
        ));
        Ok(())
    }

    #[test]
    fn failed_capture_rolls_back_insert_without_losing_prior_commits() -> Result<()> {
        let mut db = open_db(":memory:")?;
        capture(&mut db, &order("normal"), "ok")?;
        let result = capture(&mut db, &order("job_failure"), "failed")?;
        assert!(matches!(result, Capture::RolledBack(reason) if reason.contains("CHECK")));
        let (count, id): (i64, String) =
            db.query_row("SELECT count(*),min(message_id) FROM charges", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        assert_eq!((count, id), (1, "ok".into()));
        Ok(())
    }
}
