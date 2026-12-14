//! Provenance and orchestration. The pure state machine is in sandbox.rs.
mod minimize;
mod sandbox;
#[cfg(test)]
mod tests;
use crate::{
    model::{AppState, Event},
    store::Store,
};
use anyhow::{Context, Result, bail, ensure};
use sandbox::Machine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use uuid::Uuid;

const MODEL: &str = "checkout/1";
const LIMIT: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Intervention {
    pub kind: String,
    pub value: Value,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub cursor: usize,
    pub label: String,
    pub intervention: Intervention,
}
#[derive(Serialize, Deserialize, Clone, Debug)]
struct Plan {
    discount_cents: i64,
    api_approved: bool,
    job_success: bool,
    payment_first: bool,
    db_success: bool,
    timeout_ms: u64,
    duplicate: bool,
}
impl Plan {
    fn edit(&mut self, action: &Intervention) -> Result<()> {
        let yes = || action.value.as_bool().context("expected a JSON boolean");
        match action.kind.as_str() {
            "discount_cents" => {
                self.discount_cents = action
                    .value
                    .as_i64()
                    .filter(|v| (0..5000).contains(v))
                    .context("discount must be 0..4999 cents")?
            }
            "timeout_ms" => {
                self.timeout_ms = action
                    .value
                    .as_u64()
                    .filter(|v| *v <= 60_000)
                    .context("deadline must be 0..60000 ms")?
            }
            "api_approved" => self.api_approved = yes()?,
            "job_success" => self.job_success = yes()?,
            "payment_first" => self.payment_first = yes()?,
            "db_success" => self.db_success = yes()?,
            "duplicate" => self.duplicate = yes()?,
            _ => bail!("unknown checkout intervention"),
        }
        Ok(())
    }
    fn options(&self) -> Value {
        let choice = |kind: &str, label: &str, description: &str, default_value: Value| json!({ "kind":kind,"label":label,"description":description,"default_value":default_value });
        json!([
            choice(
                "discount_cents",
                "Discount (cents)",
                "Set the quote discount to an integer from 0 to 4999.",
                json!(if self.discount_cents == 500 { 0 } else { 500 })
            ),
            choice(
                "api_approved",
                "Payment response",
                "Would the payment provider approve this order?",
                json!(!self.api_approved)
            ),
            choice(
                "job_success",
                "Capture result",
                "Return successfully from capture, or throw and roll back.",
                json!(!self.job_success)
            ),
            choice(
                "payment_first",
                "Payment runs first",
                "Select the first ready worker. Each needs 10 virtual ms.",
                json!(!self.payment_first)
            ),
            choice(
                "db_success",
                "Inventory write",
                "Commit the stock update, or roll back.",
                json!(!self.db_success)
            ),
            choice(
                "timeout_ms",
                "Deadline (ms)",
                "Stop before starting a worker that would finish after the deadline.",
                json!(if self.timeout_ms >= 20 { 15 } else { 50 })
            ),
            choice(
                "duplicate",
                "Redelivery",
                "Deliver the capture message a second time.",
                json!(!self.duplicate)
            )
        ])
    }
}

fn base(store: &Store, id: &str) -> Result<(String, Plan)> {
    let stats = store.stats(id)?;
    ensure!(
        stats["sealed"] == true && stats["events"].as_u64().unwrap_or(0) <= LIMIT as u64,
        "requires a sealed checkout recording"
    );
    let head = store.page(id, 0, 5)?;
    ensure!(
        head.len() == 5
            && head[0].kind == "order_received"
            && head[4].detail["variable"] == "discount_cents",
        "missing the instrumented quote"
    );
    if let Some(meta) = store.branch(id)? {
        ensure!(meta["model"] == MODEL, "unsupported parent model version");
        return Ok((
            meta["root_id"].as_str().context("missing root")?.into(),
            serde_json::from_value(meta["plan"].clone())?,
        ));
    }
    let scenario = head[0].detail["scenario"]
        .as_str()
        .context("missing scenario")?;
    ensure!(
        matches!(
            scenario,
            "wrong_total" | "normal" | "duplicate" | "job_failure"
        ),
        "unsupported scenario for checkout/1"
    );
    let discount = store
        .state_fast(id, 5)?
        .state
        .get("gateway/discount_cents")
        .and_then(Value::as_i64)
        .filter(|x| (0..5000).contains(x))
        .context("invalid discount mutation")?;
    let history = store.ordered_events(id)?;
    let seen = |kind: &str| history.iter().any(|e| e.kind == kind);
    Ok((
        id.into(),
        Plan {
            discount_cents: discount,
            api_approved: seen("payment_authorized"),
            job_success: !seen("job_failed"),
            payment_first: false,
            db_success: seen("inventory_reserved"),
            timeout_ms: 50,
            duplicate: seen("duplicate_delivery"),
        },
    ))
}
pub fn options(store: &Store, id: &str, cursor: usize) -> Result<Value> {
    if cursor > 4 || !store.checkpoints(id)?.contains(&cursor) {
        return Ok(json!([]));
    }
    match base(store, id) {
        Ok((_, p)) => Ok(p.options()),
        Err(_) => Ok(json!([])),
    }
}

pub fn changes(left: &AppState, right: &AppState) -> Vec<Value> {
    left.keys().chain(right.keys()).collect::<BTreeSet<_>>().into_iter()
        .filter(|k|left.get(*k)!=right.get(*k))
        .map(|key|json!({"key":key,"before":left.get(key),"after":right.get(key),"before_present":left.contains_key(key),"after_present":right.contains_key(key)})).collect()
}

// Ignore storage identifiers but retain causal structure, clocks and data.
fn fingerprint(events: &[Event]) -> Result<String> {
    let mut hash = Sha256::new();
    for (i, event) in events.iter().enumerate() {
        let mut e = event.clone();
        e.id = i.to_string();
        e.run_id.clear();
        for parent in &mut e.parents {
            *parent = events[..i]
                .iter()
                .position(|x| x.id == *parent)
                .context("invalid event parent")?
                .to_string();
        }
        hash.update(serde_json::to_vec(&e)?);
        hash.update([0]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn divergence(left: &[Event], right: &[Event]) -> Option<usize> {
    left.iter()
        .zip(right)
        .position(|(a, b)| {
            (a.service.as_str(), &a.kind, &a.effect, &a.detail, &a.vector)
                != (b.service.as_str(), &b.kind, &b.effect, &b.detail, &b.vector)
        })
        .map(|x| x + 1)
        .or_else(|| (left.len() != right.len()).then_some(left.len().min(right.len()) + 1))
}
fn status(state: &AppState) -> Value {
    state
        .iter()
        .find(|(key, _)| key.starts_with("gateway/order/"))
        .map(|(_, v)| v["status"].clone())
        .unwrap_or(Value::Null)
}

fn experiment(
    store: &Store,
    parent: &str,
    request: &Request,
    id: &str,
) -> Result<(Vec<Event>, Value)> {
    ensure!(
        request.label.chars().count() <= 80
            && !request.label.chars().any(char::is_control)
            && !request.label.contains('@'),
        "use a short non-sensitive label"
    );
    let (root, control_plan) = base(store, parent)?;
    let mut plan = control_plan.clone();
    plan.edit(&request.intervention)?;
    let cursor = request.cursor;
    ensure!(
        cursor <= 4 && store.checkpoints(parent)?.contains(&cursor),
        "choose checkpoint 0 or 4 before the quote decision"
    );
    let input = store.ordered_events(parent)?;
    let restored = store.state_fast(parent, cursor)?.state;
    let control = Machine::run(&input, restored.clone(), cursor, &control_plan, id)?;
    let recorded = store.state_fast(parent, input.len())?.state;
    ensure!(
        recorded == control.state,
        "unchanged model failed the final state fidelity check"
    );
    let run = Machine::run(&input, restored, cursor, &plan, id)?;
    let first = divergence(&control.events, &run.events);
    let delta = changes(&control.state, &run.state);
    let before = status(&recorded);
    let after = status(&run.state);
    let explanation = match first {
        Some(n) => format!(
            "Changing {} to {} first changes {} at model event {n}. Order {} → {}. {} state keys differ. The unchanged model matched the recorded final state.",
            request.intervention.kind,
            request.intervention.value,
            run.events
                .get(n - 1)
                .map(|e| e.kind.as_str())
                .unwrap_or("termination"),
            before.as_str().unwrap_or("unknown"),
            after.as_str().unwrap_or("unknown"),
            delta.len()
        ),
        None => "The intervention produced the same modeled execution as the control.".into(),
    };
    let original = if parent == root {
        control_plan.clone()
    } else {
        base(store, &root)?.1
    };
    let minimum = minimize::minimize(&input, &original, &plan, &run.state)?;
    let control_path = minimize::witness(&control.events, first);
    let changed_path = minimize::witness(&run.events, first);
    let metadata = json!({"id":id,"label":request.label,"parent_id":parent,"root_id":root,"cursor":cursor,"model":MODEL,"intervention":request.intervention,
        "model_sha256":format!("{:x}",Sha256::digest(include_bytes!("sandbox.rs"))),
        "minimum":minimum,"control_path":control_path,"branch_path":changed_path,
        "plan":plan,"control":control_plan,"first_divergence":first,"control_matches_recorded_state":true,
        "parent_sha256":fingerprint(&input)?,"control_sha256":fingerprint(&control.events)?,"sha256":fingerprint(&run.events)?,
        "before":before,"after":after,"changed_keys":delta.iter().map(|d|&d["key"]).collect::<Vec<_>>(),"explanation":explanation});
    Ok((run.events, metadata))
}

pub fn fork(store: &Store, parent: &str, request: &Request) -> Result<Value> {
    let id = Uuid::new_v4().to_string();
    let (events, meta) = experiment(store, parent, request, &id)?;
    store.insert_branch(&id, "experiment", &events, &meta)?;
    Ok(meta)
}

pub fn verify(store: &Store, id: &str) -> Result<Value> {
    let mut result = store.verify(id)?;
    if let Some(meta) = store.branch(id)? {
        let parent = meta["parent_id"].as_str().context("missing parent")?;
        let request = serde_json::from_value(
            json!({"cursor":meta["cursor"],"label":meta["label"],"intervention":meta["intervention"]}),
        )?;
        let (events, expected) = experiment(store, parent, &request, id)?;
        ensure!(
            expected == meta && events == store.ordered_events(id)?,
            "branch does not reproduce with this checkout build"
        );
        result["reproduced"] = json!(true);
        result["sha256"] = meta["sha256"].clone();
    }
    Ok(result)
}

pub fn compare(store: &Store, a: &str, b: &str) -> Result<Value> {
    ensure!(
        store.is_sealed(a)? && store.is_sealed(b)?,
        "comparison requires sealed recordings"
    );
    let na = store.count(a)?;
    let nb = store.count(b)?;
    let left = store.state_fast(a, na)?.state;
    let right = store.state_fast(b, nb)?.state;
    let delta = changes(&left, &right);
    let meta = store
        .branch(b)?
        .filter(|m| m["parent_id"] == a)
        .or(store.branch(a)?.filter(|m| m["parent_id"] == b));
    let (first, description) = if let Some(m) = meta {
        (m["first_divergence"].clone(), m["explanation"].clone())
    } else if na.max(nb) <= LIMIT
        && base(store, a)
            .ok()
            .zip(base(store, b).ok())
            .is_some_and(|(l, r)| l.0 == r.0)
    {
        let baseline = |id: &str| {
            Machine::run(
                &store.page(id, 0, 5)?,
                AppState::new(),
                0,
                &base(store, id)?.1,
                "control",
            )
        };
        let n = divergence(&baseline(a)?.events, &baseline(b)?.events);
        (
            json!(n),
            json!(
                "Compared both plans in the same checkout model. Divergence is the first different model decision."
            ),
        )
    } else {
        (
            Value::Null,
            json!(
                "Independent recordings. State keys include order IDs. No common causal origin is assumed."
            ),
        )
    };
    Ok(
        json!({"left":left,"right":right,"changes":delta,"first_divergence":first,"explanation":description}),
    )
}
