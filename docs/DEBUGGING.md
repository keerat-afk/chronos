# Debugging Chronos independently

Start with a single synthetic order. Check the observation at each boundary before moving to the next one. The [architecture guide](ARCHITECTURE.md) explains the guarantees behind these checks.

## Get a reproducible reference

Run the shell examples from the repository root in the same terminal. They use a local Compose stack, `curl` with `--json` support and `jq`. If you already have this version running, skip the first two commands. Choose the ports of your own test stack if the defaults are occupied.

```sh
docker compose build engine web
docker compose up -d --no-build
api="http://127.0.0.1:${CHRONOS_ENGINE_PORT:-8080}/api"
gateway="http://127.0.0.1:${CHRONOS_GATEWAY_PORT:-8081}"
curl -fsS "$api/health"
curl -fsS "$gateway/health"
```

After both services respond, record a checkout. The expected application failure is part of the demonstration. The gateway should still return HTTP success and a run ID.

```sh
order=$(curl -fsS --json '{"scenario":"wrong_total"}' "$gateway/demo/run")
printf '%s\n' "$order" | jq '{run_id, order_id, success, completed}'
id=$(printf '%s\n' "$order" | jq -er '.run_id')
run="$api/runs/$id"
curl -fsS "$run/stats" | jq
last=$(curl -fsS "$run/stats" | jq -er '.events')
```

Expect `success` and `completed` to be false, `sealed` to be true, and a positive event count. If a command fails, read the error with `curl -sS -i`. For a completely independent fixture, `python3 tests/e2e.py` builds the local binaries and uses temporary databases and ports.

## 1. Recorder and clocks

[The recorder](../src/bin/service.rs) calls `Clock::tick` before each observation. On receive, [the clock](../src/clock.rs) merges the upstream vector and Lamport scalar before advancing. The recorder carries the upstream event ID into the child. A single trace can contain many spans and tasks.

```sh
curl -fsS "$run/events?offset=0&limit=8" |
  jq '.[] | {id,service,kind,lamport,vector,parents,trace_id,span_id}'
docker compose logs --tail=80 gateway inventory payment
cargo test --lib clock::
python3 tests/capture_e2e.py
```

For every parent, check that the child's Lamport number is higher and each parent vector component is present at an equal or higher value, with at least one strict increase somewhere. The process test's `check_trace` also checks source lines, call pairs and task identity. When recording stops, inspect the service response and the engine logs. A rejected input stops delivery immediately. Transient failures allow up to three attempts with the same ID.

[Capture policy](../src/capture.rs) runs in the engine's `append` handler. Check `CHRONOS_SERVICES` on the engine, the 64 KiB HTTP body limit, the object shape of `detail` and the optional `detail.schema_version` of 1. The on-disk schema has a separate version. The policy can mask a value before both storage and streaming. Keep credentials and personal data out of recorder inputs even when debugging the policy.

## 2. Gateway, payment queue and stock

For a new `wrong_total` run the gateway records the discount at event 5 and the quote at event 6. Follow the total from the gateway through the [payment worker](../src/bin/service/jobs.rs) to the final failure.

```sh
curl -fsS "$run/events" |
  jq '.[] | select(.effect or .detail.message_id) |
      {service,kind,effect,message:.detail.message_id,task:.detail.task_id}'
curl -fsS "$run/state?compact=true" |
  jq '.state | {quote:.["gateway/total_cents"],charge:.["payment/charged_cents"]}'
cargo test --bin chronos-service
```

Both amounts should be 5,000 cents. If the charge is missing, follow `task_scheduled` to `task_started` by message ID. In `dispatch`, a producer can wait for queue space or acknowledgement. In `capture`, a constraint failure rolls back the ledger write. An authorization may remain. A successful `spool` records a temporary receipt beside the test database and removes it. A process exit between these operations can leave a file.

For `race`, look for two inventory requests that read ten boxes and each write nine. For `latency`, compare the recorded 300 ms gateway deadline with the 650 ms injected delay. The inventory task can finish after the caller gives up. See the [fault table](DEMO.md) for expected SQL outcomes.

## 3. Durable log, snapshots and recovery

[Store](../src/store.rs) serializes operations on one connection. [The log](../src/store/log.rs) checks the digest and indexed event identity when decoding. [The projection](../src/store/projection.rs) applies changes after the most recent usable full checkpoint.

```sh
curl -fsS "$run/state?compact=true&cursor=4" | jq '{cursor,checkpoint_cursor,state}'
curl -fsS "$run/state?compact=true&cursor=5" | jq '{cursor,checkpoint_cursor,state}'
curl -fsS "$run/verify" | jq
cargo test --test storage
cargo test --lib replay::
```

For this recording both seeks start at checkpoint 4. The first state lacks `gateway/discount_cents`. The second contains zero. A key set to JSON `null` is present, so check membership before comparing values. A missing delta can force a longer replay. A checksum error requires investigation even if another cursor opens normally.

Use the following read-only checks on a file created by a native engine, or a consistent SQLite backup of the Compose engine volume. Substitute the path of the file containing the run above.

```sh
db=chronos.db
sqlite3 -readonly "$db" 'PRAGMA quick_check'
sqlite3 -readonly "$db" 'PRAGMA user_version'
sqlite3 -readonly "$db" "SELECT cursor,full,length(payload) FROM snapshots WHERE run_id='$id' ORDER BY cursor LIMIT 8"
```

Expect `ok` and schema version 2. Avoid copying the main file alone while a WAL writer is active. Test recovery on a backup. A new seal can rebuild derived rows if the original events and receipt are intact. Restore corrupted source events from a known good backup. [The storage tests](../tests/storage.rs) exercise migration rollback, interrupted writers, a missing snapshot, checksum failures, null values and seek bounds.

## 4. Analysis and CQL

[Analysis](../src/analysis.rs) groups findings by evidence. [The slicer](../src/evidence.rs) follows parent IDs and declared reads. [CQL](../src/cql.rs) lexes and validates a single statement before executing it against a run.

```sh
curl -fsS "$run/findings" | jq '.[] | {kind,root_event,evidence}'
curl -fsS "$run/explain?cursor=$last" |
  jq '{summary,path,confidence,alternatives}'
curl -fsS --json '{"query":"FIRST CHANGE \"gateway/discount_cents\""}' "$run/query" |
  jq '.result.cursor'
curl -fsS --json '{"query":"DIFF 4 6"}' "$run/query" |
  jq '.result.changes'
cargo test --lib cql::
cargo test --test investigation
```

Expect a path from event 5 to the final failure. Inspect the effect, `detail.expected_cents` and `detail.reads` at each step. A timing-only timeout match may appear in findings without a dependency edge. For an ambiguous read, inspect the candidate writers' vectors. Their order in a list cannot resolve the value seen by the reader.

CQL syntax diagnostics report UTF-8 byte offsets. Use double-quoted names, plain integer cursors and one statement of at most 1,024 bytes. `STATE AT 0` is valid. `BEFORE 0` is invalid because there is no event zero. `PRECEDING EXCEPTION` requires an explicit exception, such as one recorded by `job_failure`.

## 5. Branch fidelity and reproduction

[The runner](../src/lab/mod.rs) checks the unchanged model before publishing an experiment. This example writes a child to the local Chronos log. No checkout service receives another order.

```sh
curl -fsS "$run/interventions?cursor=4" | jq '.[].kind'
branch=$(curl -fsS --json '{"cursor":4,"label":"Apply promotion","intervention":{"kind":"discount_cents","value":500}}' "$run/fork")
printf '%s\n' "$branch" | jq '{before,after,first_divergence,minimum,control_path,branch_path}'
child=$(printf '%s\n' "$branch" | jq -er '.id')
curl -fsS "$run/compare/$child" | jq '.changes'
curl -fsS "$api/runs/$child/verify" | jq
python3 tests/lab_e2e.py
```

Expect first divergence at model event 5, a completed order, a 4,500-cent charge and `reproduced` set to true. For this repair, [the subset search](../src/lab/minimize.rs) runs the empty set and the single discount edit. Nested branches compare their minimum edits with the root plan. A model path uses model positions. The recorded parent can contain additional HTTP, SQL and file observations.

When no options appear, inspect `lab_enabled`, `sealed`, the scenario, the quote prefix and the checkpoint. Only 0 and 4 are supported. A fidelity failure means the unchanged [state machine](../src/lab/sandbox.rs) produced a different final map. Compare its plan with the original payment, stock and job effects. For a reproduction failure after an upgrade, compare the saved `model_sha256` with the original build's `sandbox.rs`. Run the matching build against a copy of the recording. The laboratory test stops the checkout services, compares service files and verifies persisted branches after killing and restarting its own engine.

## 6. Studio and live updates

[Studio](STUDIO.md) reads durable HTTP results and coalesces WebSocket refreshes. In browser Network tools, inspect the `/api/ws` upgrade, `/api/runs`, event pages and compact state responses. Event 97 belongs to the page at offset 96. Check `detail.source` for missing source text. The flame graph needs a matching call and return in the displayed page.

```sh
npm --prefix web test
STUDIO_URL=http://127.0.0.1:5173 npm --prefix web run smoke
```

The smoke test needs Chrome or a Chromium executable selected with `CHROME_BIN`. It records a fresh synthetic order and creates a local branch. A proxy returning HTTP 405 on a lab action may be running the public configuration. Keep the public proxy read-only and use the local Compose configuration for experiments.
