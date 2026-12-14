# Chronos Studio

Studio pairs the service timeline, event ledger and inspector with one cursor. A cursor of 5 means the first five ordered events have taken effect. Cursor 0 is the empty state. The Rust engine orders the recording and reconstructs the state. The browser never sends historical service requests during playback.

## Investigate a checkout

1. Open the local Studio with the gateway and engine running. Choose **Wrong Total** and press **Record**. The gateway executes a synthetic checkout. The ledger opens at the final event.
2. Select **Evidence**. Read the findings, the proposed cause and alternative explanations. Selecting a linked event follows its ID, even across pages. The recorded dependency graph can only explain instrumented inputs.
3. Press **/** and search for `discount_cents`. Select the matching mutation at #5. **State** shows 0 cents. **Source** shows the Rust recording site and surrounding lines captured with this event. **Event** includes the expected discount of 500 cents, parents, vector clock and trace IDs.
4. Open **CQL**. Run `FIRST CHANGE "gateway/discount_cents"`, then `DIFF 4 6`. The latter compares the state just before the discount decision with the calculated total. Try `BEFORE CALL "quote"` or `INFLUENCES 6`. Result positions are one-based, with 0 reserved for the initial state.
5. Choose **Fork**, select checkpoint #4, keep **Discount (cents)** and enter the JSON number `500`. Name the branch and select **Run branch & compare**. The original remains in the execution tree. The local checkout model simulates the rest of the branch.
6. Compare the original 5,000-cent total against the branch's 4,500 cents. Follow the divergence link or a branch-path step. **Storage → Verify replay** invokes backend verification. Root-relative minimum edits concern the modeled final state and the edits actually tried. Other inputs or real services could behave differently.

The checkout model accepts compatible sealed normal, wrong total, duplicate and job failure runs, plus their branches. Forks start before the pricing decision, at #0 or #4. The local engine supplies eligible edits, limits and defaults. A public read-only host can disable experiments and CQL. That leaves historical inspection available.

## Read the instrument

- **Service timeline** uses event positions along the horizontal axis. Each lane represents a recorded service. Paths run left to right from recorded parents to children. Circles mark ordinary events, diamonds external operations and red squares explicit failure signals. Hover for the kind, service and Lamport number. The current event has a rust-colored outline. Selecting a node moves the cursor.
- **Flame graph** pairs explicit calls and returns using service, trace and call ID. Each bar spans the inclusive event interval. Concurrent or nested calls occupy distinct rows, so row number alone does not imply stack ancestry. Width measures event count. This view cannot estimate CPU time. Unpaired or cross-page calls are omitted.
- **Topology** counts cross-service parent links in the current page through the cursor. Counts and fault markers describe that window. No service health is inferred from silence.
- **Compare** defaults to the parent for branches and a normal recording when possible for independent runs. The table compares final states, marking absent keys separately from JSON nulls. Independent order IDs cause expected key differences. Model paths and the first divergent decision use virtual event indices. Positions on the original and modeled event strips have no general one-to-one correspondence.
- **CQL** sends one statement to the selected run. The server parses it and returns JSON or a diagnostic. `PRECEDING` includes concurrent events in canonical order. `INFLUENCES` asks for recorded dependencies.
- **Storage** shows compressed and raw payload bytes from the recorder, excluding SQLite indexes and file overhead. The last completed seek includes the reconstruction request and browser work. The jump menu lists up to 1,024 checkpoint positions.

| Key | Action |
| --- | --- |
| Left / Right | Move one event |
| Home / End | Initial / final state |
| Space | Play or pause outside focused controls |
| / | Focus the ledger search |
| Command or Control + Enter | Run the CQL statement |
| Escape | Close a dialog |

## Code map and independent debugging

| File under `web/src` | Responsibility | How to investigate |
| --- | --- | --- |
| `api.ts` | Coalesces WebSocket invalidations over 250 ms. Aborts superseded reads and hides responses from other URLs. | Inspect the WebSocket handshake and requests to `/api/runs`. Check loopback proxy targets and the request origin if the connection drops. |
| `App.tsx` | Coordinates playback, keyboard selection, mode changes, compact state requests and seek measurements. | Step across a page boundary. Check `state?compact=true&cursor=N` and ensure the highlighted event is the last applied one. |
| `trace.ts`, `components/Timeline.tsx` | Maps one-based positions to zero-based offsets, searches the selected execution and keeps the selection visible. | Compare event 96 with 97. The offsets must be 0 and 96. Search returns up to 96 results by service, kind, key or event ID. |
| `components/CausalGraph.tsx`, `Topology.tsx` | Builds local SVG paths from parent IDs and places matched calls on available rows. | Compare a node's raw parents with the current page. A parent on another page is available under **Event**. Test call pairing in `web/tests/trace.test.mjs`. |
| `components/Inspector.tsx` | Renders state, source, findings, causal evidence and verification results. | Check `detail.source`, `/explain` and `/findings`. The event must contain source text. Studio never reads arbitrary workspace paths. |
| `components/Experiments.tsx`, `Comparison.tsx` | Groups branches under parent IDs, gets supported interventions and requests the backend comparison. | Check the parent ID, checkpoint and JSON value in the fork request. Compare the response with `/api/branches`. A quoted number is a string. |
| `components/Query.tsx` | Submits statements, displays parser errors and measures the round trip. | Replay the same request in the browser's Network panel. Check the query text and the selected run before investigating the Rust parser. |

Each page holds at most 96 events. The graph omits cross-page edges and the search returns the first page of matches. State reconstruction still transfers the full key map. State rendering pages keys in groups of 100, and comparison displays the first 100 matches with a filter. The run tree loads all run metadata. Findings require a run of at most 4,096 events. Slices support the first 4,096 events. Studio previews up to 100 dependency links and CQL can return the remaining links within the engine budget. An unsealed run can change order as new parents arrive.

## Tests and browser benchmark

Run these commands from the repository root with Node 24. The browser commands use an installed Chrome or Chromium selected with `CHROME_BIN`. Point `STUDIO_URL` at a loopback instance with the full demonstration running. Each invocation records one synthetic checkout. The smoke test also creates a branch.

```sh
npm ci --prefix web
npm test --prefix web
npm run build --prefix web
STUDIO_URL=http://127.0.0.1:5173 npm run smoke --prefix web
STUDIO_URL=http://127.0.0.1:5173 npm run bench --prefix web
```

For Vite development, set `CHRONOS_ENGINE` and `CHRONOS_GATEWAY` to the local backend origins before running `npm run dev --prefix web`. The default endpoints use ports 8080 and 8081.

The browser harness in `web/tests/studio.mjs` alternates Home and End through the application's key handlers. It discards two warm-ups and reports nearest-rank p50, p95 and maximum over twenty samples. A PerformanceObserver reads `chronos.seek`. The timer starts in the seek handler and ends on the second animation frame after the event page and reconstructed state are available. This approximates a paint opportunity and includes HTTP and rendering. Frame scheduling, tab visibility, development mode and machine load affect the result. This small-checkout measurement says nothing about engine-only latency or the largest benchmark workloads.

For the larger page-boundary experiment, build the release engine and web bundle, then create a dedicated counter database. The helper launches a loopback engine and Vite preview on temporary ports and closes both on exit. It expects one sealed benchmark run. No gateway or other demo service is required. Use a new path for each database.

```sh
cargo build --release --locked --bins
npm --prefix web run build
target/release/chronos-bench 10000 /tmp/chronos-quick.db 256
python3 tests/studio_scale.py /tmp/chronos-quick.db
```

The browser asserts that each of the 22 jumps requests a new bounded event page, that the ledger contains at most 96 rows and that the final counter is correct. The measurement covers two frequently accessed ends of the recording. It does not estimate cold uniform random navigation.
