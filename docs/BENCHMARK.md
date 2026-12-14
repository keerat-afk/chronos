# Historical benchmark report

This report describes the original format before storage version 2. See the [laboratory measurements](BENCHMARK-LAB.md) for the current workload and results.

Measured on 11 December 2026 (Asia/Kolkata). Host: Apple Silicon arm64, `Mac14,7`, 8 GiB RAM, macOS 14.8.4. Rust release build (`cargo build --release --bin chronos-bench`). Docker was idle during the measurements.

## Method

Run `target/release/chronos-bench N`. Each invocation creates a fresh SQLite WAL database and appends N synthetic events in one run. Events form a parent chain and each sets the same counter key. The benchmark seals the run, then performs 20 `state_at` queries at evenly spaced cursors. Throughput measures synchronous in-process `Store::append` calls only; replay latency includes reading, validating and topologically sorting the full run, loading snapshots and reducing remaining events. Storage is the sum of the main DB, WAL and shared-memory files at process end. CPU time and peak resident memory come from `getrusage` for the whole process.

| Events | Append throughput | Seal time | Replay median | Replay p95 | Storage | Peak RSS | User + system CPU |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1,000 | 11,706 events/s | 3.6 ms | 3.23 ms | 3.85 ms | 4,541,968 B | 12.2 MB | 0.153 s |
| 5,000 | 13,095 events/s | 18.8 ms | 17.37 ms | 17.93 ms | 6,016,576 B | 41.7 MB | 0.587 s |
| 10,000 | 17,722 events/s | 40.4 ms | 37.07 ms | 39.42 ms | 7,937,624 B | 78.1 MB | 1.164 s |

The 10,000-event run used about 794 stored bytes per event at this measurement point, including allocated WAL pages. The smaller runs have a larger fixed-file overhead. Median and p95 are from 20 queries in a single invocation; these numbers are **not** confidence intervals or sustained service throughput. They exclude HTTP ingestion, WebSocket fanout, Docker networking, UI rendering, concurrent writers, and power-loss durability testing. The benchmark uses a simple counter payload; larger vectors or details increase storage and replay cost. Replay currently loads and sorts the full run for every cursor query, so cursor latency grows with run length despite checkpoints. This is an explicit scaling limit and a target for a persisted order index in future work.

## Reproduce

```bash
cargo build --release --bin chronos-bench
target/release/chronos-bench 1000
target/release/chronos-bench 5000
target/release/chronos-bench 10000
```

Each command prints machine-readable JSON. Use a fresh database path per run, or omit the path to generate one under `/tmp`. Compare runs on the same host with other intensive jobs stopped.
