# LinkedIn launch post

I built **Chronos**, an open-source distributed time-travel debugging engine in Rust and React.

It records events from three concurrent demo services, stores them in an append-only SQLite log, and reconstructs application state at any recorded step. Lamport clocks, vector clocks and explicit parent IDs build a causal DAG. Full checkpoints plus incremental deltas accelerate state inspection. A WebSocket console shows the timeline, topology, graph, state, replay controls and evidence-linked failure findings.

The local demo includes real HTTP and SQLite paths for latency, outage, message drop, database failure, concurrent writes and inconsistent completion. The test suite runs all seven scenarios end to end.

The precision matters: Chronos deterministically replays **recorded state effects** for a fixed log and reducer. It does not re-execute external HTTP calls, SQL side effects or arbitrary process instructions. Its root-cause findings are inspectable heuristics, not proof of a unique cause.

The repository includes Docker Compose, architecture and debugging guides, tests, a benchmark command and a demo script. I’m sharing it for engineers interested in event sourcing, causal ordering and observability.

Source: https://github.com/keerat-afk/chronos

#Rust #DistributedSystems #Observability #EventSourcing #OpenSource
