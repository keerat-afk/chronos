use anyhow::Result;
use chronos::{
    clock::Clock,
    model::{Effect, Event},
    store::{Store, now_ms},
};
use serde_json::json;
use std::time::Instant;
use uuid::Uuid;

fn resource_usage() -> (u64, f64, f64) {
    let mut usage = unsafe { std::mem::zeroed::<libc::rusage>() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } != 0 {
        return (0, 0.0, 0.0);
    }
    #[cfg(target_os = "macos")]
    let rss = usage.ru_maxrss as u64;
    #[cfg(not(target_os = "macos"))]
    let rss = usage.ru_maxrss as u64 * 1024;
    let user = usage.ru_utime.tv_sec as f64 + usage.ru_utime.tv_usec as f64 / 1_000_000.0;
    let system = usage.ru_stime.tv_sec as f64 + usage.ru_stime.tv_usec as f64 / 1_000_000.0;
    (rss, user, system)
}
fn main() -> Result<()> {
    let count = std::env::args()
        .nth(1)
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(10_000);
    let path = std::env::args()
        .nth(2)
        .unwrap_or_else(|| format!("/tmp/chronos-bench-{}.db", Uuid::new_v4()));
    let store = Store::open(&path)?;
    store.create_run("benchmark", "synthetic")?;
    let mut clock = Clock::new("bench");
    let start = Instant::now();
    for i in 0..count {
        clock.tick();
        store.append(&Event {
            id: format!("e{i:08}"),
            run_id: "benchmark".into(),
            service: "bench".into(),
            kind: "counter".into(),
            lamport: clock.lamport,
            vector: clock.vector.clone(),
            parents: if i == 0 {
                vec![]
            } else {
                vec![format!("e{:08}", i - 1)]
            },
            trace_id: "benchmark".into(),
            span_id: "benchmark".into(),
            time_ms: now_ms(),
            detail: json!({"index":i}),
            effect: Some(Effect::Set {
                key: "counter".into(),
                value: json!(i),
            }),
            external: false,
        })?;
    }
    let ingest = start.elapsed();
    let seal_start = Instant::now();
    store.seal("benchmark")?;
    let seal = seal_start.elapsed();
    let mut samples = Vec::new();
    for i in 0..20 {
        let cursor = if count == 0 { 0 } else { count * (i + 1) / 20 };
        let at = Instant::now();
        let _ = store.state_at("benchmark", cursor)?;
        samples.push(at.elapsed().as_secs_f64() * 1000.0);
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let (rss, cpu_user, cpu_system) = resource_usage();
    println!(
        "{}",
        serde_json::to_string_pretty(
            &json!({"events":count,"ingest_seconds":ingest.as_secs_f64(),"events_per_second":if ingest.as_secs_f64()>0.0 {count as f64/ingest.as_secs_f64()} else {0.0},"seal_seconds":seal.as_secs_f64(),"replay_median_ms":samples[9],"replay_p95_ms":samples[18],"storage_bytes":store.bytes()?,"bytes_per_event":if count>0 {store.bytes()? as f64/count as f64} else {0.0},"peak_rss_bytes":rss,"cpu_user_seconds":cpu_user,"cpu_system_seconds":cpu_system,"platform":std::env::consts::OS})
        )?
    );
    Ok(())
}
