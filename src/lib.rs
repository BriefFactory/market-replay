//! Offline, bounded-memory replay. Network access and order placement are absent.
#[cfg(feature = "lab")]
pub mod account;
pub mod adapter;
#[cfg(feature = "lab")]
pub mod collect;
pub mod fixed;
#[cfg(feature = "journal")]
pub mod flight;
#[cfg(feature = "journal")]
pub mod journal;
pub mod json;
#[cfg(feature = "lab")]
pub mod orders;

use adapter::{Envelope, SequencePolicy, Side, Venue};
use fixed::{SCALE, display, parse};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::BufRead;

#[derive(Clone, Copy)]
pub struct Limits {
    pub record_bytes: usize,
    pub books: usize,
    pub levels_per_side: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            record_bytes: 1_048_576,
            books: 64,
            levels_per_side: 4096,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayRequest {
    pub venue: Venue,
    pub stream: String,
    pub instrument: String,
    pub action: Action,
    pub quantity: String,
    pub decision_ts_ms: i64,
    #[serde(default)]
    pub latency_ms: i64,
    pub max_age_ms: i64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Buy,
    Sell,
    BuyYes,
    SellYes,
    BuyNo,
    SellNo,
}

impl ReplayRequest {
    pub fn execution_time(&self) -> Result<i64, String> {
        if self.decision_ts_ms < 0
            || self.latency_ms < 0
            || self.max_age_ms < 0
            || parse(&self.quantity)? <= 0
        {
            return Err(
                "request needs nonnegative clocks/latency/age and positive exact quantity".into(),
            );
        }
        let compatible = match self.venue {
            Venue::Coinbase => matches!(self.action, Action::Buy | Action::Sell),
            Venue::Kalshi => !matches!(self.action, Action::Buy | Action::Sell),
        };
        if !compatible {
            return Err("action does not match venue (Kalshi requires explicit yes/no)".into());
        }
        self.decision_ts_ms
            .checked_add(self.latency_ms)
            .ok_or("execution timestamp overflow".into())
    }
}

type Key = (Venue, String, String);
type StreamKey = (Venue, String);

struct Book {
    bids: BTreeMap<i64, i64>,
    asks: BTreeMap<i64, i64>,
    valid: bool,
    received: i64,
    source: Option<i64>,
    reported_identity: bool,
    policy: SequencePolicy,
}

#[derive(Serialize)]
pub struct Report {
    pub schema: &'static str,
    pub records: u64,
    pub bytes: u64,
    pub input_sha256: String,
    pub snapshots: u64,
    pub deltas: u64,
    pub errors: u64,
    pub warnings: u64,
    pub issue_counts: BTreeMap<String, u64>,
    pub issue_examples: Vec<Value>,
    pub books: Vec<Value>,
    pub replay: Option<Value>,
    pub historical_availability_certified: bool,
    pub live_authorized: bool,
}

pub const MAX_SCENARIOS: usize = 128;

#[derive(Serialize)]
pub struct ScenarioResult {
    pub scenario_index: usize,
    pub result: Value,
}

#[derive(Serialize)]
pub struct BatchReport {
    pub schema: &'static str,
    pub input_passes: usize,
    pub validation: Report,
    pub scenarios: Vec<ScenarioResult>,
    pub independent_scenarios: bool,
}

fn unknown_replay(request: &ReplayRequest, at: i64, reason: &str) -> Value {
    json!({"status":"unknown", "reason":reason, "request":request, "execution_ts_ms":at,
        "fees":null, "net_profit":null, "fee_included":false,
        "historical_availability_certified":false, "live_authorized":false})
}

struct Engine {
    books: BTreeMap<Key, Book>,
    streams: BTreeMap<StreamKey, (SequencePolicy, Option<u64>)>,
    last_received: Option<i64>,
    receipt_order_invalid: bool,
    limits: Limits,
    report: Report,
}

impl Engine {
    fn new(limits: Limits) -> Self {
        Self {
            books: BTreeMap::new(),
            streams: BTreeMap::new(),
            last_received: None,
            receipt_order_invalid: false,
            limits,
            report: Report {
                schema: "market-replay.report.v1",
                records: 0,
                bytes: 0,
                input_sha256: String::new(),
                snapshots: 0,
                deltas: 0,
                errors: 0,
                warnings: 0,
                issue_counts: BTreeMap::new(),
                issue_examples: Vec::new(),
                books: Vec::new(),
                replay: None,
                historical_availability_certified: false,
                live_authorized: false,
            },
        }
    }

    fn issue(&mut self, code: &str, error: bool, detail: &str) {
        if error {
            self.report.errors += 1;
        } else {
            self.report.warnings += 1;
        }
        *self.report.issue_counts.entry(code.into()).or_default() += 1;
        if self.report.issue_examples.len() < 20 {
            self.report.issue_examples.push(json!({"record": self.report.records, "code":code,
                "severity": if error {"error"} else {"warning"}, "detail": detail.chars().take(240).collect::<String>()}));
        }
    }

    fn quarantine(&mut self, venue: Venue, stream: &str) {
        for ((v, s, _), b) in &mut self.books {
            if *v == venue && s == stream {
                b.valid = false;
            }
        }
    }

    fn process(&mut self, e: Envelope) -> Result<(), String> {
        let decoded = adapter::decode(&e);
        self.process_decoded(e, decoded)
    }

    fn process_decoded(
        &mut self,
        e: Envelope,
        decoded: Result<adapter::Event, String>,
    ) -> Result<(), String> {
        if self
            .last_received
            .is_some_and(|last| e.received_ts_ms < last)
        {
            self.receipt_order_invalid = true;
            self.issue(
                "receipt_out_of_order",
                true,
                "input must already be in recorded receipt order; it is never sorted",
            );
        }
        self.last_received = Some(
            self.last_received
                .map_or(e.received_ts_ms, |last| last.max(e.received_ts_ms)),
        );
        let event = match decoded {
            Ok(v) => v,
            Err(reason) => {
                self.quarantine(e.venue, &e.stream);
                self.issue("invalid_message", true, &reason);
                return Ok(());
            }
        };
        if event.source_ts_ms.is_none() {
            self.issue(
                "source_clock_missing",
                false,
                "receipt time is not an exchange event timestamp",
            );
        }
        if !event.identity_reported {
            self.issue(
                "identity_request_bound_only",
                false,
                "instrument comes only from caller's envelope",
            );
        }
        if e.sequence_policy == SequencePolicy::Unknown {
            self.issue(
                "sequence_unverified",
                false,
                "no contiguous sequence claim; snapshot/depth scenario only",
            );
        }
        let sk = (e.venue, e.stream.clone());
        if !self.streams.contains_key(&sk) && self.streams.len() >= self.limits.books {
            return Err("stream limit exceeded; split the input explicitly".into());
        }
        let mut sequence_error = None;
        if let Some((policy, prior)) = self.streams.get(&sk) {
            if *policy != e.sequence_policy {
                sequence_error = Some("sequence_policy_changed");
            } else if e.sequence_policy != SequencePolicy::Unknown {
                match (prior, event.sequence) {
                    (_, None) => sequence_error = Some("sequence_missing"),
                    (Some(last), Some(now)) if now <= *last => {
                        sequence_error = Some("sequence_duplicate_or_regressed")
                    }
                    (Some(last), Some(now))
                        if e.sequence_policy == SequencePolicy::Contiguous
                            && last.checked_add(1) != Some(now) =>
                    {
                        sequence_error = Some("sequence_gap")
                    }
                    _ => (),
                }
            }
        } else if e.sequence_policy != SequencePolicy::Unknown && event.sequence.is_none() {
            sequence_error = Some("sequence_missing");
        }
        // Sequence state is subscription-wide, not per ticker: multiplexed books share it.
        let prior = self.streams.get(&sk).and_then(|(_, seq)| *seq);
        let next_seq = match (prior, event.sequence) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        let policy = self
            .streams
            .get(&sk)
            .map_or(e.sequence_policy, |(policy, _)| *policy);
        self.streams.insert(sk, (policy, next_seq));
        if let Some(code) = sequence_error {
            self.quarantine(e.venue, &e.stream);
            self.issue(
                code,
                true,
                "stream quarantined; fresh advancing snapshot required for each affected book",
            );
            if !event.snapshot || code != "sequence_gap" {
                return Ok(());
            }
        }
        let key = (e.venue, e.stream.clone(), e.instrument.clone());
        if !self.books.contains_key(&key) && self.books.len() >= self.limits.books {
            return Err("book limit exceeded".into());
        }
        if event.snapshot {
            self.report.snapshots += 1;
            self.books.insert(
                key.clone(),
                Book {
                    bids: BTreeMap::new(),
                    asks: BTreeMap::new(),
                    valid: true,
                    received: e.received_ts_ms,
                    source: event.source_ts_ms,
                    reported_identity: event.identity_reported,
                    policy: e.sequence_policy,
                },
            );
        } else {
            self.report.deltas += 1;
            if !self.books.get(&key).is_some_and(|b| b.valid) {
                self.issue(
                    "delta_without_valid_snapshot",
                    true,
                    "delta cannot repair unknown or quarantined depth",
                );
                return Ok(());
            }
        }
        let result = self.apply(&key, &event, &e);
        if let Err(reason) = result {
            self.quarantine(e.venue, &e.stream);
            self.issue("invalid_book", true, &reason);
        }
        Ok(())
    }

    fn apply(&mut self, key: &Key, event: &adapter::Event, e: &Envelope) -> Result<(), String> {
        let b = self.books.get_mut(key).ok_or("book absent")?;
        b.valid = false;
        if !event.snapshot
            && matches!((b.source, event.source_ts_ms), (Some(old), Some(new)) if new < old)
        {
            return Err("source clock regressed".into());
        }
        let mut seen = BTreeSet::new();
        for change in &event.changes {
            if !seen.insert((change.side, change.price)) {
                return Err("duplicate price in snapshot/update batch".into());
            }
            let levels = match change.side {
                Side::Bid => &mut b.bids,
                Side::Ask => &mut b.asks,
            };
            let quantity = if change.additive {
                levels
                    .get(&change.price)
                    .copied()
                    .unwrap_or(0)
                    .checked_add(change.quantity)
                    .ok_or("quantity overflow")?
            } else {
                change.quantity
            };
            if quantity < 0 {
                return Err("delta would create negative depth".into());
            }
            if quantity == 0 {
                levels.remove(&change.price);
            } else {
                levels.insert(change.price, quantity);
            }
            if levels.len() > self.limits.levels_per_side {
                return Err("level limit exceeded; no silent truncation".into());
            }
        }
        if let (Some((bid, _)), Some((ask, _))) =
            (b.bids.last_key_value(), b.asks.first_key_value())
            && bid >= ask
        {
            return Err("crossed or locked book".into());
        }
        b.valid = true;
        b.received = e.received_ts_ms;
        b.source = event.source_ts_ms;
        b.reported_identity = event.identity_reported;
        Ok(())
    }

    fn replay(&self, request: &ReplayRequest) -> Result<Value, String> {
        let at = request.execution_time()?;
        let key = (
            request.venue,
            request.stream.clone(),
            request.instrument.clone(),
        );
        let unknown = |reason: &str| unknown_replay(request, at, reason);
        if self.receipt_order_invalid {
            return Ok(unknown("receipt_order_invalid"));
        }
        let Some(book) = self.books.get(&key) else {
            return Ok(unknown("no_prior_snapshot"));
        };
        if !book.valid {
            return Ok(unknown("book_quarantined"));
        }
        let Some(source) = book.source else {
            return Ok(unknown("source_clock_missing"));
        };
        if at - book.received > request.max_age_ms || at - source > request.max_age_ms {
            return Ok(unknown("stale_book"));
        }
        let wanted = parse(&request.quantity)?;
        let mut remaining = wanted;
        let mut cost = 0_i128;
        let mut legs = Vec::new();
        let complement = matches!(request.action, Action::BuyNo | Action::SellNo);
        let from_asks = matches!(
            request.action,
            Action::Buy | Action::BuyYes | Action::SellNo
        );
        let walk: Box<dyn Iterator<Item = (&i64, &i64)> + '_> = if from_asks {
            Box::new(book.asks.iter())
        } else {
            Box::new(book.bids.iter().rev())
        };
        for (&price, &available) in walk {
            if remaining == 0 {
                break;
            }
            let price = if complement { SCALE - price } else { price };
            let take = remaining.min(available);
            cost = cost
                .checked_add(i128::from(price) * i128::from(take))
                .ok_or("notional overflow")?;
            remaining -= take;
            legs.push(json!({"price":display(price.into(),8), "quantity":display(take.into(),8)}));
        }
        let filled = wanted - remaining;
        let vwap = if filled == 0 {
            Value::Null
        } else {
            json!({"numerator":cost.to_string(), "denominator":(i128::from(filled)*i128::from(SCALE)).to_string(),
                "decimal_floor_8dp":display(cost/i128::from(filled),8)})
        };
        Ok(
            json!({"status":if remaining==0 {"complete_visible_depth_scenario"} else if filled==0 {"empty_visible_depth"} else {"partial_visible_depth_scenario"},
            "request":request, "execution_ts_ms":at, "book_received_ts_ms":book.received, "source_ts_ms":book.source,
            "filled":display(filled.into(),8), "unfilled":display(remaining.into(),8),
            "gross_notional":display(cost,16), "vwap":vwap, "legs":legs,
            "sequence_policy":book.policy, "sequence_scope":"caller-declared stream; not independently certified",
            "identity_reported":book.reported_identity,
            "assumptions":["latest recorded book strictly before execution time persists until replaced", "displayed depth is not reserved; no queue or actual fill proof", "price/quantity increments and minimum orders not venue-certified"],
            "fee_included":false,"fees":null,"net_profit":null,"historical_availability_certified":false,"live_authorized":false}),
        )
    }

    fn finish(mut self, digest: String) -> Report {
        self.report.input_sha256 = digest;
        self.report.books = self.books.iter().map(|((venue,stream,instrument),b)| {
            let top = |level:Option<(&i64,&i64)>| level.map(|(p,q)|json!({"price":display((*p).into(),8),"quantity":display((*q).into(),8)}));
            json!({"venue":venue,"stream":stream,"instrument":instrument,"valid":b.valid,
                "best_bid":top(b.bids.last_key_value()),"best_ask":top(b.asks.first_key_value()),
                "bid_levels":b.bids.len(),"ask_levels":b.asks.len(),
                "total_bid_quantity":display(b.bids.values().map(|q|i128::from(*q)).sum(),8),
                "total_ask_quantity":display(b.asks.values().map(|q|i128::from(*q)).sum(),8),
                "received_ts_ms":b.received,"source_ts_ms":b.source,"identity_reported":b.reported_identity,
                "sequence_policy":b.policy,"depth_completeness":"not certified; visible captured levels only"})
        }).collect();
        self.report
    }
}

/// Process a JSONL stream without collecting its history. The caller owns the reader.
pub fn run<R: BufRead>(
    reader: R,
    request: Option<&ReplayRequest>,
    limits: Limits,
) -> Result<Report, String> {
    let requests = request.map_or(&[][..], std::slice::from_ref);
    let (mut report, mut results) = run_many(reader, requests, limits)?;
    report.replay = results.pop();
    Ok(report)
}

/// One chronological pass; each scenario independently observes the same recorded book.
pub fn run_batch<R: BufRead>(
    reader: R,
    requests: &[ReplayRequest],
    limits: Limits,
) -> Result<BatchReport, String> {
    if requests.is_empty() || requests.len() > MAX_SCENARIOS {
        return Err(format!("batch requires 1..={MAX_SCENARIOS} scenarios"));
    }
    let (validation, results) = run_many(reader, requests, limits)?;
    Ok(BatchReport {
        schema: "market-replay.batch.v1",
        input_passes: 1,
        validation,
        scenarios: results
            .into_iter()
            .enumerate()
            .map(|(scenario_index, result)| ScenarioResult {
                scenario_index,
                result,
            })
            .collect(),
        independent_scenarios: true,
    })
}

struct Pending {
    at: i64,
    selected: Option<Value>,
    bracketed: bool,
    boundary_broken: bool,
}

fn run_many<R: BufRead>(
    mut reader: R,
    requests: &[ReplayRequest],
    limits: Limits,
) -> Result<(Report, Vec<Value>), String> {
    if limits.record_bytes == 0 || limits.books == 0 || limits.levels_per_side == 0 {
        return Err("limits must be positive".into());
    }
    let mut pending: Vec<Pending> = requests
        .iter()
        .map(|r| {
            Ok(Pending {
                at: r.execution_time()?,
                selected: None,
                bracketed: false,
                boundary_broken: false,
            })
        })
        .collect::<Result<_, String>>()?;
    let mut order: Vec<usize> = (0..requests.len()).collect();
    order.sort_unstable_by_key(|&i| (pending[i].at, i));
    let mut next = 0;
    let mut waiting: BTreeMap<StreamKey, Vec<usize>> = BTreeMap::new();
    let mut engine = Engine::new(limits);
    let mut sha = Sha256::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        // read_until alone can allocate an unbounded line. Inspect each buffered chunk first.
        loop {
            let chunk = reader.fill_buf().map_err(|e| e.to_string())?;
            if chunk.is_empty() {
                break;
            }
            let end = chunk
                .iter()
                .position(|b| *b == b'\n')
                .map_or(chunk.len(), |n| n + 1);
            if line
                .len()
                .checked_add(end)
                .is_none_or(|n| n > limits.record_bytes)
            {
                return Err("record byte limit exceeded".into());
            }
            let done = chunk[end - 1] == b'\n';
            line.extend_from_slice(&chunk[..end]);
            sha.update(&chunk[..end]);
            engine.report.bytes += end as u64;
            reader.consume(end);
            if done {
                break;
            }
        }
        if line.is_empty() {
            break;
        }
        engine.report.records += 1;
        let envelope: Envelope = crate::json::parse(&line)
            .map_err(|e| format!("record {}: {e}", engine.report.records))?;
        // Strict boundary: even an event at exactly execution_ms is not assumed available.
        while let Some(&i) = order.get(next)
            && pending[i].at <= envelope.received_ts_ms
        {
            pending[i].selected = Some(engine.replay(&requests[i])?);
            waiting
                .entry((requests[i].venue, requests[i].stream.clone()))
                .or_default()
                .push(i);
            next += 1;
        }
        let boundary = if waiting.is_empty() {
            None
        } else {
            waiting.remove(&(envelope.venue, envelope.stream.clone()))
        };
        let old_errors = engine.report.errors;
        engine.process(envelope)?;
        if let Some(indices) = boundary {
            // A broken first following record cannot establish the missing interval's continuity.
            for i in indices {
                pending[i].bracketed = true;
                pending[i].boundary_broken = engine.report.errors != old_errors;
            }
        }
    }
    if engine.report.records == 0 {
        return Err("empty input is not qualified market data".into());
    }
    let results = pending
        .into_iter()
        .zip(requests)
        .map(|(state, request)| {
            let reason = if engine.receipt_order_invalid {
                Some("receipt_order_invalid")
            } else if state.boundary_broken {
                Some("invalid_following_stream_boundary")
            } else if !state.bracketed {
                Some("capture_does_not_bracket_execution_time")
            } else {
                None
            };
            match reason {
                Some(reason) => Ok(unknown_replay(request, state.at, reason)),
                None => state
                    .selected
                    .ok_or("internal replay boundary state missing".into()),
            }
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok((engine.finish(format!("{:x}", sha.finalize())), results))
}
