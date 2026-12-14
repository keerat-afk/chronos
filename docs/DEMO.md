# A $5 discount that cost an order

A box contains two widgets at $25 each. The customer should receive a $5 promotion. In the `wrong_total` scenario the gateway drops the promotion. A synthetic payment of $50 commits in the local ledger before the gateway rejects the order. Can the missing discount explain both outcomes?

## Three-minute video script

Start the local stack with `docker compose up --build` and open [Chronos Studio](http://localhost:5173). Use a fresh recording from this version. Older recordings lack the pricing variables.

| Time | Show | Say |
| --- | --- | --- |
| 0:00–0:25 | Choose **Wrong total**, then **Record**. Select the last event and open **State**. | “The order failed, but payment recorded 5,000 cents. Where did that number come from?” |
| 0:25–0:55 | Open **Evidence**. Follow event IDs from the failure to the incorrect quote. | “These links come from recorded parent IDs and declared reads. The quote used a discount of zero. A bad pricing rule could also explain the mismatch.” |
| 0:55–1:20 | In **CQL** run `FIRST CHANGE "gateway/discount_cents"`. Back on **Timeline**, inspect event 5 in **Source** and step back to 4. | “Here is the line that recorded the discount. One step earlier we have two widgets and a unit price of 2,500 cents. The discount hasn’t been applied yet.” |
| 1:20–1:55 | Click **Fork**. Select **After event #4**, **Discount (cents)** and JSON number `500`. Name the branch **Apply promotion**. Click **Run branch & compare**. | “I can test the missing promotion in a local checkout model. The model first has to reproduce the recorded final state with the original inputs.” |
| 1:55–2:25 | Inspect **Compare**. Point to the changed total, charged amount and order status. | “The first change is event 5. The quote and charge both become 4,500 cents. The modeled order completes. The original recording still shows the failed order.” |
| 2:25–3:00 | Open **Timeline → Storage → Verify replay** on the branch. Return to its parent in **Executions**. | “Verification reruns the saved model and checks the recorded branch. No payment is repeated. This result supports a fix within this checkout model. It cannot refund the original charge or guarantee what a production provider would do.” |

## Follow the recording

```mermaid
sequenceDiagram
    participant G as Gateway
    participant I as Inventory
    participant P as Payment
    participant W as Capture worker
    G->>G: Quote one two-widget box
    par Reserve stock
        G->>I: POST /work
        I->>I: Read and update stock in SQLite
        I-->>G: Reservation or failure
    and Authorize and capture
        G->>P: POST /work with quote
        P->>P: Insert authorization
        P->>W: Enqueue capture with trace context
        W->>W: Commit or roll back SQLite transaction
        opt Charge committed
            W->>W: Write and remove temporary receipt
        end
        W-->>P: Acknowledge result
        P-->>G: Capture outcome
    end
    G->>G: Reconcile quote and join outcomes
    G->>G: Seal recording with engine
```

[The service binary](../src/bin/service.rs) runs in three processes. Each instrumented operation sends the engine an event with a stable ID across retries. The **gateway** opens a trace, records assignments in `quote`, dispatches HTTP requests concurrently and joins the returned contexts. **Inventory** reserves one box. **Payment** inserts an authorization and hands the amount to a background task. Authorization and capture are distinct effects. The order status is a separate gateway decision.

[The payment worker](../src/bin/service/jobs.rs) consumes a Tokio channel with 16 slots. A full queue makes producers wait. A one-shot acknowledgement lets the payment handler wait for the final event before responding. `capture` executes an SQLite transaction in a blocking task. `spool` creates a uniquely named receipt beside the configured service database, flushes the generated message ID and amount, records the byte count, and removes the file. An abrupt process exit can leave a receipt. The queue is in memory and loses pending jobs if the process exits.

Each message carries the sending event ID, logical clocks and OpenTelemetry trace context. The receiver merges the maximum observed clock values and allocates a local vector component for the task. This keeps independent inventory handlers distinguishable. Parent IDs record known dependencies. The quote explicitly declares the three variables used to calculate its result. A source snippet shows the recording call site at build time. Thread and Tokio task IDs identify where the recorder ran. They do not recover every thread switch or every uninstrumented function.

## Faults to inspect

| Scenario | Controlled change | Inspect |
| --- | --- | --- |
| `normal` | No injected fault | A completed order, nine boxes left and 4,500 cents charged |
| `wrong_total` | Skip the promotion | Event 5 sets zero, event 6 computes 5,000, the ledger commits and reconciliation fails |
| `duplicate` | Redeliver one capture ID after the first commit | Two rows with that message ID total 9,000 cents because the ledger lacks an idempotency constraint |
| `delayed_message` | Hold the producer for 120 ms before enqueueing | The measured interval from scheduling to consumption exceeds a 50 ms budget. The capture succeeds |
| `job_failure` | Write zero cents after inserting the charge | A real SQLite CHECK violation rolls back the insert. The authorization survives |
| `database` | Set stock to SQL NULL | SQLite rejects the update. The original ten boxes remain |
| `race` | Two inventory handlers rendezvous after reading the same stock value | Both write nine. Two reservations should have left eight |
| `latency` | Sleep 650 ms inside the inventory handler against a 300 ms HTTP deadline | The gateway fails and inventory still commits. The shared trace and timing suggest a cause without proving an edge from the delay to the timeout |
| `drop` | Skip the payment request after the send attempt | No payment handler runs. The local delivery failure and reservation remain visible |
| `outage` | Payment returns an application-level unavailable response | Inventory succeeds and the gateway fails |
| `inconsistent` | Force completion despite an unavailable payment response | An order completes without a causal authorization |

The original runs use real HTTP and local SQLite. Message loss, outages and timing differences are deliberately introduced by these handlers. No third-party payment provider, network traffic interceptor or external queue is involved. Independent tasks can interleave differently on each recording. Chronos reconstructs recorded effects in causal order. The [checkout model](../src/lab/sandbox.rs) separately explores a bounded set of alternative decisions for `normal`, `wrong_total`, `duplicate` and `job_failure`. Its scheduler uses virtual time. It does not rewind the service databases, reissue requests or touch receipts.

### Second experiment — same failure, different consequences

Fork **Apply promotion** at checkpoint 4. Choose **Deadline (ms)** and enter `15`. Each modeled worker requires 10 virtual milliseconds. Inventory finishes and payment times out. Fork that child again, choose **Payment runs first** and enter `true`. The order still fails, but this time a charge appears without a stock reservation. Compare the two children to see why checking only the final order status would miss the effect of the scheduling change.

## Reproduce and diagnose

From the repository root, run the tests individually to isolate the failing layer.

```sh
cargo test --bin chronos-service
python3 tests/e2e.py
python3 tests/lab_e2e.py
```

- **A duplicate or rollback behaves unexpectedly.** Start in `jobs::capture`. The unit tests use an in-memory SQLite connection to check committed amounts and rollback isolation. Compare the SQL row count with the `records` field of the charge event.
- **A cross-service edge is missing.** Follow `run_gateway_inner`, `run_worker_inner` and `jobs::consume`. Compare the sending event ID with the receiving event’s parents. The process test checks clock monotonicity along every parent edge, paired function spans, source positions, receipt cleanup, actual database rows and four concurrent orders.
- **The branch is unavailable.** Use a freshly sealed supported recording at checkpoint 4. Check the gateway state for quantity 2 and unit price 2,500 before changing the discount. The laboratory test stops the checkout services, compares three repairs, varies all seven model inputs independently, then tests the nested scheduling example. It kills and restarts its own engine, verifies all thirteen branches and checks that the original histories and service files are unchanged.
- **Only Compose behaves differently.** Run `python3 tests/compose_e2e.py` against a disposable local stack. This test creates eleven recordings and restarts that stack’s engine to check persistence.

## Checkout timing sample

`python3 tests/e2e.py --timings` runs the process tests, then makes ten sequential gateway requests per selected scenario. Each sample starts before sending the request and ends when the response is decoded. These are elapsed times through HTTP, instrumentation, worker activity, SQLite and sealing. They cannot isolate recorder overhead. Startup and compilation are excluded.

One local run used a macOS Apple M2, Rust 1.100.1, the debug profile, loopback HTTP, temporary databases and concurrent development activity.

| Scenario | Recorded events | Median ms | Maximum ms |
| --- | ---: | ---: | ---: |
| Normal | 30 | 39.34 | 64.55 |
| Wrong total | 31 | 23.50 | 25.20 |
| Duplicate | 38 | 29.70 | 32.73 |
| Job failure | 28 | 21.69 | 23.55 |
| Delayed message | 31 | 152.92 | 176.64 |

## LinkedIn draft

My test checkout said “order failed.” The payment ledger said $50 had been charged. Inventory had already set the item aside.

I wanted to know which earlier decision could explain all three.

I built Chronos to record what happened across services and step back through it. In this example, the checkout dropped a $5 discount. The payment worker charged the full amount before the final price check rejected the order.

In Chronos Studio, I went back to the moment before the discount was calculated and created a separate timeline. I changed one value from 0 to 500 cents. The checkout model calculated $45 and the order completed.

The important detail for me was testing that idea with the checkout services switched off. The original payment record stayed untouched. I could compare both timelines and see what changed.

The lab uses Rust, SQLite, OpenTelemetry and React. Right now it works with explicitly recorded events and a small set of checkout experiments. I’d love to hear which failure you’d want to investigate this way.
