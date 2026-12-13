//! Finite public GET collector: bounded tasks/bytes/queue, immutable spool, no unknown retries.
use crate::{Limits, adapter::Venue, json, run};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json as value};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    sync::{Mutex, Semaphore, mpsc},
    task::JoinSet,
    time::{Instant, sleep, timeout},
};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Format {
    Jsonl,
    Snapshot {
        venue: Venue,
        stream: String,
        instrument: String,
    },
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub url: String,
    pub format: Format,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub source: String,
    pub pages: Vec<Page>,
    pub workers: usize,
    pub queue_capacity: usize,
    pub max_response_bytes: usize,
    pub max_attempts: usize,
    pub allow_public_https: bool,
}
#[derive(Deserialize, Serialize)]
struct Receipt {
    status: u16,
    sha256: String,
    received_ts_ms: i64,
    retry_at_ms: Option<i64>,
}
fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn now() -> Result<i64, String> {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_millis(),
    )
    .map_err(|e| e.to_string())
}
pub fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    Read::take(
        File::open(path).map_err(|e| e.to_string())?,
        limit as u64 + 1,
    )
    .read_to_end(&mut bytes)
    .map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err("file exceeds byte bound".into());
    }
    Ok(bytes)
}
fn put(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let temporary = path.with_extension(format!(
        "{}-{}.partial",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|e| e.to_string())?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|e| e.to_string())?;
    drop(file);
    let linked = fs::hard_link(&temporary, path).map_err(|e| e.to_string());
    let _ = fs::remove_file(&temporary);
    linked
}
fn response(raw: &[u8]) -> Result<(u16, Option<u64>, &[u8]), String> {
    let mut start = 0;
    loop {
        let end = raw[start..]
            .windows(4)
            .position(|b| b == b"\r\n\r\n")
            .ok_or("incomplete HTTP headers")?
            + start;
        if end > 65536 {
            return Err("HTTP header bound exceeded".into());
        }
        let text = std::str::from_utf8(&raw[start..end]).map_err(|e| e.to_string())?;
        let mut lines = text.split("\r\n");
        let first = lines.next().ok_or("missing status")?;
        if !first.starts_with("HTTP/") {
            return Err("not an HTTP response".into());
        }
        let status: u16 = first
            .split_whitespace()
            .nth(1)
            .ok_or("missing status code")?
            .parse()
            .map_err(|_| "invalid HTTP status")?;
        start = end + 4;
        if (100..200).contains(&status) {
            continue;
        }
        let mut retry = None;
        for line in lines {
            if let Some((key, val)) = line.split_once(':')
                && key.eq_ignore_ascii_case("retry-after")
            {
                if retry.is_some() {
                    return Err("ambiguous Retry-After".into());
                }
                let val = val.trim();
                let seconds = match val.parse::<u64>() {
                    Ok(n) => n,
                    Err(_) => {
                        let date = chrono::DateTime::parse_from_rfc2822(val)
                            .map_err(|_| "invalid Retry-After")?;
                        (date.timestamp_millis().saturating_sub(now()?).max(0) as u64)
                            .div_ceil(1000)
                    }
                };
                retry = Some(seconds);
            }
        }
        return Ok((status, retry, &raw[start..]));
    }
}
fn validate(m: &Manifest) -> Result<(), String> {
    if !crate::account::valid_id(&m.source)
        || m.source.contains('/')
        || m.pages.is_empty()
        || m.pages.len() > 64
        || !(1..=4).contains(&m.workers)
        || !(1..=16).contains(&m.queue_capacity)
        || !(1024..=1048576).contains(&m.max_response_bytes)
        || !(1..=3).contains(&m.max_attempts)
        || m.pages.len() * m.max_attempts * (m.max_response_bytes + 65536) > 256 * 1024 * 1024
    {
        return Err("collector source/finite request/worker/queue/byte bounds invalid".into());
    }
    for page in &m.pages {
        if std::mem::discriminant(&page.format) != std::mem::discriminant(&m.pages[0].format) {
            return Err(
                "one manifest must use either JSONL pages or raw snapshots throughout".into(),
            );
        }
        let url = &page.url;
        if url.len() > 4096
            || !url.is_ascii()
            || url.bytes().any(|b| b <= 32)
            || url.contains(['@', '#', '\\'])
        {
            return Err("invalid URL; credentials/fragments are unsupported".into());
        }
        if let Some(rest) = url.strip_prefix("http://127.0.0.1:") {
            let port = rest
                .split('/')
                .next()
                .unwrap_or_default()
                .parse::<u16>()
                .map_err(|_| "loopback URL requires explicit port and path")?;
            if port == 0 || !rest.contains('/') {
                return Err("invalid loopback endpoint".into());
            }
        } else if !(m.allow_public_https
            && url.starts_with("https://")
            && url[8..].split('/').next().is_some_and(|s| !s.is_empty()))
        {
            return Err(
                "only explicit loopback HTTP or opted-in public HTTPS GET is supported".into(),
            );
        }
        if let Format::Snapshot {
            stream, instrument, ..
        } = &page.format
            && (!crate::account::valid_id(stream) || !crate::account::valid_id(instrument))
        {
            return Err("invalid snapshot stream/instrument".into());
        }
    }
    Ok(())
}
struct Shared {
    stop: Arc<AtomicBool>,
    cooldown: Mutex<Instant>,
    requests: AtomicUsize,
    limited: AtomicUsize,
    blocked: AtomicUsize,
}
async fn fetch(url: &str, limit: usize) -> Result<(Vec<u8>, bool), String> {
    // Native curl supplies TLS; disable its config, redirects, globbing and built-in retries.
    let mut command = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    command
        .args([
            "--disable",
            "--silent",
            "--show-error",
            "--globoff",
            "--http1.1",
            "--suppress-connect-headers",
            "--include",
            "--proto",
            "=http,https",
            "--max-redirs",
            "0",
            "--connect-timeout",
            "5",
            "--max-time",
            "15",
            "--max-filesize",
            &limit.to_string(),
            "--url",
            url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|_| "cannot start installed curl")?;
    let mut stdout = child.stdout.take().ok_or("curl stdout missing")?;
    let mut bytes = Vec::new();
    let read = timeout(
        Duration::from_secs(17),
        AsyncReadExt::take(&mut stdout, (limit + 65536 + 1) as u64).read_to_end(&mut bytes),
    )
    .await;
    if !matches!(read, Ok(Ok(_))) || bytes.len() > limit + 65536 {
        let _ = child.kill().await;
        let _ = child.wait().await;
        return Ok((bytes, false));
    }
    let status = timeout(Duration::from_secs(2), child.wait()).await;
    let success = matches!(status,Ok(Ok(code)) if code.success());
    if !success {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    Ok((bytes, success))
}
async fn page(
    m: &Manifest,
    index: usize,
    spool: &Path,
    shared: &Shared,
) -> Result<Vec<u8>, String> {
    let config = &m.pages[index];
    for attempt in 0..m.max_attempts {
        let prefix = spool.join(format!("page-{index:03}-attempt-{attempt}"));
        let intent = prefix.with_extension("intent.json");
        let raw_path = prefix.with_extension("http");
        let receipt_path = prefix.with_extension("receipt.json");
        let (raw, receipt) = if receipt_path.exists() {
            let receipt: Receipt = json::parse(&read_bounded(&receipt_path, 4096)?)?;
            let raw = read_bounded(&raw_path, m.max_response_bytes + 65536)?;
            if sha(&raw) != receipt.sha256 {
                return Err("saved HTTP response hash mismatch".into());
            }
            (raw, receipt)
        } else {
            if intent.exists() || raw_path.exists() {
                return Err(format!(
                    "page {index} attempt {attempt} outcome UNKNOWN; no automatic retry"
                ));
            }
            loop {
                if shared.stop.load(Ordering::SeqCst) {
                    return Err("collector canceled before next request".into());
                }
                let until = *shared.cooldown.lock().await;
                if until <= Instant::now() {
                    break;
                }
                sleep((until - Instant::now()).min(Duration::from_millis(100))).await;
            }
            put(&intent,&serde_json::to_vec(&value!({"page":index,"attempt":attempt,"url_sha256":sha(config.url.as_bytes()),"started_ts_ms":now()?})).map_err(|e|e.to_string())?)?;
            shared.requests.fetch_add(1, Ordering::SeqCst);
            let (raw, success) = fetch(&config.url, m.max_response_bytes).await?;
            let received_ts_ms = now()?;
            put(&raw_path, &raw)?;
            if !success {
                return Err(format!(
                    "page {index} transport outcome UNKNOWN; response retained; no automatic retry"
                ));
            }
            let (status, retry, body) = response(&raw)?;
            if body.len() > m.max_response_bytes {
                return Err("response body byte bound exceeded; no retry".into());
            }
            let receipt = Receipt {
                status,
                sha256: sha(&raw),
                received_ts_ms,
                retry_at_ms: retry
                    .filter(|s| *s <= 30)
                    .map(|s| now().map(|n| n + s as i64 * 1000))
                    .transpose()?,
            };
            put(
                &receipt_path,
                &serde_json::to_vec(&receipt).map_err(|e| e.to_string())?,
            )?;
            (raw, receipt)
        };
        let (status, _, body) = response(&raw)?;
        if status != receipt.status {
            return Err("HTTP receipt status mismatch".into());
        }
        if status == 429 {
            shared.limited.fetch_add(1, Ordering::SeqCst);
            let Some(until) = receipt.retry_at_ms else {
                shared.stop.store(true, Ordering::SeqCst);
                return Err(
                    "429 retained; missing/unsupported Retry-After or cooldown >30s; no retry"
                        .into(),
                );
            };
            let delay = Duration::from_millis((until - now()?).max(0) as u64);
            let mut global = shared.cooldown.lock().await;
            *global = (*global).max(Instant::now() + delay);
            drop(global);
            continue;
        }
        if status != 200 {
            return Err(format!("HTTP {status} retained; no automatic retry"));
        }
        return match &config.format {
            Format::Jsonl => {
                if index + 1 < m.pages.len() && body.last() != Some(&b'\n') {
                    return Err("nonfinal JSONL page must end at newline boundary".into());
                }
                Ok(body.to_vec())
            }
            Format::Snapshot {
                venue,
                stream,
                instrument,
            } => {
                let message: Value = json::parse(body)?;
                let mut record=serde_json::to_vec(&value!({"venue":venue,"stream":stream,"instrument":instrument,"received_ts_ms":receipt.received_ts_ms,"source_ts_ms":null,"sequence_policy":"unknown","message":message})).map_err(|e|e.to_string())?;
                record.push(b'\n');
                Ok(record)
            }
        };
    }
    Err(format!(
        "page {index} exhausted its immutable attempt allowance"
    ))
}
pub async fn collect(m: Manifest, spool: PathBuf, stop: Arc<AtomicBool>) -> Result<Value, String> {
    collect_inner(m, spool, stop, Duration::ZERO).await
}

#[cfg(feature = "fault-injection")]
pub async fn collect_with_slow_test_sink(
    m: Manifest,
    spool: PathBuf,
    stop: Arc<AtomicBool>,
    delay: Duration,
) -> Result<Value, String> {
    collect_inner(m, spool, stop, delay).await
}

async fn collect_inner(
    m: Manifest,
    spool: PathBuf,
    stop: Arc<AtomicBool>,
    test_sink_delay: Duration,
) -> Result<Value, String> {
    validate(&m)?;
    let canonical = serde_json::to_vec(&m).map_err(|e| e.to_string())?;
    if spool.exists() {
        if read_bounded(&spool.join("manifest.json"), 512 * 1024)? != canonical {
            return Err("spool belongs to another manifest; not modified".into());
        }
    } else {
        fs::create_dir(&spool).map_err(|e| e.to_string())?;
        put(&spool.join("manifest.json"), &canonical)?;
    }
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(spool.join("writer.lock"))
        .map_err(|e| e.to_string())?;
    lock.try_lock()
        .map_err(|_| "another collector owns this spool")?;
    let shared = Arc::new(Shared {
        stop,
        cooldown: Mutex::new(Instant::now()),
        requests: AtomicUsize::new(0),
        limited: AtomicUsize::new(0),
        blocked: AtomicUsize::new(0),
    });
    // Honor a saved provider cooldown across process restarts, before any new request.
    for index in 0..m.pages.len() {
        for attempt in 0..m.max_attempts {
            let path = spool.join(format!("page-{index:03}-attempt-{attempt}.receipt.json"));
            if path.exists() {
                let receipt: Receipt = json::parse(&read_bounded(&path, 4096)?)?;
                if receipt.status == 429 {
                    if let Some(at) = receipt.retry_at_ms {
                        let mut until = shared.cooldown.lock().await;
                        *until = (*until).max(
                            Instant::now()
                                + Duration::from_millis(at.saturating_sub(now()?).max(0) as u64),
                        );
                    } else {
                        shared.stop.store(true, Ordering::SeqCst);
                    }
                }
            }
        }
    }
    let manifest = Arc::new(m);
    let semaphore = Arc::new(Semaphore::new(manifest.workers));
    let (tx, mut rx) = mpsc::channel::<(usize, Result<Vec<u8>, String>)>(manifest.queue_capacity);
    let mut tasks = JoinSet::new();
    for index in 0..manifest.pages.len() {
        let (m, gate, tx, shared, spool) = (
            manifest.clone(),
            semaphore.clone(),
            tx.clone(),
            shared.clone(),
            spool.clone(),
        );
        tasks.spawn(async move {
            let permit = gate.acquire_owned().await;
            let result = if permit.is_ok() {
                page(&m, index, &spool, &shared).await
            } else {
                Err("collector semaphore closed".into())
            };
            let item = (index, result);
            if let Err(tokio::sync::mpsc::error::TrySendError::Full(item)) = tx.try_send(item) {
                shared.blocked.fetch_add(1, Ordering::SeqCst);
                let _ = tx.send(item).await;
            }
            drop(permit);
        });
    }
    drop(tx);
    let mut failures = Vec::new();
    let mut completed = 0;
    while let Some((index, result)) = rx.recv().await {
        #[cfg(feature = "fault-injection")]
        if !test_sink_delay.is_zero() {
            sleep(test_sink_delay).await;
        }
        #[cfg(not(feature = "fault-injection"))]
        let _ = test_sink_delay;
        match result {
            Ok(body) => {
                let path = spool.join(format!("page-{index:03}.jsonl"));
                let saved = if path.exists() {
                    read_bounded(&path, manifest.max_response_bytes + 4096).and_then(|prior| {
                        if prior == body {
                            Ok(())
                        } else {
                            Err("spooled page changed".into())
                        }
                    })
                } else {
                    put(&path, &body)
                };
                match saved {
                    Ok(()) => completed += 1,
                    Err(error) => failures.push(value!({"page":index,"error":error})),
                }
            }
            Err(error) => failures.push(value!({"page":index,"error":error})),
        }
    }
    while let Some(result) = tasks.join_next().await {
        if let Err(e) = result {
            failures.push(value!({"task_error":e.to_string()}));
        }
    }
    let mut output = None;
    let mut digest = None;
    if failures.is_empty() && completed == manifest.pages.len() {
        let mut page_order: Vec<usize> = (0..manifest.pages.len()).collect();
        if matches!(manifest.pages[0].format, Format::Snapshot { .. }) {
            let mut times = Vec::new();
            for index in &page_order {
                let bytes = read_bounded(
                    &spool.join(format!("page-{index:03}.jsonl")),
                    manifest.max_response_bytes + 4096,
                )?;
                let envelope: crate::adapter::Envelope = json::parse(&bytes)?;
                times.push((envelope.received_ts_ms, *index));
            }
            times.sort_unstable();
            page_order = times.into_iter().map(|(_, index)| index).collect();
        }
        // Spool each page before reordering: a slow first request cannot grow an in-memory reorder buffer.
        let path = spool.join("collected.jsonl");
        if !path.exists() {
            let partial = spool.join(format!(
                "assembled-{}-{}.partial",
                std::process::id(),
                now()?
            ));
            let mut file = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&partial)
                .map_err(|e| e.to_string())?;
            for index in &page_order {
                let mut page = File::open(spool.join(format!("page-{index:03}.jsonl")))
                    .map_err(|e| e.to_string())?;
                std::io::copy(&mut page, &mut file).map_err(|e| e.to_string())?;
            }
            file.sync_all().map_err(|e| e.to_string())?;
            file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
            let report = run(BufReader::new(&mut file), None, Limits::default())?;
            if report.errors > 0 {
                return Err("collected source fails existing validator; partial preserved, no complete export".into());
            }
            drop(file);
            fs::hard_link(&partial, &path).map_err(|e| e.to_string())?;
            fs::remove_file(partial).map_err(|e| e.to_string())?;
        }
        let report = run(
            BufReader::new(File::open(&path).map_err(|e| e.to_string())?),
            None,
            Limits::default(),
        )?;
        if report.errors > 0 {
            return Err("saved collected source no longer validates".into());
        }
        let mut expected = Sha256::new();
        for index in &page_order {
            expected.update(read_bounded(
                &spool.join(format!("page-{index:03}.jsonl")),
                manifest.max_response_bytes + 4096,
            )?);
        }
        if report.input_sha256 != format!("{:x}", expected.finalize()) {
            return Err("assembled source differs from verified response pages".into());
        }
        digest = Some(report.input_sha256);
        output = Some(path);
    }
    Ok(
        value!({"schema":"market-collector-v1","complete":output.is_some(),"output":output,"sha256":digest,"pages_completed":completed,"pages_scheduled":manifest.pages.len(),"requests_started_this_run":shared.requests.load(Ordering::SeqCst),"rate_limit_receipts_seen":shared.limited.load(Ordering::SeqCst),"blocked_queue_sends":shared.blocked.load(Ordering::SeqCst),"workers":manifest.workers,"queue_capacity":manifest.queue_capacity,"max_response_bytes":manifest.max_response_bytes,"wire_buffer_bound_bytes":(2*manifest.workers+manifest.queue_capacity)*(manifest.max_response_bytes+65537),"buffer_scope":"Response bytes only; excludes JSON trees, task metadata, OS cache and curl subprocesses","failures":failures,"automatic_unknown_retries":0,"live_authorized":false}),
    )
}
