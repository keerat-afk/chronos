# Counterfactual execution laboratory • engineering audit

Starting point `8d8d5c6`. All changes live on a local feature branch. The existing Rust engine, recorder, SQLite files, React viewer and HTTP contracts are the foundation.

## Findings before implementation

* The gateway, inventory and payment binaries already performed real concurrent HTTP, local SQL, OTel spans, retries and controlled failures. All seven existing end-to-end scenarios passed on the original binaries. Missing evidence included local pricing variables, a queue consumer, a job exception and call sites. Timers and file I/O have to stay out of experiments.
* The original seal path built a full DAG in memory. Each seek loaded and sorted it again and returned all IDs. On this machine a pre-change release binary with 10,000 counter events took 213.16 ms median and 381.21 ms p95 over 20 seeks, 11,203 appends/s, 7,937,624 bytes and 54,214,656 bytes peak RSS. This single run under concurrent development load is diagnostic only. Its state response includes all event IDs. Compare like workloads before drawing speedup conclusions.
* The delta encoding used nullable values to express deletion. JSON null could disappear after a checkpoint. No persistent temporal index, corruption scan or replay equivalence check existed.
* The analyzer compared every pair of events. A shared trace and nearby wall time were enough to call a fault causal. No edge explained a reported value. Live updates reloaded whole histories. The read-only proxy and the permissive engine CORS policy also had different trust boundaries.
* Retain the shared reducer, strict parent validation, OTel context, WebSocket resync, Compose topology and compatibility reads. Avoid a new database server and general-purpose code execution.

## Prior work and design consequences

[rr](https://rr-project.org/) records nondeterministic process inputs to preserve instruction-level behavior. [GDB reverse execution](https://sourceware.org/gdb/current/onlinedocs/gdb.html/Reverse-Execution.html) has instruction, line and call navigation. [Mozilla Web Replay](https://udn.realityripple.com/docs/Mozilla/Projects/WebReplay) recorded browser content processes for inspection in DevTools. Our unit of reversibility is one explicitly recorded event. A restored key map cannot recover arbitrary memory, registers or an HTTP peer.

[Pernosco](https://pernos.co/about/overview/) shows the value of querying a recorded history directly. [Event sourcing](https://learn.microsoft.com/en-us/azure/architecture/patterns/event-sourcing) motivates retaining immutable facts and rebuilding derived projections. Use indexed changes for fast seeks and explicit dependencies for historical questions. [OpenTelemetry propagation](https://opentelemetry.io/docs/concepts/context-propagation/) ties observations together across boundaries. Parent IDs and vector clocks add evidence about order that trace membership alone cannot provide.

[FoundationDB simulation](https://apple.github.io/foundationdb/testing.html) illustrates controlled scheduling and reproducible fault injection. Our narrower experiment uses a finite checkout state machine, inputs from a sealed recording, a virtual clock and a closed set of interventions. It enables a developer to compare the recorded outcome, an unchanged model control and a modified run. Model fidelity and behavioral changes must be reported separately.

## Milestones and acceptance gates

1. **Storage.** Preserve legacy reads. Compare checkpoint seeks against reduction at arbitrary cursors including deletion and JSON null. Corruption must fail verification. Fetch small pages and compact state without materializing a sealed history.
2. **Evidence.** Add four e-commerce failures to the original seven scenarios. Verify SQL outcomes and delivery using local processes. Attach bounded source, task, call and read metadata. Redact before broadcasting or persisting.
3. **Investigation.** Run CQL as a validated AST. Check six classes of questions, reject invalid cursors and report syntax offsets. Determine a shortest supported path to a failure. Label correlations and competing explanations.
4. **Experiments.** Reconstruct a supported prefix, change one typed decision, recompute dependent outcomes, compare state and keep the parent intact. Require reproducible fingerprints, nested forks, bounded parallel runs and zero service calls during branching.
5. **Studio.** Use real pages, checkpoints, queries and comparisons. Exercise rewind → inspect → branch → compare in the browser. Measure end-to-render latency independently of storage seeks.
6. **Scale and release.** Run formatting, strict lint, unit, property, process, browser and recovery checks. Measure synthetic workloads from 10k to 10M where feasible. Record exact workloads, resource limits and omissions. Keep release and deployment manual.

## Remaining research questions

A short path does not establish a unique cause. The checkout model now tests every smaller edit subset using final-state equality as an executable oracle. Extending minimization to arbitrary distributed executions would need a valid intervention model for each component. Removing log entries alone breaks parent invariants. Statistical fault localization needs a labeled population of varied passing and failing executions. Small synthetic demonstrations cannot calibrate probabilities. Use controlled single-intervention comparisons, qualitative confidence and explicit alternatives until those prerequisites are met.

## Validation record

Checked locally on 14 December 2026. Run the [verification commands](../README.md#verify-the-checkout) to reproduce the checks. GitHub Actions execution is separate from these local results.

| Gate | Local result |
| --- | --- |
| Rust and Studio | 33 Rust tests and 5 frontend tests passed. Formatting, strict Clippy and the production TypeScript bundle passed. |
| Distributed demonstration | All 11 scenarios passed in local processes and Compose. The process harness also ran four concurrent orders. The Compose harness restarted the engine and recovered the recordings. |
| Branch isolation | With demo services offline, three repairs, a seven-way sweep and nested schedules succeeded. The harness compared service files and regenerated all thirteen branches after terminating the engine. |
| Model invariants | Both checkpoints produced identical normalized histories across 128 combinations of representative decisions. A mismatching control prevented publication. |
| Local application | The Python warehouse sample recorded six events including a failed reservation. HTTP capture tests checked service allowlisting, schema handling and sensitive values. |
| Browser | The packaged UI passed playback, query, causal links, source, comparison, verification and four viewport sizes. The separate scale trial fetched a bounded page on every jump across a 10M-event recording. |
| Scale | Measured 10K, 100K and 1M from scratch. A 10M run resumed after prefix validation. The [report](BENCHMARK-LAB.md) separates resumed ingestion from whole-history measurements. |
