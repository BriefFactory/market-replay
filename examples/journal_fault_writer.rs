//! Explicit test-only child. Never compiled into the normal journal CLI.
use market_replay::journal::{FaultPoint, Journal};
use serde_json::json;
use std::{io::Write, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() != 4 {
        return Err("expected DB INPUT POINT ORDINAL".into());
    }
    let db = PathBuf::from(&args[0]);
    let input = PathBuf::from(&args[1]);
    let target = args[3].parse::<i64>()?;
    let marker = db
        .parent()
        .ok_or("test database needs a parent")?
        .join("FAULT_TEST_ONLY");
    if std::fs::read_to_string(marker)?.trim() != "MARKET_REPLAY_SYNTHETIC_FAULT_TEST_V1" {
        return Err("test-only sentinel missing; refusing to pause a writer".into());
    }
    let mut journal = Journal::open(&db)?;
    if args[2] == "disk_full" {
        journal.set_test_page_limit(journal.page_count()? + 2)?;
        match journal.import_file("fault-fixture", &input, 2) {
            Ok(_) => return Err("test page limit did not trigger".into()),
            Err(error) => {
                println!(
                    "{}",
                    json!({"expected_storage_error":error.to_string(),"pid":std::process::id()})
                );
                std::process::exit(4);
            }
        }
    }
    let point = match args[2].as_str() {
        "after_intent" => FaultPoint::AfterIntent,
        "before_commit" => FaultPoint::BeforeCommit,
        "after_commit" => FaultPoint::AfterCommit,
        _ => return Err("invalid fault point".into()),
    };
    let result =
        journal.import_with_fault_hook("fault-fixture", &input, 2, |actual, ordinal| {
            if actual == point && ordinal == target {
                println!(
                    "{}",
                    json!({"paused":actual,"ordinal":ordinal,"pid":std::process::id()})
                );
                if std::io::stdout().flush().is_err() {
                    std::process::exit(3);
                }
                loop {
                    std::thread::park();
                }
            }
        })?;
    println!("{}", json!({"completed":result}));
    Ok(())
}
