# Chronos lab storage measurements

A sealed one-million-event trace took **0.429 ms median** to restore at a sampled cursor on this machine. Building that trace took **64.58 s** to record and another **10.78 s** to seal. An independent full check took **12.02 s**. Those operations have very different costs. Interactive navigation trusts previously constructed projections and checks only the records it touches.

## Experiment

Measured 14 December 2026 on Apple Silicon arm64, Mac14,7, 8 GiB RAM, macOS 14.8.4, Rust 1.100.1. Source was the working tree on `codex/counterfactual-lab` based on `8d8d5c6`. The release benchmark binary had SHA-256 `631ae82518357dba2b087fc06f97853c2c4634f4c64bdf1fdb33eb6c857dd855`. The measured build predates label search refinement, checkpoint list pagination and the return of the sealed digest from verification. The latter adds one receipt query after verification. Builds, tests and other applications could contend for the host. Each row represents one fresh process and database. These single observations carry no confidence intervals or capacity guarantees.

```sh
cargo build --release --bin chronos-bench
target/release/chronos-bench 10000
target/release/chronos-bench 100000
target/release/chronos-bench 1000000
```

The benchmark prints JSON. Arguments are event count, optional unused database path (or `-` for a temporary file), and optional events per transaction. The default batch is 256. Run `target/release/chronos-bench 10000 - 1` for a single transaction per event. A successful run removes its own generated temporary database and retains an explicit path for analysis.

[The harness](../src/bin/bench.rs) models one service ticking its clock, creating a chain of parent references and setting one named counter. It includes an index in each event's JSON detail. The input sequence is repeatable but timestamps, host load, compression and WAL allocation can vary. It measures the following operations.

1. Generate batches without storage and pass them through `black_box`. Regenerate equivalent batches and call `append_batch`. Added time per event is the difference in elapsed seconds divided by count. This estimates the extra recording work on this workload. It includes storage operations and excludes transport and OpenTelemetry export.
2. Seal once. Validate clock edges, materialize cursor order, build the state change index, generate snapshots and commit a receipt.
3. Use a seeded generator (seed 42) for 200 nonzero cursor samples. Time `state_fast`, `first_change("bench/counter")` and a page of up to 32 events at each position. Check the resulting counter, first change and first page entry. Report lower median and nearest-rank p95. The historical lookup repeatedly probes a known hot key. The random page access measures a different path through the index.
4. Time `verify` on the entire sealed run. Read the file lengths of the database, WAL and shared-memory file before closing. Record process peak resident memory and CPU time with `getrusage`. MB means 1,000,000 bytes.

### Recording and full-log work

| Events | Generate only (s) | Record incl. generation (s) | Added µs/event | Events/s | Seal (s) | Verify (s) |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 10,000 | 0.012 | 0.152 | 13.99 | 65,694 | 0.094 | 0.077 |
| 100,000 | 0.096 | 2.655 | 25.59 | 37,659 | 0.875 | 0.751 |
| 1,000,000 | 1.052 | 64.582 | 63.53 | 15,484 | 10.781 | 12.021 |

### Historical reads

| Events | Seek median / p95 (ms) | First change median / p95 (µs) | Page median / p95 (ms) | Checkpoints |
| ---: | ---: | ---: | ---: | ---: |
| 10,000 | 0.193 / 0.559 | 3.71 / 16.67 | 0.145 / 0.422 | 157 |
| 100,000 | 0.179 / 0.385 | 3.29 / 6.58 | 0.145 / 0.222 | 1,563 |
| 1,000,000 | 0.429 / 1.711 | 4.63 / 6.71 | 0.163 / 0.593 | 15,625 |

### Capacity

| Events | Raw event bytes | Compressed bytes | Raw/compressed | DB + WAL + SHM bytes | B/event | Peak RSS MB | User + system CPU (s) |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 10,000 | 2,975,557 | 1,908,684 | 1.56× | 8,505,320 | 850.53 | 13.84 | 0.343 + 0.039 |
| 100,000 | 30,155,559 | 19,166,212 | 1.57× | 70,314,312 | 703.14 | 27.56 | 2.679 + 0.908 |
| 1,000,000 | 305,555,561 | 190,994,528 | 1.60× | 670,124,160 | 670.12 | 27.34 | 27.489 + 17.564 |

Compression covers individual serialized events only. Identifiers, content hashes, labels, B-trees, checkpoint data and allocated WAL space can outweigh those savings. File length at the end differs from cumulative disk writes and maximum transient space. The counter workload has constant live state and short vectors. High-cardinality state, large details, heavy fan-in and branches with remapped identities have different costs. These measurements exclude HTTP, WebSocket delivery, query parsing, the browser and distributed service traffic.

## Comparison and profiling

I also ran the **original** benchmark harness on the original and new stores at 10,000 events. Both runs appended one event per transaction and called `state_at` at 20 evenly spaced cursors, including the full ordered ID response. The table above uses a different workload. The original 20-sample harness remains in Git at `8d8d5c6:src/bin/bench.rs`. [Earlier measurements](BENCHMARK.md) used the same old harness.

| Store | Append events/s | Seal (ms) | Replay median / p95 (ms) | DB + WAL + SHM bytes | Peak RSS MB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Original | 19,627 | 38.89 | 36.962 / 39.100 | 7,937,624 | 73.02 |
| Version 2 | 9,751 | 584.90 | 2.422 / 27.359 | 9,806,768 | 13.21 |

Version 2 reduced observed replay time and memory. It increased per-event transaction time, seal time and total file length in that comparison. The 20-query sample is particularly sensitive to scheduling. The separate batched runs should not be used to claim an equivalent single-event write speedup.

During the one-million-event recording I ran macOS `sample <benchmark-pid> 3 2 -file /tmp/chronos.sample`. Of 842 main-thread samples, 449 ended in `fsync`, 155 in `pwrite` and 27 in `pread`. The SQLite WAL checkpoint path appeared in 507 call stacks. This short sample covers only ingestion. It identifies durable writes as a bottleneck worth studying before changing serializers. A next controlled experiment would vary the WAL auto-checkpoint threshold and batch size while retaining `synchronous=FULL`, recording tail latency, transient space and recovery time.

## Ten million events after interruption

[Raw report](measurements/counter-10m.json). This is a separate recovery and scale experiment on the same machine. An interrupted 256-event batch run left **5,600,768** committed events. The resumed binary streamed the complete saved prefix through the generator comparison, checking the identities, data, parents and clocks and ignoring the original observation time. It would refuse to append to a mismatched trace. It then added **4,399,232** events in batches of 4,096 and sealed the entire history. The independent verification pass completed successfully. The release binary SHA-256 was `8a674864a6cee470742a6b376db6c2b3dc4e52be63f08039daf6602f41ed77af`.

| Phase | Actual measurement |
| --- | ---: |
| Generate remaining events without storage | 4.787 s |
| Append remaining events including generation | 990.789 s |
| Throughput of that segment only | 4,440.1 events/s |
| Added recording cost in this segment | 224.13 µs/event |
| Seal 10,000,000 events | 105.023 s |
| Verify 10,000,000 events | 88.997 s |
| Checkpoint count | 156,250 |
| Seek median / p95 | 1.512 / 4.107 ms |
| First change median / p95 | 4.37 / 10.29 µs |
| Up to 32 events median / p95 | 0.223 / 0.926 ms |
| Raw / compressed event bytes | 3,095,555,563 / 1,910,443,886 |
| Raw divided by compressed | 1.62× |
| SQLite, WAL and shared-memory files | 6,699,627,208 bytes |
| Bytes per event across those files | 669.96 |
| Peak RSS of resumed process | 39.31 MB |
| User / system CPU of resumed process | 229.95 / 185.35 s |

The timing of the initial segment was lost. There is no measured end-to-end 10M recording rate. Prefix validation is outside the timed append interval. RSS and CPU include prefix validation. Concurrent Docker builds and other tests ran during part of the append interval. These factors and the different batch size prevent a direct scaling comparison with the smaller runs. Payload compression excludes indexes and snapshots. The file size includes the WAL before connection close.

During the resumed append at roughly six million rows, a four-second macOS sample with a 2 ms interval showed 1,014 of 1,674 main-thread samples in `pread`, 278 in `fsync` and 240 in `pwrite`. During sealing, a three-second sample at the same interval found 158 of 1,312 in SHA-256 compression, 142 in `pread` and 91 in a Zstandard Huffman decode routine. These are top-of-stack samples. They help separate storage wait from hashing and decompression. They do not measure whole-phase percentages or isolate a specific SQLite index.

To reproduce the scale workload with a clean start, use the first two commands. The last command benchmarks the same sealed file in Studio. Choose a path with room for the database, WAL and temporary working space.

```sh
cargo build --locked --release --bins
target/release/chronos-bench 10000000 /tmp/chronos-counter.db 4096
npm --prefix web run build
python3 tests/studio_scale.py /tmp/chronos-counter.db
```

If recording stops before sealing, keep the database and its WAL together. With the original writer stopped, run `target/release/chronos-bench 10000000 /tmp/chronos-counter.db 4096 --resume`. This mode requires an explicit file with one unsealed synthetic counter run. It validates every prior observation before continuing. `new_events` and `resumed_from` disambiguate the measured segment. A completed run cannot be resumed. See [benchmark recovery tests](../tests/benchmark.rs).

## Studio response time

Measured 14 December 2026 in headless Chrome 159.0.8154.59 on the same arm64 Mac. The first two trials overlapped the long recording. The largest trial ran after verification. The [browser test](../web/tests/studio.mjs) emits a Home or End key, waits for the new state and event page to reach React, then waits two animation frames. This estimates time to a paint opportunity. It does not measure compositor completion. Twenty alternating seeks follow two warm-ups. The same two endpoints are visited repeatedly, so the working set is warm.

| Recording | Serving path | Page requests including warm-ups | Median ms | p95 ms | Max ms |
| --- | --- | ---: | ---: | ---: | ---: |
| 31 checkout events | Compose, Caddy and release engine | 0 | 33.2 | 33.8 | 34.0 |
| 10,000 counter events | Local Vite preview and release engine | 22 | 33.1 | 34.1 | 49.0 |
| 10,000,000 counter events | Local Vite preview and release engine | 22 | 33.2 | 33.4 | 33.5 |

[Browser summaries](measurements/studio.json) include the browser version and sample counts. The checkout fits on one page. On both counter recordings the first and last pages differ. The harness checks every request limit and the number of rendered event rows. Follow [the Studio guide](STUDIO.md) to repeat both experiments. For whole checkout elapsed time see [the process workload](DEMO.md#checkout-timing-sample).

## Why seeks are bounded

- [`store/log.rs`](../src/store/log.rs) serializes the complete event as JSON, hashes the uncompressed bytes with SHA-256 and compresses one Zstandard frame at level 1. `event_by_digest` resolves the unique content address. IDs and run IDs participate in the hash, so common prefixes of separately remapped branches do not deduplicate. The uncompressed event limit is 16 MiB. Plaintext indexed fields, search labels and snapshots remain visible in the database.
- On seal, a SQLite index orders unsigned big-endian Lamport clocks, service names and event IDs. Every parent must belong to the run, have a strictly smaller Lamport clock and a vector clock strictly before the child. Consequently the smallest remaining sorted event has no unprocessed parent, exactly matching the ready-queue tie-break in [Kahn's traversal](../src/replay.rs). The scanner caches the preceding event and looks up other parents by ID.
- [`store/projection.rs`](../src/store/projection.rs) reduces events into live state. It records the actual changed key only when the value changes. No-op deletes are skipped. Tagged delta values keep JSON null distinct from deletion. The first checkpoint is full, every fourth regular checkpoint is full and the final state gets a checkpoint. Below 10,000 events the stride is four events, otherwise it is 64. On intact sealed runs, `state_fast` decodes at most 63 tail events plus a full snapshot and up to three deltas. It leaves `ordered_ids` empty. Full snapshot size still scales with live state.
- [`store.rs`](../src/store.rs) keeps `state_at` compatible by returning all IDs, a linear operation. Live runs still validate and sort the full log. `page` is zero-offset and seeks by cursor range on sealed runs. `first_change` returns a one-based cursor from the changed-key index. Substring and kind searches can scan all labels and decode candidates. A single connection mutex serializes these operations. Long seals and verification can block concurrent requests.

## Recovery and debugging

Make a backup with SQLite's online backup operation or close all connections before copying a database. Opening an old Chronos file migrates it in one transaction. Migration rebuilds projections from the source events and discards ambiguous old deltas. Invalid events abort migration. Unknown future versions are rejected. Keep a separate backup if you need the old executable.

```sh
cargo test --lib store::
cargo test --test storage
target/release/chronos-bench 10000 /tmp/chronos-inspect.db 256
sqlite3 -readonly /tmp/chronos-inspect.db 'PRAGMA quick_check'
sqlite3 -readonly /tmp/chronos-inspect.db "EXPLAIN QUERY PLAN SELECT cursor FROM projection WHERE run_id='benchmark' AND changed='bench/counter' ORDER BY cursor LIMIT 1"
```

Use [the integration tests](../tests/storage.rs) to isolate migration, snapshot gaps, failed batch and branch rollback, digest lookup and ordering invariants. The abrupt-exit test leaves a committed WAL transaction and an uncommitted seal, then reopens the database from a separate process. Power loss remains untested. A 10,000-event regression test corrupts the bodies outside a 63-event tail and requires the late seek to succeed. A separate full verification must reject corrupted records.

`Store::verify` independently scans a sealed run, validates each event and parent edge, rebuilds expected labels, changes and snapshots and checks the ordered digest and counters against the receipt. A successful check exposes the SHA-256 digest of the concatenated, ordered binary event hashes as `log_sha256`. A seek checks only the frames and snapshots it actually reads. A missing snapshot triggers replay from the last intact point. Re-sealing regenerates damaged projections when the source log and receipt are intact. A damaged event must be restored from backup. Hashes detect accidental corruption. A malicious writer could regenerate them. Run labels and branch metadata are outside the event digest.
