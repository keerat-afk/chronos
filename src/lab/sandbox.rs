//! Closed checkout model. No dynamic evaluation, IO, wall clock, RNG or task spawning.
//! The scheduler picks one ready worker at a time. Vector clocks preserve the
//! independence of the two workers, even though the physical log is linear.
use super::Plan;
use crate::{
    model::{AppState, Effect, Event, Vector},
    replay::apply,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::panic::Location;

pub(super) struct Machine {
    pub events: Vec<Event>,
    pub state: AppState,
    order: String,
    tick: u64,
}

fn set(key: impl Into<String>, value: Value) -> Option<Effect> {
    Some(Effect::Set {
        key: key.into(),
        value,
    })
}

impl Machine {
    // Reuse the immutable part of the recording up to the quote decision.
    pub fn run(
        input: &[Event],
        mut state: AppState,
        cursor: usize,
        plan: &Plan,
        id: &str,
    ) -> Result<Self> {
        ensure!(
            cursor <= 4 && input.len() >= 5,
            "checkpoint must precede the pricing decision"
        );
        let mut events = Vec::<Event>::new();
        for (i, e) in input.iter().take(4).enumerate() {
            let mut e = e.clone();
            ensure!(
                e.service == "gateway"
                    && e.lamport < 1_000
                    && e.vector.values().all(|v| *v < 1_000),
                "invalid checkout prefix"
            );
            e.parents = e
                .parents
                .iter()
                .map(|parent| {
                    let p = input[..i]
                        .iter()
                        .position(|x| &x.id == parent)
                        .context("invalid prefix parent")?;
                    Ok(events[p].id.clone())
                })
                .collect::<Result<_>>()?;
            e.run_id = id.into();
            e.id = format!("{i:03}-{id}");
            if i >= cursor {
                apply(&mut state, &e);
            }
            events.push(e);
        }
        let order = events[0].detail["order_id"]
            .as_str()
            .context("missing order")?
            .to_string();
        ensure!(
            events[0].kind == "order_received"
                && events[1].detail["function"] == "quote"
                && state.get("gateway/quantity") == Some(&json!(2))
                && state.get("gateway/unit_price_cents") == Some(&json!(2500))
                && state.len() == 3
                && state.contains_key(&format!("gateway/order/{order}")),
            "unsupported checkout inputs"
        );
        let mut m = Self {
            events,
            state,
            order,
            tick: 0,
        };
        m.execute(plan);
        Ok(m)
    }

    #[track_caller]
    fn emit(
        &mut self,
        service: &str,
        kind: &str,
        parents: &[usize],
        mut detail: Value,
        effect: Option<Effect>,
    ) -> usize {
        let i = self.events.len();
        // One actor per service in this finite model. Advancing it always
        // preserves its local predecessor, even when it reads an older result.
        let mut parents = parents.to_vec();
        if let Some(last) = self.events.iter().rposition(|e| e.service == service)
            && !parents.contains(&last)
        {
            parents.push(last);
        }
        let mut vector = Vector::new();
        for &p in &parents {
            for (key, &value) in &self.events[p].vector {
                let x = vector.entry(key.clone()).or_default();
                *x = (*x).max(value);
            }
        }
        *vector.entry(service.into()).or_default() += 1;
        let site = Location::caller();
        let line = site.line() as usize;
        let start = line.saturating_sub(4);
        let snippet = include_str!("sandbox.rs")
            .lines()
            .skip(start)
            .take(8)
            .collect::<Vec<_>>()
            .join("\n");
        detail["source"] =
            json!({"file":"src/lab/sandbox.rs","line":line,"start_line":start+1,"snippet":snippet});
        detail["order_id"] = json!(self.order);
        detail["model"] = json!(super::MODEL);
        detail["virtual_ms"] = json!(self.tick);
        let e = Event {
            id: format!("{i:03}-{}", self.events[0].run_id),
            run_id: self.events[0].run_id.clone(),
            service: service.into(),
            kind: kind.into(),
            vector,
            lamport: self.events[i - 1].lamport + 1,
            parents: parents.iter().map(|&p| self.events[p].id.clone()).collect(),
            trace_id: self.events[0].trace_id.clone(),
            span_id: format!("model-{service}"),
            time_ms: self.events[3].time_ms.saturating_add(self.tick),
            detail,
            effect,
            external: false,
        };
        apply(&mut self.state, &e);
        self.events.push(e);
        i
    }

    fn execute(&mut self, p: &Plan) {
        let discount = self.emit(
            "gateway",
            "variable_mutation",
            &[3],
            json!({"function":"quote","variable":"discount_cents","expected_cents":500}),
            set("discount_cents", json!(p.discount_cents)),
        );
        let total = self.state["gateway/quantity"].as_i64().unwrap()
            * self.state["gateway/unit_price_cents"].as_i64().unwrap()
            - p.discount_cents;
        let quote=self.emit("gateway","variable_mutation",&[2,3,discount],
            json!({"function":"quote","variable":"total_cents","reads":["gateway/quantity","gateway/unit_price_cents","gateway/discount_cents"]}),
            set("total_cents",json!(total)));
        let ret=self.emit("gateway","function_return",&[quote],
            json!({"function":"quote","value":total,"call_id":self.events[1].detail["call_id"],"reads":["gateway/total_cents"]}),None);
        let dispatch=self.emit("gateway","task_scheduled",&[ret],
            json!({"ready":["inventory","payment"],"deadline_ms":p.timeout_ms,"reads":["gateway/total_cents"]}),None);
        let mut joined = vec![];
        let mut success = true;
        let tasks = if p.payment_first {
            ["payment", "inventory"]
        } else {
            ["inventory", "payment"]
        };
        for service in tasks {
            let finish = self.tick + 10;
            if p.timeout_ms < finish {
                self.tick = p.timeout_ms;
                let timeout = self.emit(
                    "gateway",
                    "timeout",
                    &[dispatch],
                    json!({"waiting_for":service,"deadline_ms":self.tick}),
                    None,
                );
                joined.push(timeout);
                success = false;
                break;
            }
            self.tick = finish;
            let started = self.emit(
                service,
                "task_started",
                &[dispatch],
                json!({"task":service}),
                None,
            );
            let (end, ok) = if service == "inventory" {
                self.inventory(started, p)
            } else {
                self.payment(started, p, total)
            };
            success &= ok;
            joined.push(end);
        }
        if total != 4500 {
            let mismatch = self.emit(
                "gateway",
                "order_total_incorrect",
                &[quote],
                json!({"expected_cents":4500,"actual_cents":total,"reads":["gateway/total_cents"]}),
                None,
            );
            joined.push(mismatch);
            success = false;
        }
        self.emit(
            "gateway",
            if success {
                "order_completed"
            } else {
                "order_failed"
            },
            &joined,
            json!({}),
            set(
                format!("order/{}", self.order),
                json!({"status":if success{"complete"}else{"failed"}}),
            ),
        );
    }
    fn inventory(&mut self, start: usize, p: &Plan) -> (usize, bool) {
        if !p.db_success {
            return (
                self.emit(
                    "inventory",
                    "database_failure",
                    &[start],
                    json!({"rollback":true}),
                    None,
                ),
                false,
            );
        }
        let stock = self.emit(
            "inventory",
            "database_operation",
            &[start],
            json!({"initial_boxes":10}),
            set("stock/widget", json!(9)),
        );
        (
            self.emit(
                "inventory",
                "inventory_reserved",
                &[stock],
                json!({"reads":["inventory/stock/widget"]}),
                set(format!("reservation/{}", self.order), json!(true)),
            ),
            true,
        )
    }
    fn payment(&mut self, start: usize, p: &Plan, total: i64) -> (usize, bool) {
        let response = self.emit(
            "payment",
            "network_response",
            &[start],
            json!({"approved":p.api_approved}),
            None,
        );
        if !p.api_approved {
            return (
                self.emit("payment", "payment_declined", &[response], json!({}), None),
                false,
            );
        }
        let authorized = self.emit(
            "payment",
            "payment_authorized",
            &[response],
            json!({}),
            set(format!("payment/{}", self.order), json!("authorized")),
        );
        let call = self.emit(
            "payment",
            "function_call",
            &[authorized],
            json!({"function":"capture","call_id":"capture"}),
            None,
        );
        if !p.job_success {
            let fault = self.emit(
                "payment",
                "exception",
                &[call],
                json!({"function":"capture","call_id":"capture","rollback":true}),
                None,
            );
            return (
                self.emit("payment", "job_failed", &[fault], json!({}), None),
                false,
            );
        }
        let charge = self.emit(
            "payment",
            "database_operation",
            &[call],
            json!({"reads":["gateway/total_cents"]}),
            set("charged_cents", json!(total)),
        );
        let ret = self.emit(
            "payment",
            "function_return",
            &[charge],
            json!({"function":"capture","call_id":"capture","reads":["payment/charged_cents"]}),
            None,
        );
        if p.duplicate {
            let second = self.emit(
                "payment",
                "database_operation",
                &[ret],
                json!({"reads":["payment/charged_cents","gateway/total_cents"]}),
                set("charged_cents", json!(2 * total)),
            );
            return (
                self.emit(
                    "payment",
                    "duplicate_delivery",
                    &[second],
                    json!({"records":2,"actual_cents":2*total,"expected_cents":total}),
                    None,
                ),
                false,
            );
        }
        (ret, true)
    }
}
