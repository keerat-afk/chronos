# Counterfactual lab and temporal queries

## A complete experiment over HTTP

The engine, gateway and Studio run on separate local ports. Run the [Compose setup](../README.md) first. The following commands need a POSIX shell, curl with JSON support and jq. They use the published engine port directly. The Studio proxy forwards the investigation endpoints and blocks direct event submission.

```sh
api="http://127.0.0.1:${CHRONOS_ENGINE_PORT:-8080}/api"
gateway="http://127.0.0.1:${CHRONOS_GATEWAY_PORT:-8081}"
id=$(curl -fsS --json '{"scenario":"wrong_total"}' "$gateway/demo/run" | jq -er .run_id)
run="$api/runs/$id"

curl -fsS --json '{"query":"FIRST CHANGE \"gateway/discount_cents\""}' "$run/query" |
  jq '.result | {cursor, effect: .event.effect}'
curl -fsS "$run/state?cursor=4&compact=true" | jq .state
last=$(curl -fsS "$run/stats" | jq -er .events)
curl -fsS "$run/explain?cursor=$last" | jq '{summary, confidence, path, alternatives}'
curl -fsS "$run/interventions?cursor=4" | jq '.[].kind'

branch=$(curl -fsS --json '{
  "cursor":4, "label":"Apply promotion",
  "intervention":{"kind":"discount_cents","value":500}
}' "$run/fork" | jq -er .id)
curl -fsS "$run/compare/$branch" | jq '{first_divergence,explanation,changes}'
curl -fsS "$api/runs/$branch/verify" | jq '{verified,reproduced,sha256,log_sha256}'
```

A compatible recording has a pending order, a call to `quote`, quantity 2 and unit price 2,500 cents at cursor 4. The recorded discount is zero at cursor 5. The oracle expects a total of 4,500 cents. With the intervention the four changed keys are the discount, total, order status and charged amount. This result is conditional on the model, including its independently fixed expected price. No payment is reversed.

## Read a history with CQL

[The parser](../src/cql.rs) accepts one statement of up to 1,024 bytes. ASCII keywords are case-insensitive, names are case-sensitive JSON strings of up to 256 bytes and tokens must be separated by whitespace. A cursor is a non-negative decimal integer. Error offsets are zero-based UTF-8 byte positions. Semicolons, comments, concatenated statements, SQL and arbitrary expressions are rejected.

```text
query := FIRST CHANGE string
       | STATE AT cursor
       | BEFORE cursor
       | BEFORE CALL string
       | PRECEDING (cursor | EXCEPTION)
       | INFLUENCES cursor
       | DIFF cursor cursor
       | BRANCHES
```

| Example | What it asks the engine to do |
| --- | --- |
| `FIRST CHANGE "gateway/discount_cents"` | Use the changed-key index. An initial set counts. An identical write or deleting an absent key does not. Return null when the key never changed. |
| `STATE AT 0` | Read the empty state. At N, the first N events have been applied. |
| `BEFORE 5` | Reconstruct cursor 4. Event references start at 1. |
| `BEFORE CALL "quote"` | Locate the first matching function entry, then restore one event earlier. |
| `PRECEDING EXCEPTION` | Look up the first explicit exception, for example in **Job Failure**. Return up to 100 earlier events, including concurrent events, with the omitted count. |
| `PRECEDING 8` | Return earlier events in canonical replay order. |
| `INFLUENCES 6` | Traverse explicit parents and declared reads. Return the explored slice, evidence path, qualitative confidence and competing interpretations. |
| `DIFF 4 6` | Compare two states in that direction. Presence flags distinguish a missing key from JSON null. |
| `BRANCHES` | List the selected execution family's branches. Inspect `parent_id`, `first_divergence`, `before`, `after` and `minimum`. |

Queries run on sealed histories. Until sealing, delayed arrivals can renumber earlier positions. The lexer checks syntax, the parser produces a typed `Query` and the executor checks cursor domains and selects storage operations. No shell, generated SQL or language model participates. Exact key changes have a B-tree index. Kind and substring searches scan compact labels and decode candidate bodies. The distinction matters for large runs.

## Decide how much evidence to trust

[The analyzer](../src/analysis.rs) checks explicit faults, incomparable writes per key, completion requirements and remaining reservations. Concurrent writes are race candidates. A timeout that only shares a recent trace is identified as timing-only evidence. [The slicer](../src/evidence.rs) walks backwards from the chosen event.

1. Build an ID index and group writes, including deletion, by fully qualified key.
2. For each declared read, consider earlier writes whose vector clock strictly precedes the reader. Remove writes superseded by a later comparable candidate. Retain concurrent maximal writers as competing origins. Missing or ambiguous origins reduce confidence.
3. Breadth-first traversal follows the available read and parent edges. A discovery pointer reconstructs a shortest path to the selected supported anomaly. Explicit mismatches and upstream faults take priority over downstream symptom markers. Without a supported upstream anomaly, Chronos can report only the observation.
4. A witness is a short recorded dependency path. It cannot prove a unique physical cause, and identical timestamps or trace IDs cannot add an edge. A vector-ordered read is still inferred unless instrumentation explicitly identifies its producer.

The server caps full analysis at 4,096 events. Backward slices support target cursors through 4,096, with 16,384 edges and a 250,000 comparison budget. Large state, long histories of writes to the same key and very wide concurrency frontiers still cost memory or CPU. Compact state and changed-key queries remain available beyond the slicing limit.

## Run a controlled experiment

[The orchestrator](../src/lab/mod.rs) accepts supported sealed synthetic checkouts with at most 256 events. Checkpoint 0 starts with the empty map. Checkpoint 4 restores the inputs from the first full snapshot. The unchanged prefix through event 4 is copied with new event and run identities. The original events and the order ID remain available for comparison. The model does not resume a suspended process.

[The sandbox](../src/lab/sandbox.rs) is a finite Rust program without access to a service client, a file path, SQL, a wall clock, a random generator or user code. Each branch runs with private in-memory state. This is application-level isolation inside the engine process. The code has no separate kernel or virtual machine boundary. SQLite publication is a single transaction containing the branch log, projections and metadata.

The initial plan uses the captured discount, authorization, inventory reservation, job result and duplicate-delivery evidence. The model assumes one box, ten starting boxes, a 500-cent promotion, inventory first and a 50 ms virtual deadline. The control has to equal the complete recorded final state before any edit can be published. Equal final maps cannot validate the real schedule, intermediate responses, retries or physical latency.

| Decision | JSON value | Recomputed behavior |
| --- | --- | --- |
| `discount_cents` | Integer 0–4999 | Quote, amount captured and price check |
| `api_approved` | Boolean | Synthetic payment response and whether capture runs |
| `job_success` | Boolean | Successful capture or exception and rollback |
| `payment_first` | Boolean | Which independent worker runs first |
| `db_success` | Boolean | Stock commit and reservation or rollback |
| `timeout_ms` | Integer 0–60000 | Stop before a worker that cannot finish by this deadline |
| `duplicate` | Boolean | A second ledger delivery and its consistency check |

Each worker consumes ten virtual milliseconds. Unlike the real demo's late HTTP response, the model skips a task that would miss its deadline. Local predecessors maintain actor order. The two workers are independent in vector time despite the scheduler's chosen linear order. All suffix events carry the model name and virtual time. They do not call the original dependency.

A child inherits its parent's decision plan. The engine makes a fresh control with that plan and changes one field. It reports the first different **model event**, shortest parent paths to the outcome and a state diff. Remapped IDs are ignored for divergence. The modeled event index can differ from the physical recording. Independent recordings with unrelated order IDs have no assumed common causal prefix.

[Subset minimization](../src/lab/minimize.rs) compares the current plan to the original root plan. It evaluates subsets of changed decisions in increasing cardinality and retains every successful subset at the first successful size. The predicate is exact equality of the **entire resulting state**. Seven decisions imply at most 128 trials. A changed schedule with unchanged final state can therefore have a first divergent event and a minimum size of zero. These sets only cover the values tried, and do not establish uniqueness across possible real inputs.

To evaluate multiple alternatives, send up to eight independent requests to one parent.

```sh
curl -fsS --json '{"requests":[
  {"cursor":4,"label":"Earlier deadline","intervention":{"kind":"timeout_ms","value":15}},
  {"cursor":4,"label":"Stock rollback","intervention":{"kind":"db_success","value":false}}
]}' "$api/runs/$branch/sweep" | jq '.[] | {id,after,minimum,error}'
```

A shared two-permit semaphore bounds simultaneous experiment workers, including direct forks. Results follow request order. Each successful branch commits separately and unsuccessful items contain an error. Labels are for display. Avoid private information in labels.

### Reproduction and provenance

`GET /api/branches` returns model and input provenance. `log_sha256` covers ordered event digests including concrete identities. The experiment `sha256` normalizes run and event IDs and rewrites parent links to indices, retaining the recorded context, timestamps, source, clocks and effects. Repeating a request against the same recording and build should reproduce that experiment hash across different branch UUIDs. Different root recordings normally have different hashes.

`GET /api/runs/{id}/verify` validates the source events, projections and receipt. For a branch it also repeats the experiment against the immediate parent and compares metadata and output events. The recorded `model_sha256` identifies the sandbox source. Use the original checkout to verify older branches because source edits can change embedded line numbers and hashes. These local integrity checks cannot authenticate a hostile writer with database access.

## Integrate an authorized recorder

Start the engine with an explicit allowlist, for example `CHRONOS_SERVICES=warehouse CHRONOS_DB=warehouse.db PORT=18090 target/debug/chronos-engine`. The demo default is `gateway,inventory,payment`. Set `CHRONOS_LAB=0` to disable fork and sweep. The embedded HTTP recorder has no authentication. Only expose it to trusted local clients.

[A runnable Python recorder](../examples/warehouse.py) uses the standard library and a single actor. With the isolated engine above running, execute `python3 examples/warehouse.py`. It counts three boxes, reserves two, then attempts to reserve two more. CQL should return an initial stock of 3, a remaining count of 1 and an exception at event 6. This demonstrates recording and reconstruction outside the Rust checkout services. This example uses its own correlation IDs. The distributed demo uses the OpenTelemetry SDK. Only the checkout model supports counterfactual experiments.

1. POST `{"scenario":"warehouse_test"}` to `/api/runs` and save the generated ID.
2. POST an event like the following to `/api/events`, using the returned ID. Tick local clocks and propagate context on send/receive. Reuse an event ID only for identical retries.
3. POST an empty body to `/api/runs/{id}/seal`. Review any missing parent or clock error. Preserve pending observations and retry the seal after resolving missing deliveries.

```json
{
  "id":"w1","run_id":"replace-with-returned-id","service":"warehouse",
  "kind":"variable_mutation","lamport":1,"vector":{"warehouse":1},"parents":[],
  "trace_id":"demo-trace","span_id":"demo-span","time_ms":10,
  "detail":{"schema_version":1,"variable":"boxes","reads":[]},
  "effect":{"op":"set","key":"boxes","value":9},"external":false
}
```

[The event type](../src/model.rs) supports `effect: null`, a set or a delete. A service prefixes the local key. Put fully qualified names in `detail.reads`. Use `function_call` and `function_return` with matching trace and `detail.call_id`. The optional `detail.source` contains a file label, one-based `line`, one-based `start_line` and captured `snippet`. The viewer never opens an arbitrary path. `external` marks a nondeterministic observation. The recorder accepts schema 1 or legacy omission. The SQLite encoding is separately versioned at 2.

[The capture policy](../src/capture.rs) checks allowlisted services, syntactic IDs, read sets, file basenames and clock dimensions. HTTP bodies are capped at 64 KiB. Selected private field names and common secret patterns are redacted recursively. A sensitive variable name or effect key masks the entire detail and set value. This reduces accidental disclosure and can collapse distinct redacted values into the same state. The in-process Store is a trusted API that bypasses HTTP filtering. Avoid recording credentials, private source or personal data at the origin.

### Useful reads

Under `/api/runs/{id}`, use `/stats`, `/events?offset=0&limit=96`, `/state?compact=true&cursor=4`, `/search?q=discount&limit=20`, `/findings` and `/explain?cursor=5`. Offsets are zero-based and event cursors are one-based. Pages allow 1–1,000 events. Searches return at most 200 matches. Statistics return the first 1,024 checkpoint positions. Unpaged events and legacy state including all IDs are capped at 10,000 events. `/api/ws` broadcasts newly accepted observations. On reconnect or `{"resync":true}`, reload the durable history. Studio also refreshes after publishing a branch.
