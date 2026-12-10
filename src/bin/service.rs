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
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Barrier;
use uuid::Uuid;

#[derive(Clone)]
struct Service {
    name: String,
    engine: String,
    inventory: String,
    payment: String,
    db: String,
    client: reqwest::Client,
    race_barriers: Arc<Mutex<HashMap<String, Arc<Barrier>>>>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Context {
    event_id: String,
    lamport: u64,
    vector: Vector,
    trace_id: String,
    span_id: String,
}
#[derive(Serialize, Deserialize)]
struct Work {
    run_id: String,
    order_id: String,
    scenario: String,
    context: Context,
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

impl Service {
    #[expect(
        clippy::too_many_arguments,
        reason = "recorder call names every protocol field explicitly"
    )]
    async fn event(
        &self,
        run: &str,
        clock: &mut Clock,
        trace: &str,
        kind: &str,
        parents: Vec<String>,
        detail: Value,
        effect: Option<Effect>,
        external: bool,
    ) -> Result<Context> {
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
    fn receive(&self, remote: &Context) -> Clock {
        let mut c = Clock::new(&self.name);
        c.receive(remote.lamport, &remote.vector);
        c.vector
            .insert(format!("{}#{}", self.name, Uuid::new_v4().simple()), 1);
        c
    }
    fn db(&self) -> Result<Connection> {
        let c = Connection::open(&self.db)?;
        c.busy_timeout(Duration::from_secs(3))?;
        c.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS stock(run_id TEXT PRIMARY KEY, quantity INTEGER NOT NULL); CREATE TABLE IF NOT EXISTS payments(run_id TEXT, order_id TEXT, status TEXT, PRIMARY KEY(run_id,order_id));")?;
        Ok(c)
    }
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
    let inventory_send = s
        .event(
            &run_id,
            &mut clock,
            &trace_id,
            "message_send_attempt",
            vec![start.event_id.clone()],
            json!({"to":"inventory","order_id":order_id}),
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
            vec![start.event_id.clone()],
            json!({"to":"payment","order_id":order_id}),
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
                vec![start.event_id.clone()],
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
        run_id: run_id.clone(),
        order_id: order_id.clone(),
        scenario: scenario.clone(),
        context: inventory_send.clone(),
    };
    let payment_work = Work {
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
                        "message_received",
                        vec![sent.event_id.clone(), outcome.context.event_id.clone()],
                        json!({"from":name,"ok":outcome.ok,"reason":outcome.reason}),
                        None,
                        true,
                    )
                    .await?;
                outcomes.push((outcome.ok, received.event_id));
            }
            Err(err) => {
                let timeout = s
                    .event(
                        &run_id,
                        &mut clock,
                        &trace_id,
                        "timeout",
                        vec![sent.event_id.clone()],
                        json!({"service":name,"error":err.to_string(),"order_id":order_id}),
                        None,
                        true,
                    )
                    .await?;
                outcomes.push((false, timeout.event_id));
            }
        }
    }
    let success = outcomes.iter().all(|x| x.0);
    let completed = success || scenario == "inconsistent";
    let final_kind = if completed {
        "order_completed"
    } else {
        "order_failed"
    };
    let final_event = s
        .event(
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
    let _ = final_event;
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
                    && e.kind == "inventory_reserved"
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

async fn call(s: &Service, url: &str, work: Work) -> Result<Outcome> {
    let deadline = Duration::from_millis(if work.scenario == "race" { 800 } else { 300 });
    let response = tokio::time::timeout(
        deadline,
        s.client.post(format!("{url}/work")).json(&work).send(),
    )
    .await??;
    let outcome = tokio::time::timeout(deadline, response.json::<Outcome>()).await??;
    Ok(outcome)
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
    let parent = SpanContext::new(
        TraceId::from_hex(&work.context.trace_id)?,
        SpanId::from_hex(&work.context.span_id)?,
        TraceFlags::SAMPLED,
        true,
        TraceState::default(),
    );
    let parent_context = opentelemetry::Context::new().with_remote_span_context(parent);
    let tracer = global::tracer("chronos-demo");
    let mut span = tracer.start_with_context(format!("{}.work", s.name), &parent_context);
    let span_id = span.span_context().span_id().to_string();
    let result = ACTIVE_SPAN_ID
        .scope(span_id, run_worker_inner(s, work))
        .await;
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
    let outcome = if s.name == "inventory" {
        inventory(&s, &work, &mut clock, &received).await?
    } else {
        payment(&s, &work, &mut clock, &received).await?
    };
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
    if w.scenario == "database" {
        let e = s
            .event(
                &w.run_id,
                clock,
                trace,
                "database_failure",
                vec![cause],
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
    let conn = s.db()?;
    conn.execute(
        "INSERT OR IGNORE INTO stock(run_id,quantity) VALUES(?1,10)",
        [&w.run_id],
    )?;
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
        tokio::time::timeout(Duration::from_millis(500), barrier.wait()).await?;
        s.race_barriers.lock().unwrap().remove(&w.run_id);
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
    let write=s.event(&w.run_id,clock,trace,"database_operation",vec![cause],json!({"operation":"UPDATE stock","before":current,"after":current-1,"order_id":w.order_id}),Some(Effect::Set {key:"stock/widget".into(),value:json!(current-1)}),true).await?;
    let reserved = s
        .event(
            &w.run_id,
            clock,
            trace,
            "inventory_reserved",
            vec![write.event_id],
            json!({"order_id":w.order_id}),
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
            json!({"order_id":w.order_id}),
            None,
            false,
        )
        .await?;
    Ok(Outcome {
        ok: true,
        reason: "authorized".into(),
        context: authorized,
    })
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
    let s = Arc::new(Service {
        name: name.clone(),
        engine: std::env::var("CHRONOS_ENGINE").unwrap_or_else(|_| "http://127.0.0.1:8080".into()),
        inventory: std::env::var("INVENTORY_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:8082".into()),
        payment: std::env::var("PAYMENT_URL").unwrap_or_else(|_| "http://127.0.0.1:8083".into()),
        db: std::env::var("CHRONOS_SERVICE_DB").unwrap_or_else(|_| format!("{name}.db")),
        client: reqwest::Client::new(),
        race_barriers: Arc::new(Mutex::new(HashMap::new())),
    });
    let app = Router::new()
        .route("/health", axum::routing::get(health))
        .route("/demo/run", post(gateway))
        .route("/work", post(worker))
        .with_state(s);
    let addr = format!("0.0.0.0:{port}");
    println!("{name} listening on {addr}");
    axum::serve(tokio::net::TcpListener::bind(addr).await?, app).await?;
    provider.shutdown()?;
    Ok(())
}
