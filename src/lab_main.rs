use market_replay::{account, collect, journal::Journal, orders};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const HELP: &str = "market-lab account|orders --input SCENARIO.json\nmarket-lab collect --manifest FINITE.json --spool NEW_OR_OWNED_DIR --db OWNED_JOURNAL.sqlite\nAccount/orders: offline supplied events only. Collect: explicit finite GETs, loopback by default. No orders or provider logins.\n";
fn execute() -> Result<(Value, i32), String> {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_else(|| "--help".into());
    if command == "--help" || command == "-h" {
        print!("{HELP}");
        return Ok((Value::Null, 0));
    }
    if command == "--version" {
        return Ok((
            json!({"version":env!("CARGO_PKG_VERSION"),"fault_injection":cfg!(feature="fault-injection"),"scope":"simulation and explicitly configured finite public GET collection","live_authorized":false}),
            0,
        ));
    }
    let mut flags = BTreeMap::new();
    while let Some(flag) = args.next() {
        let val = args.next().ok_or("missing flag value")?;
        if flags.insert(flag, val).is_some() {
            return Err("duplicate flag".into());
        }
    }
    let allowed = match command.as_str() {
        "account" | "orders" => vec!["--input"],
        "collect" => vec!["--manifest", "--spool", "--db"],
        _ => return Err("unknown command; use --help".into()),
    };
    if flags.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err("unsupported flag".into());
    }
    let get = |key: &str| {
        flags
            .get(key)
            .map(PathBuf::from)
            .ok_or_else(|| format!("{key} required"))
    };
    let (result, exit) = match command.as_str() {
        "account" | "orders" => {
            let bytes = collect::read_bounded(&get("--input")?, 8 * 1024 * 1024)?;
            let result = if command == "account" {
                account::simulate(&market_replay::json::parse(&bytes)?)?
            } else {
                orders::simulate(&market_replay::json::parse(&bytes)?)?
            };
            let rejected = result["events"]
                .as_array()
                .is_some_and(|v| v.iter().any(|e| e["accepted"] == false));
            (result, if rejected { 2 } else { 0 })
        }
        "collect" => {
            let manifest: collect::Manifest = market_replay::json::parse(&collect::read_bounded(
                &get("--manifest")?,
                512 * 1024,
            )?)?;
            let source = manifest.source.clone();
            let spool = get("--spool")?;
            let db = get("--db")?;
            // Verify database ownership and availability before any source request.
            drop(Journal::open(&db).map_err(|e| e.to_string())?);
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?;
            let stop = Arc::new(AtomicBool::new(false));
            let mut report = runtime.block_on(async {
                let signal_stop = stop.clone();
                let signal = tokio::spawn(async move {
                    if tokio::signal::ctrl_c().await.is_ok() {
                        signal_stop.store(true, Ordering::SeqCst);
                    }
                });
                let result = collect::collect(manifest, spool, stop).await;
                signal.abort();
                result
            })?;
            if report["complete"] == true {
                let input = PathBuf::from(
                    report["output"]
                        .as_str()
                        .ok_or("collector output missing")?,
                );
                let status = Journal::open(&db)
                    .and_then(|mut j| j.import_file(&source, &input, 64))
                    .map_err(|e| e.to_string())?;
                report["journal"] = serde_json::to_value(status).map_err(|e| e.to_string())?;
                (report, 0)
            } else {
                (report, 2)
            }
        }
        _ => return Err("unknown command".into()),
    };
    Ok((
        json!({"version":env!("CARGO_PKG_VERSION"),"result":result,"live_authorized":false}),
        exit,
    ))
}
fn main() {
    match execute() {
        Ok((value, exit)) => {
            if !value.is_null() {
                println!("{value}");
            }
            std::process::exit(exit)
        }
        Err(e) => {
            eprintln!(
                "{}",
                json!({"error":e,"automatic_unknown_retry":false,"live_authorized":false})
            );
            std::process::exit(1)
        }
    }
}
