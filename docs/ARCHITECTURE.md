# Architecture decisions

Chronos answers three different questions about a checkout. The distinction matters when a payment succeeded and the order failed.

| Question | Mechanism | Guarantee |
| --- | --- | --- |
| What did the services report? | Instrumented recording | A durable history of accepted events, subject to capture policy and delivery gaps |
| What did the application state look like after event N? | Deterministic reduction of recorded effects | The same ordered log and reducer yield the same key map at the same cursor |
| What would a changed decision do? | Isolated execution of `checkout/1` | A reproducible result for the supported model, prefix and decision plan |

A cursor counts applied events. Cursor 0 is the empty state. Rewinding reconstructs a map. It cannot undo a committed transaction, restore arbitrary process memory or repeat an HTTP request.

```mermaid
flowchart LR
    UI[Chronos Studio] -->|Record| G[Gateway]
    G -->|HTTP| I[Inventory]
    G -->|HTTP| P[Payment]
    P -->|Bounded queue| W[Capture worker]
    I --> IDB[(Stock)]
    P --> PDB[(Authorizations and charges)]
    W --> PDB
    G -->|Events| E[Recorder]
    I -->|Events| E
    P -->|Events| E
    W -->|Events| E
    E -->|Validate and redact| L[(Chronos SQLite)]
    E -.->|WebSocket updates| UI
    UI -->|Cursor or query| R[Replay and evidence]
    R --> L
    UI -->|Typed intervention| M[Experiment runner]
    M -->|Read parent and persist child| L
    M -->|Values only| S[Checkout state machine]
```

## ADR 1 · Record explicit boundaries

[The service binary](../src/bin/service.rs) runs as gateway, inventory and payment. The gateway evaluates `quote`, then `tokio::join!` polls downstream calls concurrently. The [payment worker](../src/bin/service/jobs.rs) consumes a Tokio channel with 16 slots. Producers wait when it fills. A one-shot acknowledgement lets the handler report a commit or rollback. Pending jobs live in memory. A process crash can lose them.

`Service::event` records the call site, task and thread identifiers, clocks, trace context, explicit parents, detail and an optional effect. [The event schema](../src/model.rs) marks external observations. A send attempt records intent. A linked receive provides evidence of delivery. OpenTelemetry spans tie the request and worker activity together. The service propagates span context in its work message and exports spans to stdout. Thread identifiers describe observation points and cannot reconstruct every scheduling decision.

The [engine](../src/bin/engine.rs) applies [capture policy](../src/capture.rs) before persistence or broadcast. The default allowlist covers the three demo services. The recorder validates identifier shapes, bounds parent and clock dimensions and scrubs selected sensitive fields. The trusted Rust storage API bypasses the HTTP policy. Source snippets, arbitrary strings and identifiers may contain information the filter misses. Use synthetic or explicitly approved inputs. The allowlist checks the reported service name. Callers remain unauthenticated.

On transient failures the service retries delivery with the same event ID. An identical stored digest is idempotent. Conflicting reuse fails. A service transaction can commit before its recording arrives. The two writes have no shared transaction.

## ADR 2 · Separate causal evidence from playback order

[Lamport and vector clocks](../src/clock.rs) advance on local events. Receive merges each component by maximum and then ticks. A worker adds a distinct vector component so overlapping operations on one service can remain incomparable. Missing components count as zero. A parent must have a strictly smaller Lamport value and a vector componentwise less than or equal to the child's, with at least one strict inequality. A smaller Lamport value alone cannot establish a dependency.

[Live replay](../src/replay.rs) validates the parent DAG and runs Kahn's algorithm with a sorted ready set. A live prefix can change as events arrive. At seal, [the log scanner](../src/store/log.rs) reads the SQLite index in ascending `(Lamport, service, event ID)` order and validates every edge. Every valid parent sorts before its child. The smallest remaining event is therefore ready, so this scan agrees with the live tie-break without retaining the entire graph. Concurrent writes can have a deterministic display order even when neither caused the other.

## ADR 3 · Keep the log authoritative and index sealed history

[Store](../src/store.rs) owns one SQLite connection behind a mutex. Axum handlers use blocking workers for synchronous storage and compression. WAL and full synchronization support crash recovery. Long seals, label scans and verification can delay other operations on this connection.

Each event has a SHA-256 address over its serialized JSON and an independent Zstandard frame. A digest lookup also checks the decoded size and indexed fields. Event and run identities participate in the hash, so remapped branch prefixes consume additional storage. Compression does not cover every index or snapshot. The version 2 store transactionally rebuilds legacy projections from the original events.

`seal` publishes [cursor rows, snapshots and a receipt](../src/store/projection.rs) in one transaction. `apply` reduces `Set` and `Delete` effects into a sorted `service/key` map. Only actual changes enter the changed-key index. A delta saves the last operation for each affected key and preserves the distinction between JSON `null` and a deletion.

```mermaid
flowchart LR
    F[Full state at 16] --> A[Delta at 20] --> B[Delta at 24]
    B --> C[Apply event 25] --> D[Apply event 26] --> E[State at 26]
```

This example assumes a sealed run of 27 to 9,999 events. The stride is four below 10,000 events and 64 otherwise. Chronos saves the first checkpoint in full, then a full state at each multiple of four strides. The final cursor also gets a checkpoint. With an intact chain, `state_fast` restores a full state, applies at most three deltas and reduces at most one stride minus one remaining events. The cost of copying a full state grows with its live keys. `state_at` additionally returns every ordered event ID.

A missing checkpoint causes replay from the last usable prefix. An invalid checksum fails the read. Full verification independently scans the log and checks ordering, projections, snapshots and the receipt. Hashes detect accidental corruption. A writer with database access could replace both data and hashes.

## ADR 4 · Explain failures with bounded evidence

[Analysis](../src/analysis.rs) tests checkout invariants and compares writes against a frontier of unsuperseded writers per key. An unordered pair is evidence of a possible race. A nearby fault in the same trace can suggest an explanation for a timeout. The summary labels timing-only matches.

[The slicer](../src/evidence.rs) starts at a selected event and traverses parents and declared reads backward. For a read it considers preceding writes to the key that happen before the reader, dropping those superseded by later eligible writes. Missing writers or multiple incomparable candidates make the explanation ambiguous. Breadth-first traversal retains a shortest path to the selected fault candidate. A promotion mismatch can point to either a bad discount or an incorrect expected price. The confidence labels are qualitative.

[Chronos Query Language](../src/cql.rs) lexes one statement, parses a typed query and dispatches to the store or slicer. `FIRST CHANGE` uses the sealed change index. Function and exception lookup scan labels and verify matching events. `PRECEDING` includes earlier concurrent events in canonical order. `INFLUENCES` follows dependencies. Full findings support runs up to 4,096 events. Slices support the first 4,096 events with additional edge and read budgets.

## ADR 5 · Execute a closed model and test its assumptions

```mermaid
flowchart TD
    A[Sealed parent] --> B[Restore cursor 0 or 4]
    B --> C[Run unchanged plan]
    C --> D{Final map matches parent?}
    D -->|No| H[Reject experiment]
    D -->|Yes| E[Run edited plan]
    E --> F[Compare outcomes and minimize edits]
    F --> G[Atomically save child and provenance]
    G -->|Nested fork| B
```

[The experiment runner](../src/lab/mod.rs) accepts compatible sealed `normal`, `wrong_total`, `duplicate` and `job_failure` recordings or their branches, up to 256 events. It restores a supported checkpoint and fills the unchanged prefix through event 4. The [model](../src/lab/sandbox.rs) recomputes the suffix using seven typed decisions and a virtual clock. Each ready worker takes ten virtual milliseconds. A worker that would finish after the deadline is skipped. This scheduler cannot predict real network timing. It makes no external calls and accepts no user program.

The control must match the parent's final map. This check leaves intermediate model behavior unvalidated. First divergence compares model executions. [Minimization](../src/lab/minimize.rs) tests subsets of changed decisions relative to the root in increasing size. It reports all smallest sets yielding the edited final map. At most 128 subsets exist. The result depends on the model, its inputs and that equality criterion.

Each branch has its own sealed log, parent and root IDs, plans, paths and fingerprints. Verification reruns the saved request and checks events and metadata. A different model build may fail reproduction. The engine allows two concurrent fork workers. A sweep accepts one to eight requests, preserves result order and commits each successful branch independently.

## ADR 6 · Let Studio read durable projections

[Studio](STUDIO.md) treats WebSocket notifications as refresh signals. A lagging subscriber receives a resync message. HTTP provides authoritative pages and compact state. Timeline, topology and function bars use a 96-event window. A bar's width measures event positions. Cross-page calls can be missing from that window. The full state map and execution list still grow with the data.

For a worked example, follow [the checkout demonstration](DEMO.md). For recovery checks, use [the debugging guide](DEBUGGING.md) and [storage measurements](BENCHMARK-LAB.md).
