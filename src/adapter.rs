//! Venue semantics stop here; the engine works only with exact bid/ask events.
use crate::fixed::{SCALE, number};
use chrono::DateTime;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Venue {
    Kalshi,
    Coinbase,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SequencePolicy {
    Contiguous,
    Monotonic,
    #[default]
    Unknown,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub venue: Venue,
    pub stream: String,
    pub instrument: String,
    pub received_ts_ms: i64,
    pub source_ts_ms: Option<i64>,
    #[serde(default)]
    pub sequence_policy: SequencePolicy,
    pub message: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Side {
    Bid,
    Ask,
}

#[derive(Debug)]
pub struct Change {
    pub side: Side,
    pub price: i64,
    pub quantity: i64,
    pub additive: bool,
}

#[derive(Debug)]
pub struct Event {
    pub snapshot: bool,
    pub changes: Vec<Change>,
    pub sequence: Option<u64>,
    pub source_ts_ms: Option<i64>,
    pub identity_reported: bool,
}

fn array<'a>(v: &'a Value, key: &str) -> Result<&'a Vec<Value>, String> {
    v.get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("missing or malformed array: {key}"))
}

fn time(v: &Value) -> Result<Option<i64>, String> {
    if let Some(n) = v.get("ts_ms").or_else(|| v.get("sending_ts_ms")) {
        return n
            .as_i64()
            .filter(|t| *t >= 0)
            .map(Some)
            .ok_or("invalid source timestamp".into());
    }
    match v.get("time").or_else(|| v.get("ts")) {
        None => Ok(None),
        Some(Value::String(s)) => DateTime::parse_from_rfc3339(s)
            .map(|t| t.timestamp_millis())
            .map(Some)
            .map_err(|_| "source time must be timezone-aware RFC3339".into()),
        _ => Err("malformed source time".into()),
    }
}

fn levels(
    v: &Value,
    key: &str,
    side: Side,
    complement: bool,
    cents: bool,
    coinbase: bool,
) -> Result<Vec<Change>, String> {
    array(v, key)?
        .iter()
        .map(|row| {
            let row = row.as_array().ok_or("malformed price level")?;
            if row.len() != 2 && !(coinbase && row.len() == 3) {
                return Err(
                    "level requires price,size; Coinbase REST may also include order count".into(),
                );
            }
            let mut price = number(&row[0])?;
            if cents {
                if price % SCALE != 0 {
                    return Err("legacy cents must be integral; never infer decimal dollars".into());
                }
                price /= 100;
            }
            if !coinbase && !(0..=SCALE).contains(&price) {
                return Err("Kalshi price outside [0,1]".into());
            }
            if complement {
                price = SCALE - price;
            }
            let quantity = number(&row[1])?;
            if quantity <= 0 || (coinbase && price <= 0) {
                return Err("snapshot quantity/spot price must be positive".into());
            }
            if coinbase && row.len() == 3 && row[2].as_u64().filter(|n| *n > 0).is_none() {
                return Err("invalid Coinbase order count".into());
            }
            Ok(Change {
                side,
                price,
                quantity,
                additive: false,
            })
        })
        .collect()
}

pub fn decode(e: &Envelope) -> Result<Event, String> {
    if e.stream.is_empty()
        || e.stream.len() > 128
        || e.instrument.is_empty()
        || e.instrument.len() > 160
        || e.received_ts_ms < 0
    {
        return Err("invalid stream/instrument/receipt timestamp".into());
    }
    if !e.message.is_object() {
        return Err("message must be an object".into());
    }
    let raw = &e.message;
    if e.venue == Venue::Coinbase
        && raw
            .get("auction_mode")
            .is_some_and(|v| v.as_bool() != Some(false))
    {
        return Err("auction/unknown market mode is not a continuous spot book".into());
    }
    let kind = raw.get("type").and_then(Value::as_str);
    let body = if e.venue == Venue::Kalshi
        && matches!(kind, Some("orderbook_snapshot" | "orderbook_delta"))
    {
        raw.get("msg")
            .filter(|v| v.is_object())
            .ok_or("malformed Kalshi WS msg")?
    } else {
        raw
    };
    let identity = body
        .get("market_ticker")
        .or_else(|| body.get("ticker"))
        .or_else(|| body.get("product_id"));
    if let Some(id) = identity
        && id.as_str() != Some(&e.instrument)
    {
        return Err("instrument mismatch".into());
    }
    let source = time(body)?.or(time(raw)?);
    if let (Some(a), Some(b)) = (source, e.source_ts_ms)
        && a != b
    {
        return Err("envelope/source clock mismatch".into());
    }
    let source = source.or(e.source_ts_ms);
    if source.is_some_and(|t| t < 0 || t > e.received_ts_ms) {
        return Err("source clock after receipt or before epoch".into());
    }
    let seq_field = raw.get("seq").or_else(|| body.get("sequence"));
    let sequence = seq_field
        .map(|v| v.as_u64().ok_or("invalid sequence number"))
        .transpose()?;
    let mut changes = Vec::new();
    let snapshot;
    match e.venue {
        Venue::Kalshi => {
            if kind == Some("orderbook_delta") {
                snapshot = false;
                let yes = match body.get("side").and_then(Value::as_str) {
                    Some("yes") => true,
                    Some("no") => false,
                    _ => return Err("invalid Kalshi delta side".into()),
                };
                let price = number(body.get("price_dollars").ok_or("delta price missing")?)?;
                if !(0..=SCALE).contains(&price) {
                    return Err("Kalshi delta price outside [0,1]".into());
                }
                changes.push(Change {
                    side: if yes { Side::Bid } else { Side::Ask },
                    price: if yes { price } else { SCALE - price },
                    quantity: number(body.get("delta_fp").ok_or("delta_fp missing")?)?,
                    additive: true,
                });
            } else {
                snapshot = true;
                if kind.is_some() && kind != Some("orderbook_snapshot") {
                    return Err("unsupported Kalshi message type".into());
                }
                if body.get("orderbook_fp").is_some() && body.get("orderbook").is_some() {
                    return Err("conflicting dollar/cents wrappers".into());
                }
                let (book, yes_key, no_key, cents) = if kind == Some("orderbook_snapshot") {
                    (body, "yes_dollars_fp", "no_dollars_fp", false)
                } else if let Some(book) = body.get("orderbook_fp") {
                    if !book.is_object() {
                        return Err("malformed orderbook_fp wrapper".into());
                    }
                    (book, "yes_dollars", "no_dollars", false)
                } else if let Some(book) = body.get("orderbook") {
                    if !book.is_object() {
                        return Err("malformed orderbook wrapper".into());
                    }
                    (book, "yes", "no", true)
                } else {
                    return Err("explicit Kalshi book wrapper required".into());
                };
                if (cents
                    && (book.get("yes_dollars").is_some() || book.get("no_dollars").is_some()))
                    || (!cents && (book.get("yes").is_some() || book.get("no").is_some()))
                {
                    return Err("mixed cents/dollar ladders".into());
                }
                changes.extend(levels(book, yes_key, Side::Bid, false, cents, false)?);
                changes.extend(levels(book, no_key, Side::Ask, true, cents, false)?);
            }
        }
        Venue::Coinbase => match kind {
            Some("l2update") => {
                snapshot = false;
                for row in array(body, "changes")? {
                    let row = row
                        .as_array()
                        .filter(|a| a.len() == 3)
                        .ok_or("malformed Coinbase change")?;
                    let side = match row[0].as_str() {
                        Some("buy") => Side::Bid,
                        Some("sell") => Side::Ask,
                        _ => return Err("invalid Coinbase change side".into()),
                    };
                    let price = number(&row[1])?;
                    let quantity = number(&row[2])?;
                    if price <= 0 || quantity < 0 {
                        return Err("invalid Coinbase update price/size".into());
                    }
                    changes.push(Change {
                        side,
                        price,
                        quantity,
                        additive: false,
                    });
                }
            }
            None | Some("snapshot") => {
                snapshot = true;
                changes.extend(levels(body, "bids", Side::Bid, false, false, true)?);
                changes.extend(levels(body, "asks", Side::Ask, false, false, true)?);
            }
            _ => return Err("unsupported Coinbase message type".into()),
        },
    }
    Ok(Event {
        snapshot,
        changes,
        sequence,
        source_ts_ms: source,
        identity_reported: identity.is_some(),
    })
}
