use market_replay::journal::{self, Error, Journal};
use serde_json::json;
use std::{collections::BTreeMap, path::PathBuf};

const HELP: &str = "market-journal init --db NEW.sqlite\nmarket-journal import --db OWNED.sqlite --source ID --input FROZEN.jsonl [--page-records N]\nmarket-journal status|verify --db OWNED.sqlite --source ID\nmarket-journal recover --db OWNED.sqlite\nmarket-journal reconcile-file --db OWNED.sqlite --source ID --input SAME_FROZEN.jsonl\nmarket-journal export --db OWNED.sqlite --source ID --output NEW.jsonl\nLocal only; no source calls, automatic retries or live trading. Frozen inputs <=256MiB.\n";

fn execute() -> journal::Result<serde_json::Value> {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_else(|| "--help".into());
    if command == "--help" || command == "-h" {
        print!("{HELP}");
        return Ok(serde_json::Value::Null);
    }
    if command == "--version" {
        return Ok(
            json!({"version":env!("CARGO_PKG_VERSION"),"sqlite":journal::sqlite_version(),"fault_injection":cfg!(feature="fault-injection")}),
        );
    }
    let mut flags = BTreeMap::new();
    while let Some(flag) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| Error::Invalid(format!("value missing for{flag}")))?;
        if flags.insert(flag.clone(), value).is_some() {
            return Err(Error::Invalid(format!("duplicate flag{flag}")));
        }
    }
    let get = |name: &str| {
        flags
            .get(name)
            .map(String::as_str)
            .ok_or_else(|| Error::Invalid(format!("{name} is required")))
    };
    let allowed = match command.as_str() {
        "init" | "recover" => vec!["--db"],
        "status" | "verify" => vec!["--db", "--source"],
        "import" => vec!["--db", "--source", "--input", "--page-records"],
        "reconcile-file" => vec!["--db", "--source", "--input"],
        "export" => vec!["--db", "--source", "--output"],
        _ => return Err(Error::Invalid("unknown command; use --help".into())),
    };
    if flags.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(Error::Invalid("unsupported flag for command".into()));
    }
    let db = PathBuf::from(get("--db")?);
    let value = match command.as_str() {
        "init" => {
            drop(Journal::create(&db)?);
            json!({"created":true,"sqlite":journal::sqlite_version(),"wal":true,"synchronous":"FULL"})
        }
        "import" => {
            let records = flags
                .get("--page-records")
                .map_or(Ok(64), |v| v.parse::<i64>())
                .map_err(|_| Error::Invalid("invalid page-records".into()))?;
            json!(Journal::open(&db)?.import_file(
                get("--source")?,
                &PathBuf::from(get("--input")?),
                records
            )?)
        }
        "status" => json!(journal::status(&db, get("--source")?)?),
        "verify" => json!(journal::verify(&db, get("--source")?)?),
        "recover" => {
            json!({"changed_to_uncertain":Journal::open(&db)?.recover()?,"requests_reissued":0})
        }
        "reconcile-file" => json!(
            Journal::open(&db)?
                .reconcile_file(get("--source")?, &PathBuf::from(get("--input")?))?
        ),
        "export" => json!(journal::export(
            &db,
            get("--source")?,
            &PathBuf::from(get("--output")?)
        )?),
        _ => return Err(Error::Invalid("unknown command".into())),
    };
    Ok(
        json!({"journal_version":env!("CARGO_PKG_VERSION"),"result":value,"market_source_calls":0,"live_authorized":false}),
    )
}

fn main() {
    match execute() {
        Ok(value) => {
            if !value.is_null() {
                println!("{}", value);
            }
        }
        Err(error) => {
            let code = if matches!(error, Error::Uncertain(_) | Error::Busy) {
                2
            } else {
                1
            };
            eprintln!(
                "{}",
                json!({"error":error.to_string(),"automatic_retry":false})
            );
            std::process::exit(code);
        }
    }
}
