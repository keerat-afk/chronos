# Subsystem guide and independent debugging

## Causal recording (`src/clock.rs`, `src/model.rs`, `src/bin/service.rs`)

**Why:** Wall clocks cannot establish order across independent processes. The recorder needs enough information to distinguish a dependency from concurrency.

**How:** `Clock::tick` increments the Lamport scalar and local vector component. `Clock::receive` merges a remote vector and scalar, then increments. Each HTTP request carries the last event ID, clocks, OpenTelemetry trace and span IDs. `Service::event` emits an immutable event before returning the new context. A worker uses a request-specific vector component so two overlapping operations can be concurrent even within one service. The demo services create OpenTelemetry spans and propagate the parent span context across HTTP. The stdout exporter displays the same trace IDs that appear in recorded events.

**Concepts:** Lamport clocks, vector clocks, asynchronous programming, distributed concurrency, trace propagation.

**Debug without AI:** Run `cargo test clock`; call `/api/runs/{id}/events` and inspect the `parents`, `lamport`, `vector`, `trace_id` and `span_id` fields. For each edge `p → e`, verify `p.lamport < e.lamport`. Compare vector clocks componentwise. Check service stdout for OpenTelemetry spans with the same trace ID.

## Persistent log (`src/store.rs`, `src/bin/engine.rs`)

**Why:** A replay needs a durable source of truth and must survive process restarts.

**How:** `Store::append` inserts immutable JSON into indexed SQLite tables and rejects conflicting duplicate IDs. SQLite WAL and a busy timeout coordinate concurrent HTTP writers. The Axum engine accepts events over HTTP, broadcasts additions over WebSocket, and exposes runs, events, state and analysis over REST. `Arc<Store>` shares the store; `Mutex<Connection>` prevents unsafe concurrent use of one SQLite handle. Rust ownership and heap allocation through `Arc` avoid copying the database handle into every task. The mutex is held only for short synchronous DB operations; high-throughput deployments would move writes to a dedicated worker.

**Concepts:** append-only logs, event sourcing, memory management, async I/O, backpressure, fault tolerance through durable storage and idempotent retries.

**Debug without AI:** `sqlite3 chronos.db '.schema'`, then `SELECT id,run_id FROM events LIMIT 10;`. Verify a duplicate POST returns `{ "inserted": false }`; a changed payload with the same ID must fail. Use `/api/health` to separate engine availability from demo failures.

## Replay and snapshots (`src/replay.rs`, `src/store.rs`)

**Why:** Users need the exact recorded state at any point without re-running external dependencies.

**How:** `ordered` validates parent IDs and Lamport monotonicity, then uses Kahn's DAG algorithm. The pure `apply` reducer handles set/delete effects. `Store::seal` builds full snapshots every 16 steps and deltas every 4 steps. `Store::state_at` loads the nearest full snapshot, applies later deltas and replays any remaining events. The cursor is the number of applied events, so cursor 0 is the initial state. Stored effects are deterministic for a fixed log and reducer version. HTTP responses, SQL results, wall time and process scheduling are external nondeterminism, recorded as events but never re-executed by replay.

**Concepts:** DAGs, state machines, deterministic replay of effects, incremental snapshots.

**Debug without AI:** `cargo test replay` and `cargo test store`; compare `/api/runs/{id}/state?cursor=N` against manual application of the first N ordered event effects. Delete rows from `snapshots` in a copy of the DB and compare results: the log should reconstruct the same state. A missing parent produces an explicit error from `/events` and `/seal`.

## Analysis (`src/analysis.rs`)

**Why:** A failing request may be downstream of an earlier fault in another service.

**How:** `analyze` indexes events by ID, walks ancestors, and emits evidence-linked findings for explicit faults, timeout cascades, concurrent writes, order completion without causal evidence of inventory and payment, and failed orders that retain a reservation. For the controlled latency mode, the root delay is correlated by trace ID and recorded time because a timeout can occur before the delayed worker replies. A finding is a heuristic, not a proof of unique cause.

**Concepts:** graph traversal, vector-clock concurrency, state invariants, causal inference limits.

**Debug without AI:** Run each scenario through `tests/e2e.py`; query `/api/runs/{id}/findings`. Follow `root_event` and `evidence` IDs in the event list. Inspect the `order_completed` ancestor chain to verify invariants. A missing expected finding often means an event was never recorded or a dependency edge was omitted.

## Controlled demo (`src/bin/service.rs`, `compose.yaml`)

**Why:** Repeatable local faults exercise real communication and storage paths without affecting external systems.

**How:** Gateway calls inventory and payment concurrently. Inventory and payment use local SQLite. Latency sleeps in an inventory handler, outage fails payment, drop suppresses a gateway send, database failure stops an inventory write, race uses two overlapping read-then-write requests, and inconsistent completes an order despite failed payment. All faults are limited to run-scoped data in the local demo. A per-run barrier ensures both race workers read stock before either writes. The race intentionally splits read and write without a transaction; both workers overwrite the same stock count. Normal operations also run on separate service processes in Compose.

**Concepts:** concurrency, races, timeouts, network failure, distributed state machines.

**Debug without AI:** `docker compose logs gateway inventory payment`; run `python3 tests/e2e.py` without Docker. Inspect `inventory.db` and `payment.db` with `sqlite3`. Compare the `normal` and `race` runs' stock events: a lost update appears when two writes both start from quantity 10.

## Console (`web/src/App.tsx`, `web/src/components/`, `web/src/style.css`)

**Why:** The causal log is hard to reason about as raw JSON.

**How:** React fetches runs, events, findings and cursor state from the engine. A WebSocket signals new events and triggers a durable refresh. The graph uses parent edges; the timeline and cursor use the engine's topological order. The topology derives service status from events applied up to the cursor. The inspector shows reducer state, and the comparison aligns normal/fault timelines by event sequence. The UI never invents counters or traces.

**Concepts:** projections over event-sourced data, interactive state machines, streaming updates.

**Debug without AI:** `cd web && npm run dev`; inspect browser Network for `/api` and `/demo` requests and the `/api/ws` socket. Verify the cursor request changes with slider movement. `npm run build` catches TypeScript and bundling errors.
