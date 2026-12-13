use market_replay::{Limits, ReplayRequest, adapter::Venue, fixed, run};
use serde_json::{Value, json};
use std::io::Cursor;

fn tape(records: &[Value]) -> String {
    records.iter().map(|v| format!("{v}\n")).collect()
}

fn cb(t: i64, message: Value) -> Value {
    json!({"venue":"coinbase","stream":"s","instrument":"BTC-USD","received_ts_ms":t,"source_ts_ms":t-1,"message":message})
}

fn snap(t: i64) -> Value {
    cb(
        t,
        json!({"type":"snapshot","product_id":"BTC-USD","bids":[["99","1"]],"asks":[["100","0.5"],["101","1"]]}),
    )
}

fn req() -> ReplayRequest {
    serde_json::from_value(json!({"venue":"coinbase","stream":"s","instrument":"BTC-USD","action":"buy","quantity":"1","decision_ts_ms":120,"latency_ms":10,"max_age_ms":100})).unwrap()
}

#[test]
fn exact_decimal_rejects_precision_loss_and_invalid_numbers() {
    for s in [
        "NaN",
        "inf",
        "1e-8",
        "+1",
        " 1",
        "1.",
        ".1",
        "0.000000001",
        "9999999999999999999999999",
    ] {
        assert!(fixed::parse(s).is_err(), "{s}");
    }
    assert_eq!(fixed::parse("0.00000001").unwrap(), 1);
    assert_eq!(
        fixed::display(fixed::parse("-12.050").unwrap().into(), 8),
        "-12.05"
    );
    assert_eq!(fixed::display(i64::MIN.into(), 8), "-92233720368.54775808");
}

#[test]
fn duplicate_json_keys_and_empty_capture_are_not_silently_accepted() {
    assert!(market_replay::json::parse::<Value>(br#"{"bids":[],"bids":[["99","1"]]}"#).is_err());
    assert!(market_replay::json::parse::<Value>(br#"{"a":[{"x":0,"x":1}]}"#).is_err());
    assert!(
        market_replay::json::parse::<Value>(br#"{"a":1,"b":1.5,"c":null,"d":true,"e":"ok"}"#)
            .is_ok()
    );
    assert!(run(Cursor::new(""), None, Limits::default()).is_err());
}

#[test]
fn auction_mode_and_identity_or_source_contradictions_fail_closed() {
    for (field, value) in [
        ("auction_mode", json!(true)),
        ("product_id", json!("ETH-USD")),
        ("time", json!("1970-01-01T00:00:00.050Z")),
    ] {
        let mut record = snap(100);
        record["message"][field] = value;
        let report = run(Cursor::new(tape(&[record])), None, Limits::default()).unwrap();
        assert_eq!(report.errors, 1);
        assert!(report.books.is_empty());
    }
}

#[test]
fn negative_delta_and_source_regression_require_resnapshot() {
    let mut negative = kal(110, 2, "A", false);
    negative["message"]["msg"]["delta_fp"] = json!("-3");
    let mut reversed = kal(110, 2, "A", false);
    reversed["source_ts_ms"] = json!(90);
    for broken in [negative, reversed] {
        let report = run(
            Cursor::new(tape(&[kal(100, 1, "A", true), broken])),
            None,
            Limits::default(),
        )
        .unwrap();
        assert_eq!(report.errors, 1);
        assert_eq!(report.books[0]["valid"], false);
    }
}

#[test]
fn unrelated_stream_cannot_bracket_execution_and_spot_sell_walks_bids() {
    let mut other = snap(150);
    other["stream"] = json!("other");
    let report = run(
        Cursor::new(tape(&[snap(100), other])),
        Some(&req()),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(
        report.replay.unwrap()["reason"],
        "capture_does_not_bracket_execution_time"
    );
    let mut sell = req();
    sell.action = market_replay::Action::Sell;
    sell.quantity = "0.1".into();
    let report = run(
        Cursor::new(tape(&[snap(100), snap(150)])),
        Some(&sell),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(report.replay.unwrap()["gross_notional"], "9.9");
}

#[test]
fn both_venue_examples_replay_exactly_with_latency() {
    let input = include_str!("../examples/mixed.jsonl");
    for (request, cost, price) in [
        (
            include_str!("../examples/kalshi-request.json"),
            "4.94",
            "0.494",
        ),
        (
            include_str!("../examples/crypto-request.json"),
            "100.8",
            "100.8",
        ),
    ] {
        let request: ReplayRequest = serde_json::from_str(request).unwrap();
        let a = run(Cursor::new(input), Some(&request), Limits::default()).unwrap();
        let b = run(Cursor::new(input), Some(&request), Limits::default()).unwrap();
        let result = a.replay.as_ref().unwrap();
        assert_eq!(a.errors, 0);
        assert_eq!(result["status"], "complete_visible_depth_scenario");
        assert_eq!(result["gross_notional"], cost);
        assert_eq!(result["vwap"]["decimal_floor_8dp"], price);
        assert_eq!(
            serde_json::to_value(&a).unwrap(),
            serde_json::to_value(&b).unwrap()
        );
    }
}

#[test]
fn coinbase_updates_replace_size_and_zero_removes_level() {
    let records = [
        snap(100),
        cb(
            110,
            json!({"type":"l2update","changes":[["sell","100","0"]]}),
        ),
        snap(150),
    ];
    let report = run(Cursor::new(tape(&records)), Some(&req()), Limits::default()).unwrap();
    assert_eq!(report.replay.unwrap()["gross_notional"], "101");
}

#[test]
fn partial_depth_is_reported_without_invented_liquidity() {
    let mut request = req();
    request.quantity = "2".into();
    let r = run(
        Cursor::new(tape(&[snap(100), snap(150)])),
        Some(&request),
        Limits::default(),
    )
    .unwrap()
    .replay
    .unwrap();
    assert_eq!(r["filled"], "1.5");
    assert_eq!(r["unfilled"], "0.5");
    assert_eq!(r["status"], "partial_visible_depth_scenario");
}

#[test]
fn stale_missing_future_source_and_unbracketed_capture_stay_unknown() {
    let mut stale = req();
    stale.max_age_ms = 1;
    let a = run(
        Cursor::new(tape(&[snap(100), snap(150)])),
        Some(&stale),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(a.replay.unwrap()["reason"], "stale_book");
    let mut missing = snap(100);
    missing.as_object_mut().unwrap().remove("source_ts_ms");
    let a = run(
        Cursor::new(tape(&[missing, snap(150)])),
        Some(&req()),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(a.replay.unwrap()["reason"], "source_clock_missing");
    let mut future = snap(100);
    future["source_ts_ms"] = json!(101);
    let a = run(
        Cursor::new(tape(&[future, snap(150)])),
        Some(&req()),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(a.errors, 1);
    assert_eq!(a.replay.unwrap()["status"], "unknown");
    let a = run(
        Cursor::new(tape(&[snap(100)])),
        Some(&req()),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(
        a.replay.unwrap()["reason"],
        "capture_does_not_bracket_execution_time"
    );
}

#[test]
fn cutoff_is_strict_and_never_sorts_future_or_out_of_order_records() {
    let mut at_cutoff = snap(130);
    at_cutoff["message"]["asks"] = json!([["999", "1"]]);
    let a = run(
        Cursor::new(tape(&[snap(100), at_cutoff])),
        Some(&req()),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(a.replay.unwrap()["gross_notional"], "100.5");
    let a = run(
        Cursor::new(tape(&[snap(100), snap(150), snap(90)])),
        Some(&req()),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(a.replay.unwrap()["reason"], "receipt_order_invalid");
}

#[test]
fn malformed_depth_quarantines_instead_of_reusing_last_good_book() {
    for asks in [
        json!([["100", "1"], ["100", "2"]]),
        json!([["98", "1"]]),
        json!([["99", "1"]]),
        json!([["100", "-1"]]),
    ] {
        let mut broken = snap(110);
        broken["message"]["asks"] = asks;
        let a = run(
            Cursor::new(tape(&[snap(100), broken, snap(150)])),
            Some(&req()),
            Limits::default(),
        )
        .unwrap();
        assert_eq!(a.replay.unwrap()["reason"], "book_quarantined");
    }
}

fn kal(t: i64, seq: u64, ticker: &str, snapshot: bool) -> Value {
    let msg = if snapshot {
        json!({"market_ticker":ticker,"yes_dollars_fp":[["0.4","2"]],"no_dollars_fp":[["0.5","2"]]})
    } else {
        json!({"market_ticker":ticker,"side":"yes","price_dollars":"0.4","delta_fp":"1"})
    };
    json!({"venue":"kalshi","stream":"sid2","instrument":ticker,"received_ts_ms":t,"source_ts_ms":t-1,"sequence_policy":"contiguous","message":{"type":if snapshot {"orderbook_snapshot"}else{"orderbook_delta"},"seq":seq,"sid":2,"msg":msg}})
}

#[test]
fn multiplexed_sequence_is_global_and_gap_quarantines_other_books() {
    let records = [
        kal(100, 1, "A", true),
        kal(101, 2, "B", true),
        kal(102, 3, "A", false),
        kal(103, 5, "A", true),
    ];
    let a = run(Cursor::new(tape(&records)), None, Limits::default()).unwrap();
    assert_eq!(a.issue_counts["sequence_gap"], 1);
    assert_eq!(a.books[0]["valid"], true); // A has a new full snapshot.
    assert_eq!(a.books[1]["valid"], false); // B still needs its own resnapshot.
    assert_eq!(a.issue_counts.get("sequence_duplicate_or_regressed"), None);
}

#[test]
fn gap_on_first_post_execution_record_does_not_certify_missing_interval() {
    let mut request = req();
    request.venue = Venue::Kalshi;
    request.stream = "sid2".into();
    request.instrument = "A".into();
    request.action = market_replay::Action::BuyYes;
    let a = run(
        Cursor::new(tape(&[kal(100, 1, "A", true), kal(150, 3, "A", false)])),
        Some(&request),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(
        a.replay.unwrap()["reason"],
        "invalid_following_stream_boundary"
    );
}

#[test]
fn no_side_complements_yes_ladders_and_fractional_quantities_remain_exact() {
    let mut request = req();
    request.venue = Venue::Kalshi;
    request.stream = "sid2".into();
    request.instrument = "A".into();
    request.action = market_replay::Action::BuyNo;
    request.quantity = "0.25".into();
    let a = run(
        Cursor::new(tape(&[kal(100, 1, "A", true), kal(150, 2, "A", false)])),
        Some(&request),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(a.replay.unwrap()["gross_notional"], "0.15");
}

#[test]
fn legacy_units_and_malformed_wrapper_never_fall_back_to_other_ladders() {
    let legacy = json!({"venue":"kalshi","stream":"s","instrument":"A","received_ts_ms":100,"message":{"orderbook":{"yes":[[40,2]],"no":[[50,3]]}}});
    let a = run(
        Cursor::new(tape(std::slice::from_ref(&legacy))),
        None,
        Limits::default(),
    )
    .unwrap();
    assert_eq!(a.books[0]["best_ask"]["price"], "0.5");
    let mut mixed = legacy;
    mixed["message"]["orderbook"]["yes_dollars"] = json!([["0.4", "2"]]);
    let a = run(Cursor::new(tape(&[mixed])), None, Limits::default()).unwrap();
    assert_eq!(a.errors, 1);
}

#[test]
fn byte_book_and_depth_limits_fail_without_truncation() {
    let a = run(
        Cursor::new(tape(&[snap(100)])),
        None,
        Limits {
            record_bytes: 10,
            ..Limits::default()
        },
    );
    assert!(a.is_err());
    let a = run(
        Cursor::new(tape(&[snap(100)])),
        None,
        Limits {
            levels_per_side: 1,
            ..Limits::default()
        },
    )
    .unwrap();
    assert_eq!(a.errors, 1);
    let a = run(Cursor::new("{}"), None, Limits::default());
    assert!(a.is_err());
    let mut other = snap(101);
    other["instrument"] = json!("ETH-USD");
    other["message"]["product_id"] = json!("ETH-USD");
    let a = run(
        Cursor::new(tape(&[snap(100), other])),
        None,
        Limits {
            books: 1,
            ..Limits::default()
        },
    );
    assert!(a.is_err());
}

#[test]
fn iso_source_clock_and_duplicate_sequence_are_checked() {
    let mut a = snap(100);
    a.as_object_mut().unwrap().remove("source_ts_ms");
    a["message"]["time"] = json!("1970-01-01T00:00:00.099Z");
    let report = run(Cursor::new(tape(&[a])), None, Limits::default()).unwrap();
    assert_eq!(report.books[0]["source_ts_ms"], 99);
    let report = run(
        Cursor::new(tape(&[kal(100, 1, "A", true), kal(110, 1, "A", false)])),
        None,
        Limits::default(),
    )
    .unwrap();
    assert_eq!(report.issue_counts["sequence_duplicate_or_regressed"], 1);
    assert_eq!(report.books[0]["valid"], false);
}
