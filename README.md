# Chronos — Distributed Time-Travel Debugging Engine

Chronos records events from three concurrent Rust services, persists them in an append-only SQLite log, reconstructs state at any causal step, and explains controlled failures. A React console shows the event timeline, causal graph, service topology, state, and replay controls.

**Live demo:** [chronos-demo-production.up.railway.app](https://chronos-demo-production.up.railway.app). It runs the instrumented services in one container with a persistent volume; the five-container environment below is the reproducible distributed setup. The public demo accepts controlled scenario runs and may be unavailable when its hosting trial or usage allowance ends.

Captured from a live latency run: [overview](docs/images/live-overview.jpg), [replay and state](docs/images/live-replay.jpg), and [failure findings](docs/images/live-findings.jpg).

## Architecture and feasibility

```mermaid
flowchart LR
  Client --> Gateway
  Gateway --> Inventory
  Gateway --> Payment
  Gateway & Inventory & Payment -->|HTTP event protocol + trace context| Engine
  Engine -->|append only| SQLite
  Engine -->|WebSocket| Dashboard
  SQLite --> Replay
  Replay --> Dashboard
```

Each request actor maintains a Lamport clock and vector clock. A send increments both and passes them in request context; a receive merges the incoming clocks and increments its own. Events have explicit parent IDs, so a topological sort gives causal replay order. Concurrent events are ordered by `(Lamport, service, event ID)` for a stable *presentation and reducer order*, not as a claim that one happened before the other. The engine stores trace and span IDs from OpenTelemetry context. Only recorded state-transition effects are replayed; external HTTP, wall-clock, and database side effects are **not** re-executed. A replay is deterministic for the recorded log and reducer version, while a new live run may differ.

SQLite WAL provides persistent, indexed event storage on one engine node. Full checkpoints every 16 ordered events and incremental state deltas every 4 events bound replay work. The log remains the source of truth. A run is sealed before checkpoint generation to avoid building snapshots on an incomplete causal graph. The engine flags missing parents and cycles rather than silently guessing a history.

## Milestones and measurable acceptance criteria

| Milestone | Acceptance criterion |
| --- | --- |
| 1. Causal core | Clock merge and happens-before tests; stable topological order; missing-parent/cycle rejection |
| 2. Durable replay | SQLite persists across restart; state at every cursor equals full reduction; checkpoint and delta restoration match |
| 3. Distributed demo | Gateway, inventory, payment run concurrently; real HTTP calls and database writes emit linked events; faults are configurable per run |
| 4. Analysis | Controlled timeout, outage, drop, database fault and concurrent-write cases produce evidence-linked findings |
| 5. Console | Live WebSocket stream; selectable runs, cursor, graph, topology, event and state inspectors; normal/fault comparison |
| 6. Delivery | Unit and integration tests pass; Docker Compose starts four services plus UI; benchmark command reports measured throughput, replay latency, storage and peak RSS |

Verification on 11 December 2026: **8 Rust tests passed**, **7/7 local and 7/7 Compose scenarios passed**, the React production build completed, strict Clippy and formatting checks passed, and all five Compose containers started. The Compose suite also verified run persistence after an engine restart; the console reconnected to the WebSocket. The [benchmark report](docs/BENCHMARK.md) records release-build measurements and their limits.

## Quick start

Prerequisites: Rust stable, Node.js 20+, Docker Compose for the container demo.

```bash
cargo test
cd web && npm ci && npm run build && cd ..
docker compose up --build
```

Open `http://localhost:5173`. Choose **Normal** or a fault scenario and click **Record →**. The API listens at `http://localhost:8080`.

The scenario selector supports `normal`, `latency`, `outage`, `drop`, `database`, `race`, and `inconsistent`. Every click creates a separate durable run. The engine's JSON endpoints are also usable without the UI:

```bash
curl -X POST http://localhost:8081/demo/run -H 'Content-Type: application/json' -d '{"scenario":"race"}'
curl http://localhost:8080/api/runs
curl http://localhost:8080/api/runs/<run-id>/events
curl 'http://localhost:8080/api/runs/<run-id>/state?cursor=5'
curl http://localhost:8080/api/runs/<run-id>/findings
```

`POST /api/runs` creates a run, `POST /api/events` appends an instrumented event, and `POST /api/runs/{id}/seal` validates the DAG and creates snapshots. `/api/ws` broadcasts new events and a resync signal when a client falls behind. The dashboard uses these APIs; it does not calculate replay state in the browser.

For local development, run `cargo run --bin chronos-engine`, `cargo run --bin chronos-service -- gateway` (and `inventory`, `payment`) with environment variables in `compose.yaml`; then `cd web && npm run dev`.

Run the local end-to-end suite with `python3 tests/e2e.py`. Run release benchmarks with `cargo build --release --bin chronos-bench && target/release/chronos-bench 10000`.
With Compose running, `python3 tests/compose_e2e.py` checks all scenarios and persistence across an engine restart.

## Capabilities and limits

- Real event capture, causal clocks, trace context, SQLite persistence, WebSocket streaming, state reconstruction, and controlled failure analysis are implemented.
- Checkpoints are made after a run is sealed. Live runs can be inspected by full replay, but their cursor order can change when delayed causal ancestors arrive.
- Replay reproduces **recorded state effects**, not arbitrary process instructions, network packets, SQL queries, threads, or external dependencies. This is event-sourced debugging rather than process-level deterministic execution.
- The demo fault injector is scoped to local demo services. Analysis is heuristic and reports evidence; it does not prove a unique root cause.
- The engine uses one SQLite writer. It is intended for local debugging and moderate workloads, not a highly available production recorder.
- The demo service writes and recorder delivery are not atomic. The recorder retries transient delivery failures using stable event IDs, but an unrecoverable recorder outage can leave a service-side change without a Chronos event. Production instrumentation would need a transactional outbox.
- The local API has no authentication and permits cross-origin requests. Bind or isolate the Compose network before using it outside a trusted development machine.

See [architecture](docs/ARCHITECTURE.md), [debugging guide](docs/DEBUGGING.md), [benchmark report](docs/BENCHMARK.md), [deployment guide](docs/DEPLOYMENT.md), and [demo script](docs/DEMO.md).

## Repository map

| Path | Responsibility |
| --- | --- |
| `src/clock.rs`, `src/model.rs` | Logical clocks and immutable event schema |
| `src/replay.rs`, `src/store.rs` | Causal sorting, reducer, SQLite log and snapshots |
| `src/analysis.rs` | Evidence-linked failure heuristics |
| `src/bin/engine.rs` | REST and WebSocket server |
| `src/bin/service.rs` | Three distributed demo service roles and fault injection |
| `src/bin/bench.rs` | Repeatable throughput, replay, storage and resource measurements |
| `web/src/` | React console and visual projections |
| `tests/e2e.py`, `tests/compose_e2e.py` | Seven local and seven Compose HTTP/SQLite scenarios, plus restart persistence |
| `Dockerfile.demo`, `scripts/chronos-demo` | One-container deployment with concurrent processes and persistent SQLite data |

## Computer science model

Lamport clocks preserve the direction of known dependencies. Vector clocks distinguish before/after from concurrency. Explicit parent IDs define the causal DAG. The topological order is stable but does not claim a unique real-time order for concurrent events. The log is append-only and the state machine is a pure reducer over recorded effects. Full and incremental snapshots speed reconstruction without replacing the log. Async service calls and a deliberate lost-update race demonstrate distributed concurrency. Rust ownership, `Arc`, a mutex-protected SQLite handle, and short-lived service connections define the memory and concurrency model. WAL persistence and retryable idempotent ingestion provide limited fault tolerance. See the [architecture decision record](docs/ARCHITECTURE.md) and [subsystem debugging guide](docs/DEBUGGING.md) for algorithms, trade-offs and independent troubleshooting steps.
