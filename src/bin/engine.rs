use anyhow::Result;
use axum::{
    Json, Router,
    extract::{
        Path, Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use chronos::{analysis::analyze, model::Event, store::Store};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{net::SocketAddr, sync::Arc};
use tokio::sync::broadcast;
use tower_http::cors::CorsLayer;
use uuid::Uuid;

#[derive(Clone)]
struct App {
    store: Arc<Store>,
    stream: broadcast::Sender<Event>,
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
type Api<T> = Result<T, ApiError>;

#[derive(Deserialize)]
struct NewRun {
    scenario: String,
}
#[derive(Serialize)]
struct Accepted {
    inserted: bool,
}
#[derive(Deserialize)]
struct At {
    cursor: Option<usize>,
}

async fn create_run(State(app): State<App>, Json(input): Json<NewRun>) -> Api<Json<Value>> {
    let id = Uuid::new_v4().to_string();
    let run = app.store.create_run(&id, &input.scenario)?;
    Ok(Json(json!(run)))
}
async fn runs(State(app): State<App>) -> Api<Json<Value>> {
    Ok(Json(json!(app.store.runs()?)))
}
async fn append(State(app): State<App>, Json(event): Json<Event>) -> Api<Json<Accepted>> {
    let inserted = app.store.append(&event)?;
    if inserted {
        let _ = app.stream.send(event);
    }
    Ok(Json(Accepted { inserted }))
}
async fn events(Path(id): Path<String>, State(app): State<App>) -> Api<Json<Value>> {
    Ok(Json(json!(app.store.ordered_events(&id)?)))
}
async fn seal(Path(id): Path<String>, State(app): State<App>) -> Api<Json<Value>> {
    Ok(Json(json!({"events":app.store.seal(&id)?})))
}
async fn state_at(
    Path(id): Path<String>,
    Query(at): Query<At>,
    State(app): State<App>,
) -> Api<Json<Value>> {
    let cursor = at.cursor.unwrap_or(app.store.events(&id)?.len());
    Ok(Json(json!(app.store.state_at(&id, cursor)?)))
}
async fn findings(Path(id): Path<String>, State(app): State<App>) -> Api<Json<Value>> {
    Ok(Json(json!(analyze(&app.store.ordered_events(&id)?))))
}
async fn health() -> Json<Value> {
    Json(json!({"ok":true,"engine":"chronos"}))
}
async fn ws(upgrade: WebSocketUpgrade, State(app): State<App>) -> impl IntoResponse {
    upgrade.on_upgrade(move |socket| stream(socket, app.stream.subscribe()))
}
async fn stream(mut socket: WebSocket, mut receiver: broadcast::Receiver<Event>) {
    loop {
        match receiver.recv().await {
            Ok(event) => {
                if socket
                    .send(Message::Text(serde_json::to_string(&event).unwrap().into()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Err(broadcast::error::RecvError::Lagged(_)) => {
                if socket
                    .send(Message::Text("{\"resync\":true}".into()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let db = std::env::var("CHRONOS_DB").unwrap_or_else(|_| "chronos.db".into());
    let port = std::env::var("PORT")
        .unwrap_or_else(|_| "8080".into())
        .parse::<u16>()?;
    let (sender, _) = broadcast::channel(1024);
    let app = App {
        store: Arc::new(Store::open(&db)?),
        stream: sender,
    };
    let router = Router::new()
        .route("/api/health", get(health))
        .route("/api/runs", get(runs).post(create_run))
        .route("/api/events", post(append))
        .route("/api/runs/{id}/events", get(events))
        .route("/api/runs/{id}/seal", post(seal))
        .route("/api/runs/{id}/state", get(state_at))
        .route("/api/runs/{id}/findings", get(findings))
        .route("/api/ws", get(ws))
        .layer(CorsLayer::permissive())
        .with_state(app);
    let address = SocketAddr::from(([0, 0, 0, 0], port));
    println!("Chronos engine listening on {address}");
    axum::serve(tokio::net::TcpListener::bind(address).await?, router).await?;
    Ok(())
}
