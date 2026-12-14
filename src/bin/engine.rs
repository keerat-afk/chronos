use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{
        DefaultBodyLimit, Path, Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use chronos::{analysis::analyze, capture, cql, evidence, lab, model::Event, store::Store};
use futures_util::{StreamExt, stream as futures};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{net::SocketAddr, sync::Arc};
use tokio::sync::{Semaphore, broadcast};
use uuid::Uuid;

#[derive(Clone)]
struct App {
    store: Arc<Store>,
    stream: broadcast::Sender<Event>,
    services: Arc<Vec<String>>,
    lab: bool,
    workers: Arc<Semaphore>,
}

#[derive(Debug)]
struct ApiError(anyhow::Error);
impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        Self(e)
    }
}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":self.0.to_string()})),
        )
            .into_response()
    }
}
type Api = Result<Json<Value>, ApiError>;

// SQLite and compression are synchronous. Keep them off Tokio's network threads.
async fn read(app: App, work: impl FnOnce(&Store) -> Result<Value> + Send + 'static) -> Api {
    Ok(Json(
        tokio::task::spawn_blocking(move || work(&app.store))
            .await
            .context("storage worker failed")??,
    ))
}
#[derive(Deserialize)]
struct NewRun {
    scenario: String,
}
#[derive(Deserialize, Default)]
struct Position {
    cursor: Option<usize>,
    #[serde(default)]
    compact: bool,
}
#[derive(Deserialize)]
struct Page {
    offset: Option<usize>,
    limit: Option<usize>,
    q: Option<String>,
}
#[derive(Deserialize)]
struct Statement {
    query: String,
}
#[derive(Deserialize)]
struct Batch {
    requests: Vec<lab::Request>,
}

async fn create_run(State(app): State<App>, Json(input): Json<NewRun>) -> Api {
    read(app, move |s| {
        ensure!(
            capture::identifier(&input.scenario) && input.scenario != "experiment",
            "invalid scenario"
        );
        let run = s.create_run(&Uuid::new_v4().to_string(), &input.scenario)?;
        tracing::info!(run_id=%run.id,scenario=%run.scenario,"recording opened");
        Ok(json!(run))
    })
    .await
}
async fn runs(State(app): State<App>) -> Api {
    read(app, |s| Ok(json!(s.runs()?))).await
}
async fn append(State(app): State<App>, Json(mut event): Json<Event>) -> Api {
    capture::prepare(&mut event, &app.services)?;
    let tx = app.stream.clone();
    read(app, move |s| {
        let inserted = s.append(&event)?;
        if inserted {
            let _ = tx.send(event);
        }
        Ok(json!({"inserted":inserted}))
    })
    .await
}
async fn events(Path(id): Path<String>, Query(page): Query<Page>, State(app): State<App>) -> Api {
    read(app, move |s| {
        if page.offset.is_none() && page.limit.is_none() {
            ensure!(
                s.count(&id)? <= 10_000,
                "use offset and limit for large runs"
            );
            return Ok(json!(s.ordered_events(&id)?));
        }
        let limit = page.limit.unwrap_or(200);
        ensure!((1..=1000).contains(&limit), "limit must be 1..1000");
        Ok(json!(s.page(&id, page.offset.unwrap_or(0), limit)?))
    })
    .await
}
async fn search(Path(id): Path<String>, Query(page): Query<Page>, State(app): State<App>) -> Api {
    read(app, move |s| {
        let q = page.q.context("missing search term")?;
        ensure!(
            !q.trim().is_empty() && q.len() <= 256,
            "search requires 1..256 bytes"
        );
        Ok(json!(
            s.search(&id, &q, page.limit.unwrap_or(50).min(200))?
                .into_iter()
                .map(|(cursor, event)| json!({"cursor":cursor,"event":event}))
                .collect::<Vec<_>>()
        ))
    })
    .await
}
async fn seal(Path(id): Path<String>, State(app): State<App>) -> Api {
    read(app, move |s| {
        let count = s.seal(&id)?;
        tracing::info!(run_id=%id,events=count,"recording sealed");
        Ok(json!({"events":count}))
    })
    .await
}
async fn state_at(
    Path(id): Path<String>,
    Query(at): Query<Position>,
    State(app): State<App>,
) -> Api {
    read(app, move |s| {
        let total = s.count(&id)?;
        let cursor = at.cursor.unwrap_or(total);
        if at.compact {
            Ok(json!(s.state_fast(&id, cursor)?))
        } else {
            ensure!(total <= 10_000, "use compact=true for large runs");
            Ok(json!(s.state_at(&id, cursor)?))
        }
    })
    .await
}
async fn findings(Path(id): Path<String>, State(app): State<App>) -> Api {
    read(app, move |s| {
        ensure!(
            s.count(&id)? <= evidence::MAX_SLICE,
            "full analysis is limited to 4096 events per run"
        );
        Ok(json!(analyze(&s.ordered_events(&id)?)))
    })
    .await
}
async fn explain(
    Path(id): Path<String>,
    Query(at): Query<Position>,
    State(app): State<App>,
) -> Api {
    read(app, move |s| {
        let n = at.cursor.context("missing event cursor")?;
        ensure!(
            n <= evidence::MAX_SLICE,
            "causal slices support the first 4096 events"
        );
        evidence::explain(&s.page(&id, 0, n)?, n)
    })
    .await
}
async fn stats(Path(id): Path<String>, State(app): State<App>) -> Api {
    let enabled = app.lab;
    read(app, move |s| {
        let mut out = s.stats(&id)?;
        out["lab_enabled"] = json!(enabled);
        out["forkable"] = json!(
            enabled
                && out["sealed"] == true
                && out["events"].as_u64().is_some_and(|n| n <= 256)
                && lab::options(s, &id, 0)? != json!([])
        );
        let mut cursors = s.checkpoints_page(&id, 1025)?;
        out["cursors_truncated"] = json!(cursors.len() > 1024);
        cursors.truncate(1024);
        out["cursors"] = json!(cursors);
        Ok(out)
    })
    .await
}
async fn verify(Path(id): Path<String>, State(app): State<App>) -> Api {
    // Verification may re-run the model. Hold its permit in the blocking
    // worker so disconnecting a client cannot bypass the simulation budget.
    let permit = app
        .workers
        .clone()
        .acquire_owned()
        .await
        .context("verification worker unavailable")?;
    read(app, move |s| {
        let _permit = permit;
        lab::verify(s, &id)
    })
    .await
}
async fn branches(State(app): State<App>) -> Api {
    read(app, |s| Ok(json!(s.branches()?))).await
}
async fn options(
    Path(id): Path<String>,
    Query(at): Query<Position>,
    State(app): State<App>,
) -> Api {
    if !app.lab {
        return Ok(Json(json!([])));
    }
    read(app, move |s| lab::options(s, &id, at.cursor.unwrap_or(0))).await
}
async fn compare(Path((a, b)): Path<(String, String)>, State(app): State<App>) -> Api {
    read(app, move |s| lab::compare(s, &a, &b)).await
}
async fn query(
    Path(id): Path<String>,
    State(app): State<App>,
    Json(input): Json<Statement>,
) -> Api {
    read(app, move |s| {
        Ok(json!({"result":cql::execute(s,&id,&input.query)?}))
    })
    .await
}

async fn experiment(app: App, id: String, request: lab::Request) -> Result<Value> {
    ensure!(app.lab, "experiments are disabled on this host");
    let permit = app.workers.acquire_owned().await?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let meta = lab::fork(&app.store, &id, &request)?;
        tracing::info!(parent=%id,branch=%meta["id"],cursor=request.cursor,"simulation persisted");
        Ok(meta)
    })
    .await?
}
async fn fork(
    Path(id): Path<String>,
    State(app): State<App>,
    Json(request): Json<lab::Request>,
) -> Api {
    Ok(Json(experiment(app, id, request).await?))
}
async fn sweep(Path(id): Path<String>, State(app): State<App>, Json(batch): Json<Batch>) -> Api {
    if !(1..=8).contains(&batch.requests.len()) || !app.lab {
        return Err(ApiError(anyhow::anyhow!(
            "requires a local lab and 1..8 experiments"
        )));
    }
    let results = futures::iter(
        batch
            .requests
            .into_iter()
            .map(|request| experiment(app.clone(), id.clone(), request)),
    )
    .buffered(2)
    .map(|r| r.unwrap_or_else(|e| json!({"error":e.to_string()})))
    .collect::<Vec<_>>()
    .await;
    Ok(Json(json!(results)))
}
async fn health() -> Json<Value> {
    Json(json!({"ok":true,"engine":"chronos"}))
}
async fn ws(upgrade: WebSocketUpgrade, headers: HeaderMap, State(app): State<App>) -> Response {
    if let Some(origin) = headers.get("origin") {
        let host = headers.get("host").and_then(|h| h.to_str().ok());
        let from = origin
            .to_str()
            .ok()
            .and_then(|s| s.split_once("://"))
            .map(|x| x.1);
        if host.is_none() || host != from {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    upgrade.on_upgrade(move |socket| stream(socket, app.stream.subscribe()))
}
async fn stream(mut socket: WebSocket, mut rx: broadcast::Receiver<Event>) {
    loop {
        let text = tokio::select! {
            msg=socket.recv()=>match msg{Some(Ok(Message::Close(_)))|Some(Err(_))|None=>break,_=>continue},
            update=rx.recv()=>match update{
                Ok(event)=>serde_json::to_string(&event).expect("serializable event"),
                Err(broadcast::error::RecvError::Lagged(_))=>json!({"resync":true}).to_string(),
                Err(_)=>break,
            }
        };
        if socket.send(Message::Text(text.into())).await.is_err() {
            break;
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let db = std::env::var("CHRONOS_DB").unwrap_or_else(|_| "chronos.db".into());
    let port = std::env::var("PORT")
        .unwrap_or_else(|_| "8080".into())
        .parse::<u16>()?;
    let bind = std::env::var("CHRONOS_BIND")
        .unwrap_or_else(|_| "127.0.0.1".into())
        .parse()?;
    let services = std::env::var("CHRONOS_SERVICES")
        .unwrap_or_else(|_| "gateway,inventory,payment".into())
        .split(',')
        .map(|s| s.trim().to_string())
        .collect();
    let lab = std::env::var("CHRONOS_LAB").map_or(true, |s| s == "1");
    let app = App {
        store: Arc::new(Store::open(&db)?),
        stream: broadcast::channel(1024).0,
        services: Arc::new(services),
        lab,
        workers: Arc::new(Semaphore::new(2)),
    };
    let router = Router::new()
        .route("/api/health", get(health))
        .route("/api/runs", get(runs).post(create_run))
        .route("/api/events", post(append))
        .route("/api/branches", get(branches))
        .route("/api/runs/{id}/events", get(events))
        .route("/api/runs/{id}/seal", post(seal))
        .route("/api/runs/{id}/state", get(state_at))
        .route("/api/runs/{id}/findings", get(findings))
        .route("/api/runs/{id}/search", get(search))
        .route("/api/runs/{id}/stats", get(stats))
        .route("/api/runs/{id}/verify", get(verify))
        .route("/api/runs/{id}/explain", get(explain))
        .route("/api/runs/{id}/query", post(query))
        .route("/api/runs/{id}/interventions", get(options))
        .route("/api/runs/{id}/compare/{other}", get(compare))
        .route("/api/runs/{id}/fork", post(fork))
        .route("/api/runs/{id}/sweep", post(sweep))
        .route("/api/ws", get(ws))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .with_state(app);
    let address = SocketAddr::new(bind, port);
    tracing::info!(%address,lab,"Chronos engine listening");
    axum::serve(tokio::net::TcpListener::bind(address).await?, router).await?;
    Ok(())
}
