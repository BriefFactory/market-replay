//! Linux process sampler. Optional collector counters distinguish queue stages.
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env,
    error::Error,
    fs,
    io::ErrorKind,
    path::Path,
    time::{Duration, Instant},
};
type Result<T> = std::result::Result<T, Box<dyn Error>>;
#[derive(Deserialize, Clone, Copy)]
struct Stages {
    pid: u32,
    start_ticks: u64,
    produced: u64,
    consumed: u64,
    sink_ns: u64,
    consumer_ns: u64,
}
fn stat(pid: u32) -> Result<(u64, u64)> {
    // comm is parenthesized and may itself contain ')' and spaces.
    let s = fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let fields: Vec<_> = s
        .rsplit_once(") ")
        .ok_or("bad proc stat")?
        .1
        .split_whitespace()
        .collect();
    if fields.len() < 20 {
        return Err("short proc stat".into());
    }
    let cpu = fields[11]
        .parse::<u64>()?
        .checked_add(fields[12].parse()?)
        .ok_or("cpu ticks overflow")?;
    Ok((fields[19].parse()?, cpu))
}
fn field(data: &str, key: &str) -> Option<u64> {
    data.lines()
        .find_map(|l| l.strip_prefix(key))
        .and_then(|s| s.split_whitespace().next()?.parse().ok())
}
struct Sample {
    ticks: u64,
    rss: Option<u64>,
    read: Option<u64>,
    write: Option<u64>,
    stages: Option<Stages>,
}
fn sample(pid: u32, birth: u64, path: Option<&String>) -> Result<Sample> {
    let status = fs::read_to_string(format!("/proc/{pid}/status"))?;
    let io = match fs::read_to_string(format!("/proc/{pid}/io")) {
        Ok(s) => Some(s),
        Err(e) if e.kind() == ErrorKind::PermissionDenied => None,
        Err(e) => return Err(e.into()),
    };
    let stages = match path {
        Some(p) => match fs::read_to_string(p) {
            Ok(s) => {
                let v: Stages = serde_json::from_str(&s)?;
                if v.pid != pid || v.start_ticks != birth || v.consumed > v.produced {
                    return Err("stage counters do not match process or queue".into());
                }
                Some(v)
            }
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        },
        None => None,
    };
    let (now, ticks) = stat(pid)?;
    if now != birth {
        return Err("PID identity changed".into());
    }
    Ok(Sample {
        ticks,
        rss: field(&status, "VmRSS:"),
        read: io.as_deref().and_then(|s| field(s, "read_bytes:")),
        write: io.as_deref().and_then(|s| field(s, "write_bytes:")),
        stages,
    })
}
fn delta(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    b?.checked_sub(a?)
}
fn run(a: &[String]) -> Result<Value> {
    if !(3..=4).contains(&a.len()) || !Path::new("/proc/self/stat").is_file() {
        return Err(
            "Linux usage: collector-profiler PID INTERVAL_MS SAMPLES [ATOMIC_STAGE_COUNTERS.json]"
                .into(),
        );
    }
    let pid = a[0].parse()?;
    let ms: u64 = a[1].parse()?;
    let n: usize = a[2].parse()?;
    if !(5..=60_000).contains(&ms) || !(2..=1_000_000).contains(&n) {
        return Err("interval 5..60000 ms, samples 2..1000000".into());
    }
    let timer = Instant::now();
    let own = std::process::id();
    let (_, cpu0) = stat(own)?;
    let (birth, _) = stat(pid)?;
    let first = sample(pid, birth, a.get(3))?;
    let mut latest = None;
    let mut peak = first.rss;
    let mut elapsed_ns = 0;
    let mut initial_stages = first.stages;
    let mut stages = first.stages;
    let mut backlog = first.stages.map(|v| v.produced - v.consumed);
    let mut count = 1;
    let mut sample_time = timer.elapsed();
    for _ in 1..n {
        std::thread::sleep(Duration::from_millis(ms));
        let t = Instant::now();
        let s = match sample(pid, birth, a.get(3)) {
            Ok(v) => v,
            Err(e)
                if e.downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == ErrorKind::NotFound)
                    && !Path::new(&format!("/proc/{pid}")).exists() =>
            {
                break;
            }
            Err(e) => return Err(e),
        };
        peak = peak.max(s.rss);
        if let Some(v) = s.stages {
            if stages.is_some_and(|p| {
                v.produced < p.produced
                    || v.consumed < p.consumed
                    || v.sink_ns < p.sink_ns
                    || v.consumer_ns < p.consumer_ns
            }) {
                return Err("stage counters regressed".into());
            }
            initial_stages.get_or_insert(v);
            stages = Some(v);
            backlog = backlog.max(Some(v.produced - v.consumed));
        }
        latest = Some(s);
        count += 1;
        sample_time += t.elapsed();
        elapsed_ns = timer.elapsed().as_nanos();
    }
    let last = latest.as_ref().unwrap_or(&first);
    let sink = delta(initial_stages.map(|s| s.sink_ns), stages.map(|s| s.sink_ns));
    let work = delta(
        initial_stages.map(|s| s.consumer_ns),
        stages.map(|s| s.consumer_ns),
    );
    let stage = match (sink, work) {
        (Some(a), Some(b)) if backlog > Some(0) && a > b.saturating_mul(2) => "storage_stage",
        (Some(a), Some(b)) if backlog > Some(0) && b > a.saturating_mul(2) => "consumer_stage",
        _ => "undetermined",
    };
    Ok(
        json!({"pid":pid,"start_ticks":birth,"samples":count,"sample_span_ns":elapsed_ns,"rss_peak_kib":peak,
        "target_cpu_ticks":last.ticks-first.ticks,"read_bytes":delta(first.read,last.read),"write_bytes":delta(first.write,last.write),
        "max_backlog":backlog,"storage_stage_ns":sink,"consumer_stage_ns":work,"dominant_measured_stage":stage,
        "sampler_cpu_ticks":stat(own)?.1-cpu0,"sampler_active_ns":sample_time.as_nanos()}),
    )
}
fn main() {
    match run(&env::args().skip(1).collect::<Vec<_>>()) {
        Ok(v) => println!("{v}"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}
