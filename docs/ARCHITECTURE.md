# Architecture decisions

## Runtime sequence

```mermaid
sequenceDiagram
  participant U as Console
  participant G as Gateway
  participant I as Inventory
  participant P as Payment
  participant E as Engine
  participant D as SQLite log
  U->>G: POST /demo/run
  G->>E: Create run and record order
  par concurrent downstream calls
    G->>I: Reserve with causal context
    I->>E: Record receive, SQL effect, reservation
  and
    G->>P: Authorize with causal context
    P->>E: Record receive, SQL effect, authorization
  end
  G->>E: Record outcome and seal run
  E->>D: Persist events, full checkpoints, deltas
  U->>E: GET state?cursor=N
  E-->>U: Reconstructed reducer state
```

## Causal graph and snapshots

```mermaid
flowchart LR
  A[Gateway order received] --> B[Send inventory]
  A --> C[Send payment]
  B --> D[Inventory receive] --> E[Stock write] --> F[Reserved]
  C --> G[Payment receive] --> H[Payment write] --> I[Authorized]
  F --> J[Gateway receives result]
  I --> K[Gateway receives result]
  J --> L[Order completed]
  K --> L
  L --> M[Full checkpoint at step 16]
  M --> N[Delta at step 20]
  N --> O[Replay remaining effects to cursor]
```

## 1. Causality

Lamport clocks are scalar counters: increment locally, and on receive set `max(local, remote) + 1`. They ensure `a → b` implies `L(a) < L(b)`, but the converse is false. Vector clocks are maps from actor ID to counter. In the demo, a service name and a unique request-worker component are carried together so concurrent requests remain incomparable. Componentwise comparison distinguishes `before`, `after`, `equal`, and `concurrent`. Event parent IDs form a directed acyclic graph (DAG) of actual recorded dependencies. The graph, rather than timestamps, drives reconstruction and failure propagation.

## 2. Recording and storage

The service recorder sends immutable JSON events to the engine. Each event contains a run ID, stable event ID, service, kind, logical clocks, parent IDs, trace context, detail, and optional state effect. A `message_send_attempt` event records intent at the service boundary; a downstream receive confirms delivery, while a `message_dropped` event explains a suppressed send. SQLite uses an append-only `events` table, WAL, and indices by run and event ID. The engine shares a connection through `Arc<Store>` and a short-held mutex; each demo service opens its own local SQLite connection. A SQLite busy timeout coordinates competing writers. The recorder retries transient delivery failures with the same event ID; a duplicate is idempotent only when its payload is identical. Service database changes and event delivery are not atomic, so this is not a transactional outbox.

## 3. Replay and snapshots

The engine performs Kahn topological sort, validates every parent belongs to the run, and uses `(Lamport, service, ID)` as the ready-queue tie-breaker. The pure reducer applies `Set` and `Delete` effects to a `service/key → JSON value` map. `state_at(cursor)` loads the nearest full checkpoint, applies any subsequent incremental snapshot deltas, then replays remaining events. The snapshot algorithm stores full states every 16 steps and deltas every 4. Snapshots are derived data: deletion and rebuild never change the source log. A `seal` operation validates and atomically replaces snapshots. The snapshot interval is a space/replay trade-off.

## 4. Failure analysis

The analyzer walks event evidence and causal ancestors. Explicit fault events identify outage, drop, timeout, or database error. A timeout after an upstream fault is a cascade. Concurrent vector clocks on writes to the same key are a possible race. An order marked complete without inventory reservation or payment authorization is an inconsistent state. Findings include IDs of evidence events and a likely earliest cause; these are bounded heuristics, not causal proof.

## 5. Demo service model

Gateway receives orders and calls inventory and payment concurrently with async HTTP requests. Service handlers use request-scoped logical clocks and emit communication and state events. Fault modes delay, reject, drop, or fail a local SQLite write. A worker continues after a gateway deadline, so a late reservation can be recorded and detected. A per-run barrier creates a reproducible lost-update race. The isolated Compose network contains all traffic. HTTP and SQLite are genuine nondeterministic dependencies; replay uses their recorded outcomes only.

## 6. Observability

The recorder carries W3C-style trace/span IDs and emits OpenTelemetry spans around service actions. Chronos records events as a complementary event-sourced view: a span describes duration, while linked events describe state effects and explicit causality. WebSocket subscribers receive new events; REST endpoints serve durable history and reconstruction.

## Trade-offs

SQLite simplifies reproducibility but limits concurrent writes and availability. Per-service vector clocks grow with service count. Explicit parent IDs require recorder cooperation; uninstrumented dependencies are invisible. Sealing gives stable snapshots but means a live run cannot use them yet. Kahn sorting is `O(V + E)` excluding ready-queue ordering; stored snapshots trade disk for cursor latency.
