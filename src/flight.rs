//! Historical top of book, using the same venue decoder and book engine as depth replay.
use crate::{
    Engine, Limits, StreamKey,
    adapter::{self, Envelope},
    fixed::display,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    error::Error,
    fs::File,
    io::{BufRead, BufReader, Read},
    path::Path,
};

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;
const VERSION: &str = "market-flight.v1";

pub fn build(input: &Path, output: &Path) -> Result<Value> {
    let mut reader = BufReader::new(File::open(input)?);
    // Never open an existing database for writes. An interrupted database lacks the completion row.
    File::create_new(output)?;
    let mut db = Connection::open(output)?;
    let tx = db.transaction()?;
    tx.execute_batch("PRAGMA user_version=1;
        CREATE TABLE meta(version TEXT,sha TEXT,n INTEGER);
        CREATE TABLE markets(id INTEGER PRIMARY KEY,venue TEXT,stream TEXT,instrument TEXT,exchange_ok INTEGER,UNIQUE(venue,stream,instrument));
        CREATE TABLE ticks(m INTEGER,r INTEGER,s INTEGER,valid INTEGER,bp INTEGER,bq INTEGER,ap INTEGER,aq INTEGER);")?;
    let mut engine = Engine::new(Limits::default());
    let mut ids = BTreeMap::new();
    let mut clocks: BTreeMap<StreamKey, (Option<i64>, bool)> = BTreeMap::new();
    let mut buffer = Vec::new();
    let mut hash = Sha256::new();
    let mut count = 0i64;
    {
        let mut insert = tx.prepare("INSERT INTO ticks VALUES(?,?,?,?,?,?,?,?)")?;
        loop {
            buffer.clear();
            if (&mut reader)
                .take(1_048_577)
                .read_until(b'\n', &mut buffer)?
                == 0
            {
                break;
            }
            if buffer.len() > 1_048_576 {
                return Err("record exceeds 1 MiB".into());
            }
            hash.update(&buffer);
            let env: Envelope = crate::json::parse(&buffer)?;
            let key = (env.venue, env.stream.clone(), env.instrument.clone());
            let stream = (env.venue, env.stream.clone());
            let received = env.received_ts_ms;
            if received < 0 || engine.last_received.is_some_and(|last| received < last) {
                return Err("invalid receipt clock order".into());
            }
            let decoded = adapter::decode(&env);
            // Reject malformed envelopes instead of treating an unparseable message as an observation.
            let source = decoded
                .as_ref()
                .map_err(|e| format!("record {}: {e}", count + 1))?
                .source_ts_ms;
            let clock = clocks.entry(stream.clone()).or_insert((None, true));
            clock.1 &= source.is_some() && !matches!((clock.0, source),(Some(a), Some(b)) if b<a);
            clock.0 = source;
            let old_errors = engine.report.errors;
            engine.process_decoded(env, decoded)?;
            count += 1;
            if !ids.contains_key(&key) {
                if ids.len() >= Limits::default().books {
                    return Err("market limit exceeded".into());
                }
                tx.execute(
                    "INSERT INTO markets(venue,stream,instrument) VALUES(?,?,?)",
                    params![venue_name(key.0), key.1, key.2],
                )?;
                ids.insert(key.clone(), tx.last_insert_rowid());
            }
            // A sequence gap can invalidate every instrument on the subscription.
            let stream_error = old_errors != engine.report.errors;
            for (k, id) in &ids {
                if k != &key && !(stream_error && k.0 == stream.0 && k.1 == stream.1) {
                    continue;
                }
                let book = engine.books.get(k).filter(|b| b.valid);
                let bid = book.and_then(|b| b.bids.last_key_value());
                let ask = book.and_then(|b| b.asks.first_key_value());
                insert.execute(params![
                    id,
                    received,
                    source,
                    book.is_some(),
                    bid.map(|b| b.0),
                    bid.map(|b| b.1),
                    ask.map(|a| a.0),
                    ask.map(|a| a.1)
                ])?;
            }
        }
    }
    if count == 0 {
        return Err("empty stream".into());
    }
    for ((v, s), (_, ok)) in clocks {
        tx.execute(
            "UPDATE markets SET exchange_ok=? WHERE venue=? AND stream=?",
            params![ok, venue_name(v), s],
        )?;
    }
    tx.execute_batch(
        "CREATE INDEX receipt_clock ON ticks(m,r); CREATE INDEX exchange_clock ON ticks(m,s);",
    )?;
    let sha = format!("{:x}", hash.finalize());
    tx.execute(
        "INSERT INTO meta VALUES(?,?,?)",
        params![VERSION, sha, count],
    )?;
    tx.commit()?;
    Ok(
        json!({"events":count,"markets":ids.len(),"validation_errors":engine.report.errors,"source_sha256":sha,"index_bytes":output.metadata()?.len()}),
    )
}

fn venue_name(v: adapter::Venue) -> &'static str {
    match v {
        adapter::Venue::Kalshi => "kalshi",
        adapter::Venue::Coinbase => "coinbase",
    }
}
pub fn open(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    if db.query_row("SELECT version FROM meta", [], |r| r.get::<_, String>(0))? != VERSION {
        return Err("incompatible or incomplete flight index".into());
    }
    Ok(db)
}
pub fn at(
    db: &Connection,
    venue: &str,
    stream: &str,
    market: &str,
    ts: i64,
    exchange: bool,
    scan: bool,
) -> Result<Value> {
    if ts < 0 {
        return Err("negative query time".into());
    }
    let (id, ok): (i64, bool) = db.query_row(
        "SELECT id,exchange_ok FROM markets WHERE venue=? AND stream=? AND instrument=?",
        params![venue, stream, market],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if exchange && !ok {
        return Ok(json!({"state":"unknown_exchange_clock"}));
    }
    let clock = if exchange { "s" } else { "r" };
    let access = if scan { "NOT INDEXED" } else { "" };
    let sql = format!(
        "SELECT r,s,valid,bp,bq,ap,aq FROM ticks {access} WHERE m=? AND {clock}<=? ORDER BY {clock} DESC,rowid DESC LIMIT 1"
    );
    let mut stmt = db.prepare_cached(&sql)?;
    Ok(stmt
        .query_row(params![id, ts], |r| {
            let level = |i| -> rusqlite::Result<Value> {
                Ok(match r.get::<_, Option<i64>>(i)? {
                    Some(p) => json!([
                        display(p.into(), 8),
                        display(r.get::<_, i64>(i + 1)?.into(), 8)
                    ]),
                    None => Value::Null,
                })
            };
            Ok(
                json!({"state":if r.get::<_,bool>(2)? {"observed"}else{"unknown_book"},
            "receipt_ms":r.get::<_,i64>(0)?,"exchange_ms":r.get::<_,Option<i64>>(1)?,
            "bid":level(3)?,"ask":level(5)?}),
            )
        })
        .optional()?
        .unwrap_or_else(|| json!({"state":"before_first_record"})))
}
