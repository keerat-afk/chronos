# Demonstration video script (about 3 minutes)

1. **Opening (0:00–0:20):** Show Compose services and the Chronos console. State the scope precisely: event-sourced reconstruction of recorded state effects, not instruction-level process replay.
2. **Normal run (0:20–0:55):** Click **Run scenario → Normal**. Point out the three service lanes, gateway sends, inventory and payment operations, and completed order. Move the replay slider from 0 to the final event; show the state keys appearing as their effects apply.
3. **Causality (0:55–1:20):** Select a cross-service edge in the graph. Show Lamport and vector clocks in event details. Explain that a parent arrow is a recorded happens-before edge; unrelated branches can be concurrent.
4. **Latency cascade (1:20–1:50):** Run **Latency**. Select the timeout finding and follow its evidence to the inventory delay. Show the gateway's failed state and the worker's late events. Compare the normal and latency tracks.
5. **Race and invariant (1:50–2:25):** Run **Race**. Open the concurrent-write finding; point out two inventory writes to the same stock key with incomparable vector clocks. Run **Inconsistent** and show a completed order without payment authorization.
6. **Persistence and limits (2:25–3:00):** Restart the engine, reopen a run, and move the cursor. Explain full checkpoints, delta snapshots, SQLite WAL, and that HTTP/SQL side effects are recorded but never re-executed during replay. Mention current single-node and instrumentation limits.

## Suggested narration

“Chronos records the causal history of a small distributed order flow. Each service emits immutable events with logical clocks and explicit parent IDs. The replay engine validates that graph, orders it topologically, and reduces recorded state changes. I can move to any causal step without calling payment again. In the latency run, the timeout is linked to an upstream delay. In the race run, two independent workers read the same stock value and overwrite each other. These findings are backed by event IDs, so you can inspect the evidence. Chronos is an open-source local debugger for instrumented services; it does not claim to replay arbitrary machine instructions or infer unobserved dependencies.”
