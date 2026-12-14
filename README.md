# Chronos — The Counterfactual Execution Laboratory

An order failed, the payment ledger shows a $50 charge and the inventory service reserved a box. **Which earlier decision would have changed the outcome?**

Chronos records a distributed checkout, reconstructs state at each event and lets you test a proposed fix on a separate timeline. In the pricing example, the gateway recorded a zero discount where the promotion called for $5. A local checkout model first has to reproduce the original final state. Change the discount to 500 cents and compare the resulting order and ledger against the original.

[Open the live demo](https://chronos-demo-production.up.railway.app/) and choose **Wrong Total → Record**. Open **Evidence** to trace the failed checkout to the missing discount. The public demo supports recording, replay and comparison. Use the local setup below to query a run or fork it and test a fix.

[![Chronos Studio comparing a failed $50 checkout with a completed $45 branch](docs/images/studio-compare.png)](docs/DEMO.md)

## Run it locally

Use Docker with Compose v2 and BuildKit. The first build compiles Rust, SQLite and Zstandard and bundles React with local fonts. No cloud account, API key or AI service is required.

```sh
docker compose build engine web
docker compose up -d --no-build
docker compose ps
```

Open [Chronos Studio](http://127.0.0.1:5173). These commands use loopback ports 5173, 8080 and 8081. If an older checkout is running, use a distinct project, image and ports in the same shell before both commands.

```sh
export COMPOSE_PROJECT_NAME=chronos-lab-verify CHRONOS_IMAGE=chronos:lab-verify
export CHRONOS_WEB_PORT=15174 CHRONOS_ENGINE_PORT=18080 CHRONOS_GATEWAY_PORT=18081
```

That configuration serves [Studio on port 15174](http://127.0.0.1:15174). `docker compose down` stops the current project and keeps its named volumes. Back up databases before upgrading. The v2 engine migrates legacy logs on open. See the [deployment guide](docs/DEPLOYMENT.md) for public hosting.

## Follow one failure

1. Choose **Wrong Total** and press **Record**. Three services execute the order over HTTP. A payment worker commits a synthetic charge to SQLite.
2. Select the failed order and open **Evidence**. Follow the dependency path back to the discount. **Source** displays the captured Rust call site. **Service timeline**, **Flame graph** and **Topology** show different views of the same events.
3. Open **CQL** and run `FIRST CHANGE "gateway/discount_cents"`. Event 5 recorded zero. Return to **Timeline**, select event 5 and press the left arrow to see the state before that assignment.
4. Choose **Fork** at checkpoint 4. Set **Discount (cents)** to the JSON number `500`. Give the branch a name and run it. **Compare** should show the order changing from failed to complete and the charge changing from 5,000 to 4,500 cents.
5. Inspect the minimum edit set and follow its model path. Select the branch and use **Storage → Verify replay**. Chronos checks the stored history and regenerates the branch from its parent. The original payment stays recorded.

Try a second experiment on the corrected branch. Set the deadline to 15 virtual milliseconds, then fork that result with payment first. Only one of the two ten-millisecond tasks fits. Both deadlines fail, but one schedule leaves a reservation and the other leaves a charge. The [demonstration guide](docs/DEMO.md) includes the walkthrough, script and failure matrix.

![Chronos Studio showing service lanes, event ledger and causal evidence](docs/images/studio-timeline.png)

## What replay means

| Operation | What Chronos guarantees | Boundary |
| --- | --- | --- |
| Recorded-state reconstruction | Restore a checkpoint, apply tagged deltas and reduce later effects to a cursor. | Only explicitly captured state is visible. |
| Deterministic effect replay | The same validated ordered events and reducer yield the same key map. | Ordering concurrent events for display does not establish causation. |
| Counterfactual simulation | A versioned, deterministic Rust checkout model recomputes the suffix with virtual time, typed decisions and an unchanged control. | A matching final map cannot establish that every real intermediate step or future execution will match. |

Chronos does not rewind machine instructions, process memory, a network peer or a database. Replaying an observation never repeats the original HTTP request, SQL transaction or file operation. The experiment code has no arbitrary command, SQL or plugin interface. It accepts a closed set of model inputs and persists only to the local Chronos log.

The demo supports normal checkout, latency, outage, dropped messages, database failure, a lost update, inconsistent completion, duplicate charges, an incorrect total, a delayed message and job rollback. Forking is narrower. It accepts compatible sealed **normal**, **wrong_total**, **duplicate** and **job_failure** histories plus their descendants at checkpoints **0** and **4**.

To try a separate application, follow the [standard-library Python example](docs/LAB.md#integrate-an-authorized-recorder). It records a successful stock reservation followed by an exception and queries both with CQL.

## How the pieces fit

```mermaid
flowchart LR
    S[Studio] -->|Record| G[Gateway]
    G --> I[Inventory + SQLite]
    G --> P[Payment]
    P --> Q[Bounded queue]
    Q --> W[Worker + ledger]
    G & I & P & W -->|Instrumented events| E[Rust engine]
    E --> L[(SQLite WAL log)]
    L --> R[Temporal index + snapshots]
    R --> C[CQL and evidence]
    R --> M[Checkout control + intervention]
    M -->|Atomic branch| L
    E -->|WebSocket| S
    C --> S
```

| Read next | What it covers |
| --- | --- |
| [Audit and roadmap](docs/ROADMAP.md) | Original bottlenecks, research references and acceptance gates |
| [Architecture and decision records](docs/ARCHITECTURE.md) | Logical clocks, DAGs, event sourcing, ownership, fault tolerance and trade-offs |
| [Lab and CQL reference](docs/LAB.md) | Capture contract, grammar, API examples, evidence and experiment semantics |
| [Studio guide](docs/STUDIO.md) | Playback, keyboard navigation, paging, graph windows and browser tests |
| [Independent debugging](docs/DEBUGGING.md) | Component-level tests, SQL checks and diagnosis |
| [Benchmark report](docs/BENCHMARK-LAB.md) | Measured recording, restoration, lookup, storage, memory and browser costs |

The compact API reads sealed histories in pages. Studio requests 96 events at a time. A live history still needs a full causal sort and its cursor positions can move. CQL and comparisons require sealed recordings. The HTTP analysis endpoint is limited to 4,096 events and a slice can reach only through cursor 4,096. Root-cause paths are evidence within that history. Missing instrumentation, concurrent writers and unobserved inputs can change the explanation.

In a [10-million-event counter run](docs/BENCHMARK-LAB.md#ten-million-events-after-interruption), the compact engine restored sampled cursors in **1.512 ms median** and **4.107 ms p95** after sealing. Building the index took 105.0 seconds. The counter has one state key. The benchmark resumed after an interruption and reports recording throughput only for the resumed segment.

## Verify the checkout

Use current stable Rust with a C compiler and OpenSSL development libraries on Linux, Python 3, Node 24 and Chrome or Chromium. Set `CHROME_BIN` for a nonstandard browser path. The first group uses disposable databases and local processes.

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --all-targets --locked
python3 tests/e2e.py
python3 tests/capture_e2e.py
python3 tests/lab_e2e.py
npm --prefix web ci
npm --prefix web test
npm --prefix web run build
cargo run --release --locked --bin chronos-bench -- 10000
```

The second group targets **your running local Compose project**. It creates synthetic recordings and restarts that project's engine to test persistence.

```sh
export CHRONOS_URL="http://127.0.0.1:${CHRONOS_ENGINE_PORT:-8080}"
export CHRONOS_GATEWAY_URL="http://127.0.0.1:${CHRONOS_GATEWAY_PORT:-8081}"
export STUDIO_URL="http://127.0.0.1:${CHRONOS_WEB_PORT:-5173}"
python3 tests/compose_e2e.py
npm --prefix web run smoke
npm --prefix web run bench
```

## Data and operational limits

Capture is opt-in through application calls. Use synthetic or explicitly approved data only. The engine binds to loopback by default and checks service names and identifiers. It masks selected sensitive fields before writing or broadcasting events. Arbitrary free text, IDs, source snippets and labels can still contain private information. Keep them clean at the recorder. The storage layer is unencrypted, local and single-writer. It has no tenant isolation or authentication. Protect volume access and keep the raw ingest API private.

The worker queue is in memory. The engine log and service transactions are separate commits. A crash between them can leave missing observations. Verification detects storage inconsistencies in captured data, with no guarantee that the application emitted every fact. The [Apache 2.0 license](LICENSE) applies.
