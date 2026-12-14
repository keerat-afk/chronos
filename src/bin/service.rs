use anyhow::{Result, anyhow};
use axum::{Json, Router, extract::State, http::StatusCode, routing::post};
use chronos::{
    clock::Clock,
    model::{Effect, Event, Vector},
    store::now_ms,
};
use opentelemetry::{
    global,
    trace::{Span, SpanContext, SpanId, TraceContextExt, TraceFlags, TraceId, TraceState, Tracer},
};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    panic::Location,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::sync::{Barrier, mpsc};
use uuid::Uuid;

#[path = "service/jobs.rs"]
mod jobs;

#[derive(Clone)]
struct Service {
    name: String,
    engine: String,
    inventory: String,
    payment: String,
    db: String,
    client: reqwest::Client,
    race_barriers: Arc<Mutex<HashMap<String, Arc<Barrier>>>>,
    captures: mpsc::Sender<jobs::Job>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Context {
    event_id: String,
    lamport: u64,
    vector: Vector,
    trace_id: String,
    span_id: String,
}
#[derive(Clone, Serialize, Deserialize)]
struct Work {
    run_id: String,
    order_id: String,
    scenario: String,
    context: Context,
    #[serde(default = "default_total")]
    total_cents: i64,
}
#[derive(Serialize, Deserialize)]
struct Outcome {
    ok: bool,
    reason: String,
    context: Context,
}
#[derive(Deserialize)]
struct Start {
    scenario: String,
}
tokio::task_local! { static ACTIVE_SPAN_ID: String; }

// Embed only the two demo sources. No caller-supplied path is ever opened.
fn source(site: &Location<'_>) -> Value {
    static MAIN: OnceLock<Vec<&str>> = OnceLock::new();
    static JOBS: OnceLock<Vec<&str>> = OnceLock::new();
    let (file, lines) = if site.file().ends_with("jobs.rs") {
        (
            "src/bin/service/jobs.rs",
            JOBS.get_or_init(|| include_str!("service/jobs.rs").lines().collect()),
        )
    } else {
        (
            "src/bin/service.rs",
            MAIN.get_or_init(|| include_str!("service.rs").lines().collect()),
        )
    };
    let index = site.line() as usize - 1;
    let start = index.saturating_sub(7);
    json!({"file":file,"line":site.line(),"start_line":start + 1,
        "snippet":lines[start..(index + 6).min(lines.len())].join("\n")})
}

impl Service {
    // track_caller on an async fn loses the call site. Capture it synchronously.
    #[track_caller]
    #[expect(
        clippy::too_many_arguments,
        reason = "recorder call names every protocol field explicitly"
    )]
    fn event<'a>(
        &'a self,
        run: &'a str,
        clock: &'a mut Clock,
        trace: &'a str,
        kind: &'a str,
        parents: Vec<String>,
        mut detail: Value,
        effect: Option<Effect>,
        external: bool,
    ) -> impl Future<Output = Result<Context>> + 'a {
        detail["source"] = source(Location::caller());
        async move {
            detail["thread_id"] = json!(format!("{:?}", std::thread::current().id()));
            detail["task_id"] = json!(tokio::task::try_id().map(|id| id.to_string()));
            clock.tick();
            let id = Uuid::new_v4().to_string();
            let span_id = ACTIVE_SPAN_ID
                .try_with(Clone::clone)
                .map_err(|_| anyhow!("missing active OpenTelemetry span"))?;
            let event = Event {
                id: id.clone(),
                run_id: run.into(),
                service: self.name.clone(),
                kind: kind.into(),
                lamport: clock.lamport,
                vector: clock.vector.clone(),
                parents,
                trace_id: trace.into(),
                span_id: span_id.clone(),
                time_ms: now_ms(),
                detail,
                effect,
                external,
            };
            let mut delivered = false;
            for attempt in 0..3 {
                match self
                    .client
                    .post(format!("{}/api/events", self.engine))
                    .json(&event)
                    .send()
                    .await
                {
                    Ok(response) if response.status().is_success() => {
                        delivered = true;
                        break;
                    }
                    Ok(response) if response.status().is_client_error() => {
                        return Err(anyhow!("event rejected: {}", response.text().await?));
                    }
                    _ => {
                        tokio::time::sleep(Duration::from_millis(20 * (attempt + 1))).await;
                    }
                }
            }
            if !delivered {
                return Err(anyhow!("event delivery failed after three attempts"));
            }
            Ok(Context {
                event_id: id,
                lamport: clock.lamport,
                vector: clock.vector.clone(),
                trace_id: trace.into(),
                span_id,
            })
        }
    }
    fn receive(&self, remote: &Context) -> Clock {
        let mut c = Clock::new(&self.name);
        c.receive(remote.lamport, &remote.vector);
        c.vector
            .insert(format!("{}#{}", self.name, Uuid::new_v4().simple()), 1);
        c
    }
    fn db(&self) -> Result<Connection> {
        connect(&self.db)
    }
}

fn connect(path: &str) -> Result<Connection> {
    let c = Connection::open(path)?;
    c.busy_timeout(Duration::from_secs(3))?;
    Ok(c)
}

fn open_db(path: &str) -> Result<Connection> {
    let c = connect(path)?;
    c.execute_batch(
        "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS stock(run_id TEXT PRIMARY KEY, quantity INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS payments(
                 run_id TEXT, order_id TEXT, status TEXT, PRIMARY KEY(run_id,order_id)
             );
             CREATE TABLE IF NOT EXISTS charges(
                 id INTEGER PRIMARY KEY, run_id TEXT NOT NULL, order_id TEXT NOT NULL,
                 message_id TEXT NOT NULL, cents INTEGER NOT NULL CHECK(cents > 0)
             );
             CREATE INDEX IF NOT EXISTS charges_by_message ON charges(run_id,message_id);",
    )?;
    Ok(c)
}

const UNIT_PRICE: i64 = 2_500;
const UNITS_PER_BOX: i64 = 2;
const PROMOTION: i64 = 500;
fn default_total() -> i64 {
    UNITS_PER_BOX * UNIT_PRICE - PROMOTION
}

async fn quote(
    s: &Service,
    run: &str,
    clock: &mut Clock,
    start: &Context,
    scenario: &str,
) -> Result<(i64, Context)> {
    let trace = &start.trace_id;
    let call_id = Uuid::new_v4().to_string();
    let call = s
        .event(
            run,
            clock,
            trace,
            "function_call",
            vec![start.event_id.clone()],
            json!({"function":"quote","call_id":call_id}),
            None,
            false,
        )
        .await?;
    let quantity = UNITS_PER_BOX;
    let units = s
        .event(
            run,
            clock,
            trace,
            "variable_mutation",
            vec![call.event_id],
            json!({"function":"quote","variable":"quantity","unit":"widgets per box"}),
            Some(Effect::Set {
                key: "quantity".into(),
                value: json!(quantity),
            }),
            false,
        )
        .await?;
    let unit_price_cents = UNIT_PRICE;
    let price = s
        .event(
            run,
            clock,
            trace,
            "variable_mutation",
            vec![units.event_id.clone()],
            json!({"function":"quote","variable":"unit_price_cents"}),
            Some(Effect::Set {
                key: "unit_price_cents".into(),
                value: json!(unit_price_cents),
            }),
            false,
        )
        .await?;
    // Controlled promotion bug. The reconciliation check uses the independently agreed price.
    let discount_cents = if scenario == "wrong_total" {
        0
    } else {
        PROMOTION
    };
    let discount = s
        .event(
            run,
            clock,
            trace,
            "variable_mutation",
            vec![price.event_id.clone()],
            json!({"function":"quote","variable":"discount_cents","expected_cents":PROMOTION}),
            Some(Effect::Set {
                key: "discount_cents".into(),
                value: json!(discount_cents),
            }),
            false,
        )
        .await?;
    let total_cents = quantity * unit_price_cents - discount_cents;
    let total = s
        .event(
            run,
            clock,
            trace,
            "variable_mutation",
            vec![units.event_id, price.event_id, discount.event_id],
            json!({"function":"quote","variable":"total_cents",
            "reads":["gateway/quantity","gateway/unit_price_cents","gateway/discount_cents"]}),
            Some(Effect::Set {
                key: "total_cents".into(),
                value: json!(total_cents),
            }),
            false,
        )
        .await?;
    let result = s
        .event(
            run,
            clock,
            trace,
            "function_return",
            vec![total.event_id],
            json!({
                "function":"quote", "call_id":call_id,
                "value":total_cents, "reads":["gateway/total_cents"]
            }),
            None,
            false,
        )
        .await?;
    Ok((total_cents, result))
}

async fn gateway(
    State(s): State<Arc<Service>>,
    Json(input): Json<Start>,
) -> Result<Json<Value>, (StatusCode, String)> {
    run_gateway(s, input).await.map(Json).map_err(internal)
}
async fn run_gateway(s: Arc<Service>, input: Start) -> Result<Value> {
    let tracer = global::tracer("chronos-demo");
    let mut span = tracer.start("gateway.order");
    let trace_id = span.span_context().trace_id().to_string();
    let span_id = span.span_context().span_id().to_string();
    let result = ACTIVE_SPAN_ID
        .scope(span_id, run_gateway_inner(s, input, trace_id))
        .await;
    span.end();
    result
}
async fn run_gateway_inner(s: Arc<Service>, input: Start, trace_id: String) -> Result<Value> {
    let scenario = input.scenario;
    if ![
        "normal",
        "latency",
        "outage",
        "drop",
        "database",
        "race",
        "inconsistent",
        "wrong_total",
        "duplicate",
        "delayed_message",
        "job_failure",
    ]
    .contains(&scenario.as_str())
    {
        return Err(anyhow!("unknown scenario"));
    }
    let run: Value = s
        .client
        .post(format!("{}/api/runs", s.engine))
        .json(&json!({"scenario":scenario}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let run_id = run["id"]
        .as_str()
        .ok_or_else(|| anyhow!("missing run ID"))?
        .to_string();
    let order_id = Uuid::new_v4().simple().to_string()[..8].to_string();
    let mut clock = Clock::new("gateway");
    let start = s
        .event(
            &run_id,
            &mut clock,
            &trace_id,
            "order_received",
            vec![],
            json!({"order_id":order_id,"scenario":scenario}),
            Some(Effect::Set {
                key: format!("order/{order_id}"),
                value: json!({"status":"pending"}),
            }),
            false,
        )
        .await?;
    let (total_cents, quoted) = quote(&s, &run_id, &mut clock, &start, &scenario).await?;
    let inventory_send = s
        .event(
            &run_id,
            &mut clock,
            &trace_id,
            "message_send_attempt",
            vec![quoted.event_id.clone()],
            json!({"to":"inventory","order_id":order_id,"boxes":1}),
            None,
            true,
        )
        .await?;
    let payment_send = s
        .event(
            &run_id,
            &mut clock,
            &trace_id,
            "message_send_attempt",
            vec![quoted.event_id.clone()],
            json!({"to":"payment","order_id":order_id,"total_cents":total_cents,"reads":["gateway/total_cents"]}),
            None,
            true,
        )
        .await?;
    let race_send = if scenario == "race" {
        Some(
            s.event(
                &run_id,
                &mut clock,
                &trace_id,
                "message_send_attempt",
                vec![quoted.event_id.clone()],
                json!({"to":"inventory","order_id":order_id,"worker":2}),
                None,
                true,
            )
            .await?,
        )
    } else {
        None
    };
    let inventory_work = Work {
        total_cents,
        run_id: run_id.clone(),
        order_id: order_id.clone(),
        scenario: scenario.clone(),
        context: inventory_send.clone(),
    };
    let payment_work = Work {
        total_cents,
        run_id: run_id.clone(),
        order_id: order_id.clone(),
        scenario: scenario.clone(),
        context: payment_send.clone(),
    };
    let inv_future = call(&s, &s.inventory, inventory_work);
    let race_future = async {
        if let Some(context) = &race_send {
            Some(
                call(
                    &s,
                    &s.inventory,
                    Work {
                        total_cents,
                        run_id: run_id.clone(),
                        order_id: order_id.clone(),
                        scenario: scenario.clone(),
                        context: context.clone(),
                    },
                )
                .await,
            )
        } else {
            None
        }
    };
    let pay_future = async {
        if scenario == "drop" {
            let mut drop_clock = s.receive(&payment_send);
            let event = s
                .event(
                    &run_id,
                    &mut drop_clock,
                    &trace_id,
                    "message_dropped",
                    vec![payment_send.event_id.clone()],
                    json!({"to":"payment","order_id":order_id}),
                    None,
                    true,
                )
                .await?;
            Ok::<_, anyhow::Error>(Outcome {
                ok: false,
                reason: "message dropped".into(),
                context: event,
            })
        } else {
            call(&s, &s.payment, payment_work).await
        }
    };
    let (inv, pay, inv2) = tokio::join!(inv_future, pay_future, race_future);
    let mut outcomes = Vec::new();
    let mut results = vec![
        ("inventory", inv, &inventory_send),
        ("payment", pay, &payment_send),
    ];
    if let (Some(result), Some(sent)) = (inv2, race_send.as_ref()) {
        results.push(("inventory", result, sent));
    }
    for (name, result, sent) in results {
        match result {
            Ok(outcome) => {
                clock.receive(outcome.context.lamport, &outcome.context.vector);
                let received = s
                    .event(
                        &run_id,
                        &mut clock,
                        &trace_id,
                        if outcome.reason == "message dropped" {
                            "delivery_failed"
                        } else {
                            "message_received"
                        },
                        vec![sent.event_id.clone(), outcome.context.event_id.clone()],
                        json!({"from":name,"ok":outcome.ok,"reason":outcome.reason}),
                        None,
                        true,
                    )
                    .await?;
                outcomes.push((outcome.ok, received.event_id));
            }
            Err(err) => {
                let (timed_out, message) = match err.downcast::<reqwest::Error>() {
                    Ok(err) => (err.is_timeout(), err.without_url().to_string()),
                    Err(err) => (false, err.to_string()),
                };
                let mut detail = json!({"service":name,"error":message,"order_id":order_id});
                if timed_out {
                    detail["deadline_ms"] = json!(deadline_ms(&scenario, name == "inventory"));
                    // No worker response arrived. Its delay cannot be a recorded parent.
                    detail["evidence"] = json!("timing_only");
                }
                let timeout = s
                    .event(
                        &run_id,
                        &mut clock,
                        &trace_id,
                        if timed_out {
                            "timeout"
                        } else {
                            "service_failure"
                        },
                        vec![sent.event_id.clone()],
                        detail,
                        None,
                        true,
                    )
                    .await?;
                outcomes.push((false, timeout.event_id));
            }
        }
    }
    if total_cents != default_total() {
        let bad_quote = s
            .event(
                &run_id,
                &mut clock,
                &trace_id,
                "order_total_incorrect",
                outcomes.iter().map(|x| x.1.clone()).collect(),
                json!({
                    "order_id":order_id, "expected_cents":default_total(),
                    "actual_cents":total_cents, "reads":["gateway/total_cents"]
                }),
                None,
                false,
            )
            .await?;
        outcomes.push((false, bad_quote.event_id));
    }
    let success = outcomes.iter().all(|x| x.0);
    let completed = success || scenario == "inconsistent";
    let final_kind = if completed {
        "order_completed"
    } else {
        "order_failed"
    };
    s.event(
        &run_id,
        &mut clock,
        &trace_id,
        final_kind,
        outcomes.iter().map(|x| x.1.clone()).collect(),
        json!({"order_id":order_id,"scenario":scenario}),
        Some(Effect::Set {
            key: format!("order/{order_id}"),
            value: json!({"status":if completed {"complete"} else {"failed"}}),
        }),
        false,
    )
    .await?;
    if scenario == "latency" {
        let mut late_recorded = false;
        for _ in 0..40 {
            let history: Vec<Event> = s
                .client
                .get(format!("{}/api/runs/{run_id}/events", s.engine))
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            if history.iter().any(|e| {
                e.service == "inventory"
                    && e.kind == "function_return"
                    && e.detail.get("order_id").and_then(Value::as_str) == Some(order_id.as_str())
            }) {
                late_recorded = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if !late_recorded {
            return Err(anyhow!(
                "late inventory result was not recorded before sealing"
            ));
        }
    }
    s.client
        .post(format!("{}/api/runs/{run_id}/seal", s.engine))
        .send()
        .await?
        .error_for_status()?;
    Ok(json!({"run_id":run_id,"order_id":order_id,"success":success,"completed":completed}))
}

fn deadline_ms(scenario: &str, inventory: bool) -> u64 {
    if scenario == "latency" && inventory {
        300
    } else {
        3000
    }
}

async fn call(s: &Service, url: &str, work: Work) -> Result<Outcome> {
    let budget_ms = deadline_ms(&work.scenario, url == s.inventory);
    Ok(s.client
        .post(format!("{url}/work"))
        .json(&work)
        .timeout(Duration::from_millis(budget_ms))
        .send()
        .await?
        .error_for_status()?
        .json::<Outcome>()
        .await?)
}

async fn worker(
    State(s): State<Arc<Service>>,
    Json(work): Json<Work>,
) -> Result<Json<Outcome>, (StatusCode, String)> {
    // Preserve late worker effects after a gateway deadline closes the request.
    tokio::spawn(run_worker(s, work))
        .await
        .map_err(|e| internal(e.into()))?
        .map(Json)
        .map_err(internal)
}
async fn run_worker(s: Arc<Service>, work: Work) -> Result<Outcome> {
    let context = work.context.clone();
    in_span(
        format!("{}.work", s.name),
        &context,
        run_worker_inner(s, work),
    )
    .await
}

async fn in_span<T>(
    name: String,
    context: &Context,
    task: impl Future<Output = Result<T>>,
) -> Result<T> {
    let parent = SpanContext::new(
        TraceId::from_hex(&context.trace_id)?,
        SpanId::from_hex(&context.span_id)?,
        TraceFlags::SAMPLED,
        true,
        TraceState::default(),
    );
    let parent_context = opentelemetry::Context::new().with_remote_span_context(parent);
    let tracer = global::tracer("chronos-demo");
    let mut span = tracer.start_with_context(name, &parent_context);
    let span_id = span.span_context().span_id().to_string();
    let result = ACTIVE_SPAN_ID.scope(span_id, task).await;
    span.end();
    result
}
async fn run_worker_inner(s: Arc<Service>, work: Work) -> Result<Outcome> {
    let mut clock = s.receive(&work.context);
    let trace = &work.context.trace_id;
    let received = s
        .event(
            &work.run_id,
            &mut clock,
            trace,
            "message_received",
            vec![work.context.event_id.clone()],
            json!({"from":"gateway","order_id":work.order_id}),
            None,
            true,
        )
        .await?;
    let call_id = Uuid::new_v4().to_string();
    let call = s
        .event(
            &work.run_id,
            &mut clock,
            trace,
            "function_call",
            vec![received.event_id],
            json!({"function":s.name,"call_id":call_id,"order_id":work.order_id}),
            None,
            false,
        )
        .await?;
    let mut outcome = if s.name == "inventory" {
        inventory(&s, &work, &mut clock, &call).await?
    } else {
        payment(&s, &work, &mut clock, &call).await?
    };
    outcome.context = s.event(&work.run_id,&mut clock,trace,"function_return",vec![outcome.context.event_id],
        json!({"function":s.name,"call_id":call_id,"order_id":work.order_id,"ok":outcome.ok,"reason":outcome.reason}),None,false).await?;
    Ok(outcome)
}
async fn inventory(s: &Service, w: &Work, clock: &mut Clock, parent: &Context) -> Result<Outcome> {
    let trace = &w.context.trace_id;
    let mut cause = parent.event_id.clone();
    if w.scenario == "latency" {
        let e = s
            .event(
                &w.run_id,
                clock,
                trace,
                "network_delay",
                vec![cause],
                json!({"delay_ms":650,"order_id":w.order_id}),
                None,
                true,
            )
            .await?;
        cause = e.event_id;
        tokio::time::sleep(Duration::from_millis(650)).await;
    }
    let conn = s.db()?;
    conn.execute(
        "INSERT OR IGNORE INTO stock(run_id,quantity) VALUES(?1,10)",
        [&w.run_id],
    )?;
    if w.scenario == "database" {
        let err = conn
            .execute(
                "UPDATE stock SET quantity=NULL WHERE run_id=?1",
                [&w.run_id],
            )
            .err()
            .ok_or_else(|| anyhow!("expected SQLite to reject NULL stock"))?;
        if err.sqlite_error_code() != Some(rusqlite::ErrorCode::ConstraintViolation) {
            return Err(err.into());
        }
        let exception = s.event(&w.run_id,clock,trace,"exception",vec![cause],
            json!({"class":"SQLiteConstraint","message":err.to_string(),"function":"inventory","order_id":w.order_id}),
            None,true).await?;
        let e = s
            .event(
                &w.run_id,
                clock,
                trace,
                "database_failure",
                vec![exception.event_id],
                json!({"operation":"reserve_stock","order_id":w.order_id}),
                None,
                true,
            )
            .await?;
        return Ok(Outcome {
            ok: false,
            reason: "injected database failure".into(),
            context: e,
        });
    }
    let current: i64 = conn.query_row(
        "SELECT quantity FROM stock WHERE run_id=?1",
        [&w.run_id],
        |r| r.get(0),
    )?;
    if w.scenario == "race" {
        let barrier = {
            let mut barriers = s.race_barriers.lock().unwrap();
            barriers
                .entry(w.run_id.clone())
                .or_insert_with(|| Arc::new(Barrier::new(2)))
                .clone()
        };
        let acquired = tokio::time::timeout(Duration::from_millis(1500), barrier.wait()).await;
        s.race_barriers.lock().unwrap().remove(&w.run_id);
        acquired?;
    }
    if current <= 0 {
        let e = s
            .event(
                &w.run_id,
                clock,
                trace,
                "service_failure",
                vec![cause],
                json!({"reason":"out of stock"}),
                None,
                false,
            )
            .await?;
        return Ok(Outcome {
            ok: false,
            reason: "out of stock".into(),
            context: e,
        });
    }
    conn.execute(
        "UPDATE stock SET quantity=?2 WHERE run_id=?1",
        params![w.run_id, current - 1],
    )?;
    let write = s.event(
        &w.run_id, clock, trace, "database_operation", vec![cause],
        json!({"operation":"UPDATE stock","before":current,"after":current-1,"order_id":w.order_id,"unit":"box"}),
        Some(Effect::Set {key:"stock/widget".into(),value:json!(current-1)}),
        true,
    ).await?;
    let reserved = s
        .event(
            &w.run_id,
            clock,
            trace,
            "inventory_reserved",
            vec![write.event_id],
            json!({"order_id":w.order_id,"reads":["inventory/stock/widget"]}),
            Some(Effect::Set {
                key: format!("reservation/{}", w.order_id),
                value: json!(true),
            }),
            false,
        )
        .await?;
    Ok(Outcome {
        ok: true,
        reason: "reserved".into(),
        context: reserved,
    })
}
async fn payment(s: &Service, w: &Work, clock: &mut Clock, parent: &Context) -> Result<Outcome> {
    let trace = &w.context.trace_id;
    if w.scenario == "outage" || w.scenario == "inconsistent" {
        let e = s
            .event(
                &w.run_id,
                clock,
                trace,
                "service_failure",
                vec![parent.event_id.clone()],
                json!({"reason":"temporary payment outage","order_id":w.order_id}),
                None,
                true,
            )
            .await?;
        return Ok(Outcome {
            ok: false,
            reason: "payment unavailable".into(),
            context: e,
        });
    }
    let conn = s.db()?;
    conn.execute(
        "INSERT INTO payments(run_id,order_id,status) VALUES(?1,?2,'authorized')",
        params![w.run_id, w.order_id],
    )?;
    let write = s
        .event(
            &w.run_id,
            clock,
            trace,
            "database_operation",
            vec![parent.event_id.clone()],
            json!({"operation":"INSERT payment","order_id":w.order_id}),
            Some(Effect::Set {
                key: format!("payment/{}", w.order_id),
                value: json!("authorized"),
            }),
            true,
        )
        .await?;
    let authorized = s
        .event(
            &w.run_id,
            clock,
            trace,
            "payment_authorized",
            vec![write.event_id],
            json!({"order_id":w.order_id,"reads":[format!("payment/payment/{}",w.order_id)]}),
            None,
            false,
        )
        .await?;
    jobs::dispatch(s, w, clock, authorized).await
}
fn internal(e: anyhow::Error) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}
async fn health() -> Json<Value> {
    Json(json!({"ok":true}))
}

#[tokio::main]
async fn main() -> Result<()> {
    let name = std::env::args().nth(1).unwrap_or_else(|| "gateway".into());
    let port = std::env::var("PORT")
        .unwrap_or_else(|_| {
            match name.as_str() {
                "gateway" => "8081",
                "inventory" => "8082",
                _ => "8083",
            }
            .into()
        })
        .parse::<u16>()?;
    let provider = opentelemetry_sdk::trace::SdkTracerProvider::builder()
        .with_simple_exporter(opentelemetry_stdout::SpanExporter::default())
        .build();
    global::set_tracer_provider(provider.clone());
    let (captures, queue) = mpsc::channel(16);
    let s = Arc::new(Service {
        name: name.clone(),
        engine: std::env::var("CHRONOS_ENGINE").unwrap_or_else(|_| "http://127.0.0.1:8080".into()),
        inventory: std::env::var("INVENTORY_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:8082".into()),
        payment: std::env::var("PAYMENT_URL").unwrap_or_else(|_| "http://127.0.0.1:8083".into()),
        db: std::env::var("CHRONOS_SERVICE_DB").unwrap_or_else(|_| format!("{name}.db")),
        client: reqwest::Client::new(),
        race_barriers: Arc::new(Mutex::new(HashMap::new())),
        captures,
    });
    if matches!(name.as_str(), "payment" | "inventory") {
        // Prepare the database once before concurrent worker requests arrive.
        open_db(&s.db)?;
    }
    if name == "payment" {
        tokio::spawn(jobs::consume(Arc::downgrade(&s), queue));
    }
    let app = Router::new()
        .route("/health", axum::routing::get(health))
        .route("/demo/run", post(gateway))
        .route("/work", post(worker))
        .with_state(s);
    let bind = std::env::var("CHRONOS_BIND").unwrap_or_else(|_| "127.0.0.1".into());
    let addr = std::net::SocketAddr::new(bind.parse()?, port);
    println!("{name} listening on {addr}");
    axum::serve(tokio::net::TcpListener::bind(addr).await?, app).await?;
    provider.shutdown()?;
    Ok(())
}
