use market_replay::{Limits, ReplayRequest, run, run_batch};
use serde_json::json;
use std::{
    env,
    fs::{File, OpenOptions},
    io::{BufReader, Read, Write},
    path::PathBuf,
};

#[cfg(feature = "server")]
mod server;

const HELP: &str = "market-replay validate --input RECORDS.jsonl [--csv NEW.csv]\nmarket-replay replay --input RECORDS.jsonl --request REQUEST.json [--csv NEW.csv]\nmarket-replay batch --input RECORDS.jsonl --requests ARRAY.json [--csv NEW.csv]\nmarket-replay serve [--port 8765] (local API and browser UI)\nOptional CLI limits: --max-record-bytes N --max-books N --max-levels N\nNo exchange connections or orders. Exit 0=valid/complete, 2=validation errors or unknown/partial, 1=I/O/config/malformed input.\n";

fn csv_cell(text: &str) -> String {
    // Spreadsheet formula injection is possible even in quoted CSV cells.
    let prefix = if text.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        "'"
    } else {
        ""
    };
    format!("\"{prefix}{}\"", text.replace('"', "\"\""))
}

fn execute() -> Result<i32, String> {
    let mut args = env::args().skip(1);
    let Some(command) = args.next() else {
        print!("{HELP}");
        return Ok(0);
    };
    if command == "--help" || command == "-h" {
        print!("{HELP}");
        return Ok(0);
    }
    if command == "--version" {
        println!("market-replay {}", env!("CARGO_PKG_VERSION"));
        return Ok(0);
    }
    if command == "serve" {
        #[cfg(feature = "server")]
        {
            return server::serve(args.collect());
        }
        #[cfg(not(feature = "server"))]
        {
            return Err("server feature not compiled; rebuild with default features".into());
        }
    }
    if command != "validate" && command != "replay" && command != "batch" {
        return Err("expected validate, replay, batch or serve; use --help".into());
    }
    let mut input = None;
    let mut request_path = None;
    let mut requests_path = None;
    let mut csv = None;
    let mut limits = Limits::default();
    let mut seen = std::collections::BTreeSet::new();
    while let Some(flag) = args.next() {
        if !seen.insert(flag.clone()) {
            return Err(format!("duplicate flag {flag}"));
        }
        let value = args
            .next()
            .ok_or_else(|| format!("value missing for {flag}"))?;
        match flag.as_str() {
            "--input" => input = Some(PathBuf::from(value)),
            "--request" => request_path = Some(PathBuf::from(value)),
            "--requests" => requests_path = Some(PathBuf::from(value)),
            "--csv" => csv = Some(PathBuf::from(value)),
            "--max-record-bytes" => {
                limits.record_bytes = value.parse().map_err(|_| "invalid record limit")?
            }
            "--max-books" => limits.books = value.parse().map_err(|_| "invalid book limit")?,
            "--max-levels" => {
                limits.levels_per_side = value.parse().map_err(|_| "invalid level limit")?
            }
            _ => return Err(format!("unknown flag {flag}")),
        }
    }
    if command != "batch" && requests_path.is_some() {
        return Err("--requests requires batch".into());
    }
    if command == "batch" {
        if request_path.is_some() {
            return Err("batch uses --requests, not --request".into());
        }
        let path = requests_path.ok_or("batch requires --requests")?;
        let mut bytes = Vec::new();
        File::open(path)
            .map_err(|e| e.to_string())?
            .take(131_073)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() > 131_072 {
            return Err("scenario file exceeds 128KiB".into());
        }
        let requests: Vec<ReplayRequest> = market_replay::json::parse(&bytes)?;
        let input = input.ok_or("--input is required")?;
        let report = run_batch(
            BufReader::new(File::open(input).map_err(|e| e.to_string())?),
            &requests,
            limits,
        )?;
        if let Some(path) = csv {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .map_err(|e| e.to_string())?;
            writeln!(file,"scenario,venue,instrument,action,quantity,latency_ms,status,filled,unfilled,vwap_floor,gross_notional,reason").map_err(|e|e.to_string())?;
            for scenario in &report.scenarios {
                let r = &scenario.result;
                let values = [
                    serde_json::json!(scenario.scenario_index),
                    r["request"]["venue"].clone(),
                    r["request"]["instrument"].clone(),
                    r["request"]["action"].clone(),
                    r["request"]["quantity"].clone(),
                    r["request"]["latency_ms"].clone(),
                    r["status"].clone(),
                    r["filled"].clone(),
                    r["unfilled"].clone(),
                    r["vwap"]["decimal_floor_8dp"].clone(),
                    r["gross_notional"].clone(),
                    r["reason"].clone(),
                ];
                let cells: Vec<String> = values
                    .iter()
                    .map(|v| {
                        csv_cell(&if v.is_null() {
                            String::new()
                        } else if let Some(s) = v.as_str() {
                            s.into()
                        } else {
                            v.to_string()
                        })
                    })
                    .collect();
                writeln!(file, "{}", cells.join(",")).map_err(|e| e.to_string())?;
            }
            file.sync_all().map_err(|e| e.to_string())?;
        }
        let exit = if report.validation.errors > 0
            || report
                .scenarios
                .iter()
                .any(|s| s.result["status"] != "complete_visible_depth_scenario")
        {
            2
        } else {
            0
        };
        serde_json::to_writer_pretty(std::io::stdout().lock(), &report)
            .map_err(|e| e.to_string())?;
        println!();
        return Ok(exit);
    }
    if command == "validate" && request_path.is_some() {
        return Err("--request is only valid with replay".into());
    }
    let request: Option<ReplayRequest> = match request_path {
        Some(path) => {
            let file = File::open(path).map_err(|e| e.to_string())?;
            let mut bytes = Vec::new();
            file.take(65_537)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            if bytes.len() > 65_536 {
                return Err("request byte limit exceeded".into());
            }
            Some(market_replay::json::parse(&bytes)?)
        }
        None if command == "replay" => return Err("replay requires --request".into()),
        None => None,
    };
    let input = input.ok_or("--input is required")?;
    let report = run(
        BufReader::new(File::open(input).map_err(|e| e.to_string())?),
        request.as_ref(),
        limits,
    )?;
    if let Some(path) = csv {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| e.to_string())?;
        writeln!(file, "category,name,value").map_err(|e| e.to_string())?;
        for (key, value) in [
            ("records", report.records),
            ("errors", report.errors),
            ("warnings", report.warnings),
        ] {
            writeln!(file, "summary,{key},{value}").map_err(|e| e.to_string())?;
        }
        for (code, count) in &report.issue_counts {
            writeln!(file, "issue,{},{}", csv_cell(code), count).map_err(|e| e.to_string())?;
        }
        if let Some(replay) = &report.replay {
            for name in ["status", "reason", "filled", "unfilled", "gross_notional"] {
                if let Some(value) = replay.get(name) {
                    writeln!(
                        file,
                        "replay,{},{}",
                        csv_cell(name),
                        csv_cell(value.as_str().unwrap_or(""))
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
        }
        file.sync_all().map_err(|e| e.to_string())?;
    }
    let complete = report
        .replay
        .as_ref()
        .is_none_or(|v| v["status"] == "complete_visible_depth_scenario");
    let exit = if report.errors > 0 || !complete { 2 } else { 0 };
    serde_json::to_writer_pretty(std::io::stdout().lock(), &report).map_err(|e| e.to_string())?;
    println!();
    Ok(exit)
}

fn main() {
    match execute() {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("{}", json!({"error":error,"live_authorized":false}));
            std::process::exit(1);
        }
    }
}
