use anyhow::{Result, ensure};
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

fn generate(clock: &mut Clock, i: usize) -> Event {
    clock.tick();
    Event {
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
    }
}

// Resume only after comparing every committed event to the generator. Timestamps
// are observations and the only input allowed to vary between processes.
fn validate_prefix(store: &Store) -> Result<usize> {
    let runs = store.runs()?;
    ensure!(
        runs.len() == 1
            && runs[0].id == "benchmark"
            && runs[0].scenario == "synthetic"
            && !runs[0].sealed,
        "expected one unsealed synthetic benchmark run"
    );
    let mut clock = Clock::new("bench");
    let mut n = 0;
    store.visit_ordered("benchmark", |event| {
        let mut expected = generate(&mut clock, n);
        expected.time_ms = event.time_ms;
        ensure!(
            event == &expected,
            "unexpected event in benchmark prefix at {n}"
        );
        n += 1;
        Ok(())
    })?;
    Ok(n)
}

fn generate_batches(
    first: usize,
    count: usize,
    batch: usize,
    store: Option<&Store>,
) -> Result<f64> {
    let mut clock = Clock::new("bench");
    clock.lamport = first as u64;
    clock.vector.insert("bench".into(), first as u64);
    let start = Instant::now();
    for offset in (first..count).step_by(batch) {
        let events: Vec<_> = (offset..(offset + batch).min(count))
            .map(|i| generate(&mut clock, i))
            .collect();
        if let Some(store) = store {
            ensure!(
                store.append_batch(&events)? == events.len(),
                "incomplete batch"
            );
            if offset / 500_000 != (offset + events.len()) / 500_000 {
                eprintln!(
                    "{} committed, {:.2}s this segment",
                    offset + events.len(),
                    start.elapsed().as_secs_f64()
                );
            }
        } else {
            std::hint::black_box(&events);
        }
    }
    Ok(start.elapsed().as_secs_f64())
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let count: usize = args.next().as_deref().unwrap_or("10000").parse()?;
    let path_arg = args.next();
    let batch: usize = args.next().as_deref().unwrap_or("256").parse()?;
    let mode = args.next();
    let resume = mode.as_deref() == Some("--resume");
    ensure!(
        (mode.is_none() || resume)
            && args.next().is_none()
            && count > 0
            && (1..=65_536).contains(&batch),
        "usage: chronos-bench COUNT [PATH|-] [BATCH_SIZE] [--resume]"
    );
    let temporary = path_arg.as_deref().is_none_or(|p| p == "-");
    let path = path_arg.filter(|p| p != "-").unwrap_or_else(|| {
        std::env::temp_dir()
            .join(format!("chronos-bench-{}.db", Uuid::new_v4()))
            .display()
            .to_string()
    });
    if resume {
        ensure!(
            !temporary && std::path::Path::new(&path).is_file(),
            "--resume requires an existing benchmark file"
        );
    } else {
        ensure!(
            !std::path::Path::new(&path).exists(),
            "please choose an unused benchmark database path"
        );
    }
    let store = Store::open(&path)?;
    let first = if resume {
        validate_prefix(&store)?
    } else {
        store.create_run("benchmark", "synthetic")?;
        0
    };
    ensure!(count >= first, "target is smaller than the recorded prefix");
    eprintln!("starting at {first} of {count} events");
    let added = count - first;
    let baseline = generate_batches(first, count, batch, None)?;
    let ingest = generate_batches(first, count, batch, Some(&store))?;
    eprintln!("sealing {count} events");
    let seal_start = Instant::now();
    ensure!(store.seal("benchmark")? == count);
    let seal = seal_start.elapsed().as_secs_f64();
    let mut queries = vec![];
    let mut replay = vec![];
    let mut pages = vec![];
    let mut seed = 42_u64;
    for _ in 0..200 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let cursor = seed as usize % count + 1;
        let start = Instant::now();
        let view = store.state_fast("benchmark", cursor)?;
        replay.push(start.elapsed().as_secs_f64() * 1000.);
        ensure!(view.state.get("bench/counter") == Some(&json!(cursor - 1)));
        let start = Instant::now();
        let first = store.first_change("benchmark", "bench/counter")?;
        queries.push(start.elapsed().as_secs_f64() * 1000.);
        ensure!(first == Some(1));
        let start = Instant::now();
        let events = store.page("benchmark", cursor - 1, 32)?;
        pages.push(start.elapsed().as_secs_f64() * 1000.);
        ensure!(events[0].lamport == cursor as u64);
    }
    let start = Instant::now();
    eprintln!("verifying {count} events");
    store.verify("benchmark")?;
    let verify = start.elapsed().as_secs_f64();
    let stats = store.stats("benchmark")?;
    let bytes = store.bytes()?;
    for samples in [&mut queries, &mut replay, &mut pages] {
        samples.sort_by(f64::total_cmp);
    }
    let (rss, user, system) = resource_usage();
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "events":count,"resumed_from":first,"new_events":added,"batch_size":batch,"generation_seconds":baseline,
            "ingest_seconds":ingest,"added_us_per_event":(ingest-baseline)*1e6/added as f64,
            "events_per_second":added as f64/ingest,"seal_seconds":seal,"verification_seconds":verify,
            "replay_median_ms":replay[99],"replay_p95_ms":replay[189],
            "query_median_ms":queries[99],"query_p95_ms":queries[189],
            "page32_median_ms":pages[99],"page32_p95_ms":pages[189],
            "storage_bytes":bytes,"bytes_per_event":bytes as f64/count as f64,
            "raw_over_compressed":stats["raw_bytes"].as_f64().unwrap()/stats["compressed_bytes"].as_f64().unwrap(),
            "peak_rss_bytes":rss,"cpu_user_seconds":user,"cpu_system_seconds":system,
            "platform":std::env::consts::OS,"payload":stats
        }))?
    );
    drop(store);
    if temporary {
        std::fs::remove_file(&path)?;
    }
    Ok(())
}
