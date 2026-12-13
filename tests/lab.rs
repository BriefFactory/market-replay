#![cfg(feature = "lab")]
use market_replay::{account, collect, orders};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
fn config() -> Value {
    json!({"starting_cash":"5000","deployment_cap":"4500","cash_floor":"500"})
}
fn account_run(events: Value) -> Value {
    account::simulate(
        &market_replay::json::parse(
            &serde_json::to_vec(&json!({"config":config(),"events":events})).unwrap(),
        )
        .unwrap(),
    )
    .unwrap()
}
fn evt(id: &str, ts: i64, event: Value) -> Value {
    json!({"id":id,"ts_ms":ts,"event":event})
}

#[test]
fn ledger_settles_profits_counts_withdrawals_once_and_marks_observed_drawdown() {
    let s = market_replay::json::parse(include_bytes!("../examples/account.json")).unwrap();
    let result = account::simulate(&s).unwrap();
    let r = &result["account"];
    assert_eq!(r["ending_equity"], "4997");
    assert_eq!(r["net_including_withdrawals"], "47");
    assert_eq!(r["realized_net"], "47");
    assert_eq!(r["withdrawals"], "50");
    assert_eq!(r["fees_paid"], "3");
    assert_eq!(r["observed_drawdown_including_withdrawals"], "151");
    assert_eq!(r["payout_count"], 1);
    assert_eq!(result["events"][2]["accepted"], false);
}
#[test]
fn fifo_fractional_basis_conserves_every_atom_and_open_equity_is_unknown() {
    let events = json!([
        evt(
            "b",
            0,
            json!({"kind":"buy","instrument":"X","quantity":"3","price":"10","fee":"0.01"})
        ),
        evt(
            "s1",
            1,
            json!({"kind":"sell","instrument":"X","quantity":"1","price":"11","fee":"0","settle_ts_ms":1})
        ),
        evt(
            "s2",
            2,
            json!({"kind":"sell","instrument":"X","quantity":"2","price":"11","fee":"0","settle_ts_ms":2})
        )
    ]);
    let r = account_run(events.clone());
    assert_eq!(r["account"]["net_including_withdrawals"], "2.99");
    let open = account_run(json!([events[0].clone()]));
    assert!(open["account"]["ending_equity"].is_null());
    assert!(open["account"]["net_including_withdrawals"].is_null());
}
#[test]
fn principal_cash_floor_short_sales_and_future_settlement_cannot_fund_trades() {
    let r = account_run(json!([
        evt("withdraw", 0, json!({"kind":"withdraw","amount":"1"})),
        evt(
            "short",
            1,
            json!({"kind":"sell","instrument":"X","quantity":"1","price":"100","fee":"0","settle_ts_ms":1})
        ),
        evt(
            "large",
            2,
            json!({"kind":"buy","instrument":"X","quantity":"46","price":"100","fee":"0"})
        ),
        evt(
            "buy",
            3,
            json!({"kind":"buy","instrument":"X","quantity":"45","price":"100","fee":"0"})
        ),
        evt(
            "sell",
            4,
            json!({"kind":"sell","instrument":"X","quantity":"45","price":"101","fee":"0","settle_ts_ms":10})
        ),
        evt(
            "reuse",
            5,
            json!({"kind":"buy","instrument":"X","quantity":"1","price":"100","fee":"0"})
        )
    ]));
    let accepted: Vec<bool> = r["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["accepted"].as_bool().unwrap())
        .collect();
    assert_eq!(accepted, vec![false, false, false, true, true, false]);
    assert_eq!(r["account"]["unsettled_proceeds"], "4545");
    assert_eq!(r["account"]["settled_cash"], "500");
}
#[test]
fn known_unsettled_loss_reduces_spendable_earnings_and_bad_input_fails() {
    let r = account_run(json!([
        evt(
            "b",
            0,
            json!({"kind":"buy","instrument":"X","quantity":"2","price":"100","fee":"0"})
        ),
        evt(
            "s",
            1,
            json!({"kind":"sell","instrument":"X","quantity":"1","price":"200","fee":"0","settle_ts_ms":1})
        ),
        evt(
            "loss",
            2,
            json!({"kind":"sell","instrument":"X","quantity":"1","price":"1","fee":"0","settle_ts_ms":10})
        ),
        evt("pay", 3, json!({"kind":"withdraw","amount":"2"}))
    ]));
    assert_eq!(r["events"][3]["accepted"], false);
    assert!(
        market_replay::json::parse::<account::Scenario>(
            br#"{"config":{},"config":{},"events":[]}"#
        )
        .is_err()
    );
    let mut s: account::Scenario =
        market_replay::json::parse(include_bytes!("../examples/account.json")).unwrap();
    s.events[1].ts_ms = -1;
    assert!(account::simulate(&s).is_err());
}

#[test]
fn zero_value_and_total_loss_are_accounted_without_inventing_an_exit_price() {
    let r = account_run(json!([
        evt(
            "buy",
            0,
            json!({"kind":"buy","instrument":"X","quantity":"1","price":"100","fee":"0"})
        ),
        evt("worthless", 1, json!({"kind":"value","prices":{"X":"0"}})),
        evt(
            "close",
            2,
            json!({"kind":"sell","instrument":"X","quantity":"1","price":"0","fee":"0","settle_ts_ms":2})
        )
    ]));
    assert_eq!(r["account"]["net_including_withdrawals"], "-100");
    assert_eq!(r["account"]["ending_equity"], "4900");
    assert_eq!(r["account"]["open_instruments"], 0);
    assert_eq!(
        r["account"]["observed_drawdown_including_withdrawals"],
        "100"
    );
}
#[test]
fn order_reservations_partial_fills_cancel_race_and_settled_payout_reconcile() {
    let s = market_replay::json::parse(include_bytes!("../examples/orders.json")).unwrap();
    let r = orders::simulate(&s).unwrap();
    assert_eq!(r["accepted_fill_count"], 3);
    assert_eq!(r["orders"][0]["state"], "canceled");
    assert_eq!(r["orders"][0]["filled"], "6");
    assert_eq!(r["orders"][1]["state"], "filled");
    assert_eq!(r["reserved_cash"], "0");
    assert_eq!(r["account"]["net_including_withdrawals"], "62");
    assert_eq!(r["account"]["ending_equity"], "5012");
    assert_eq!(r["account"]["withdrawals"], "50");
    assert_eq!(r["events"][10]["duplicate_execution"], true);
    for i in [1, 2, 6, 8, 11] {
        assert_eq!(r["events"][i]["accepted"], false);
    }
}
#[test]
fn rejected_orders_release_cash_and_contradictory_or_over_limit_fills_do_not_mutate() {
    let s:orders::Scenario=market_replay::json::parse(&serde_json::to_vec(&json!({"config":config(),"events":[
        evt("submit",0,json!({"kind":"submit","order_id":"B","instrument":"X","side":"buy","quantity":"40","limit_price":"100","fee_budget":"0","latency_ms":0})),
        evt("bad-price",1,json!({"kind":"fill","order_id":"B","execution_id":"bad","quantity":"1","price":"101","fee":"0","settle_ts_ms":1})),
        evt("reject",2,json!({"kind":"reject","order_id":"B","reason":"synthetic exchange reject"})),
        evt("again",3,json!({"kind":"submit","order_id":"C","instrument":"X","side":"buy","quantity":"40","limit_price":"100","fee_budget":"1","latency_ms":0}))]})).unwrap()).unwrap();
    let r = orders::simulate(&s).unwrap();
    assert_eq!(r["orders"][0]["state"], "rejected");
    assert_eq!(r["orders"][1]["state"], "open");
    assert_eq!(r["reserved_cash"], "4001");
    assert_eq!(r["accepted_fill_count"], 0);
    let mut s: orders::Scenario =
        market_replay::json::parse(include_bytes!("../examples/orders.json")).unwrap();
    if let orders::Action::Fill { quantity, .. } = &mut s.events[10].event {
        *quantity = "5".into();
    }
    let r = orders::simulate(&s).unwrap();
    assert_eq!(r["events"][10]["accepted"], false);
    assert_eq!(r["accepted_fill_count"], 3);
}

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "market-lab-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let p = self.0.canonicalize().unwrap();
        let base = std::env::temp_dir().canonicalize().unwrap();
        if p.starts_with(base)
            && p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("market-lab-test-")
        {
            let _ = fs::remove_dir_all(p);
        }
    }
}
struct Server {
    url: String,
    requests: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Server {
    fn new(rate_limit: bool, cancel: Option<Arc<AtomicBool>>) -> Self {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://127.0.0.1:{}/page",
            socket.local_addr().unwrap().port()
        );
        socket.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(AtomicUsize::new(0));
        let (stopping, count) = (stop.clone(), requests.clone());
        let thread = std::thread::spawn(move || {
            while !stopping.load(Ordering::SeqCst) {
                match socket.accept() {
                    Ok((mut client, _)) => {
                        client
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        let mut buffer = [0; 4096];
                        let length = client.read(&mut buffer).unwrap_or(0);
                        let n = count.fetch_add(1, Ordering::SeqCst);
                        let body: &[u8] = if String::from_utf8_lossy(&buffer[..length])
                            .contains("/snapshot")
                        {
                            br#"{"product_id":"BTC-USD","bids":[["99","1"]],"asks":[["100","1"]]}"#
                        } else {
                            include_bytes!("../examples/mixed.jsonl")
                        };
                        if rate_limit && n == 0 {
                            client.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                        } else {
                            write!(client,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).unwrap();
                            client.write_all(body).unwrap();
                        }
                        if let Some(flag) = &cancel {
                            flag.store(true, Ordering::SeqCst);
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2))
                    }
                    Err(e) => panic!("{e}"),
                }
            }
        });
        Self {
            url,
            requests,
            stop,
            thread: Some(thread),
        }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.thread.take().unwrap().join().unwrap();
    }
}
fn manifest(url: &str) -> collect::Manifest {
    collect::Manifest {
        source: "test".into(),
        pages: vec![collect::Page {
            url: url.into(),
            format: collect::Format::Jsonl,
        }],
        workers: 1,
        queue_capacity: 1,
        max_response_bytes: 8192,
        max_attempts: 2,
        allow_public_https: false,
    }
}
fn run_collect(m: collect::Manifest, path: PathBuf, stop: Arc<AtomicBool>) -> Value {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(collect::collect(m, path, stop))
        .unwrap()
}
#[test]
fn collector_honors_retry_after_and_reuses_verified_response_without_requests() {
    let temp = Temp::new();
    let server = Server::new(true, None);
    let spool = temp.0.join("spool");
    let began = Instant::now();
    let report = run_collect(
        manifest(&server.url),
        spool.clone(),
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(report["complete"], true);
    assert_eq!(report["requests_started_this_run"], 2);
    assert!(began.elapsed() >= Duration::from_millis(950));
    assert_eq!(server.requests.load(Ordering::SeqCst), 2);
    let again = run_collect(
        manifest(&server.url),
        spool,
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(again["requests_started_this_run"], 0);
    assert_eq!(again["sha256"], report["sha256"]);
    assert_eq!(server.requests.load(Ordering::SeqCst), 2);
}
#[test]
fn collector_never_retries_unknown_intent_or_changes_manifest_binding() {
    let temp = Temp::new();
    let server = Server::new(false, None);
    let spool = temp.0.join("spool");
    let m = manifest(&server.url);
    let stopped = run_collect(m.clone(), spool.clone(), Arc::new(AtomicBool::new(true)));
    assert_eq!(stopped["requests_started_this_run"], 0);
    fs::write(spool.join("page-000-attempt-0.intent.json"), b"{}").unwrap();
    let result = run_collect(m.clone(), spool.clone(), Arc::new(AtomicBool::new(false)));
    assert_eq!(result["complete"], false);
    assert!(
        result["failures"][0]["error"]
            .as_str()
            .unwrap()
            .contains("UNKNOWN")
    );
    assert_eq!(server.requests.load(Ordering::SeqCst), 0);
    let mut wrong = m;
    wrong.queue_capacity = 2;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    assert!(
        rt.block_on(collect::collect(
            wrong,
            spool,
            Arc::new(AtomicBool::new(false))
        ))
        .is_err()
    );
}
#[test]
fn cancellation_drains_an_inflight_response_and_stops_new_requests() {
    let temp = Temp::new();
    let cancel = Arc::new(AtomicBool::new(false));
    let server = Server::new(false, Some(cancel.clone()));
    let mut m = manifest(&server.url);
    m.pages.push(m.pages[0].clone());
    let result = run_collect(m, temp.0.join("spool"), cancel);
    assert_eq!(result["complete"], false);
    assert_eq!(result["pages_completed"], 1);
    assert_eq!(result["requests_started_this_run"], 1);
    assert_eq!(server.requests.load(Ordering::SeqCst), 1);
}

#[cfg(feature = "fault-injection")]
#[test]
fn slow_storage_applies_backpressure_while_the_actual_pipeline_completes() {
    let temp = Temp::new();
    let server = Server::new(false, None);
    let mut m = manifest(&server.url);
    m.workers = 4;
    m.queue_capacity = 1;
    m.pages = (0..16)
        .map(|_| collect::Page {
            url: server.url.replace("/page", "/snapshot"),
            format: collect::Format::Snapshot {
                venue: market_replay::adapter::Venue::Coinbase,
                stream: "stress".into(),
                instrument: "BTC-USD".into(),
            },
        })
        .collect();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let report = rt
        .block_on(collect::collect_with_slow_test_sink(
            m,
            temp.0.join("spool"),
            Arc::new(AtomicBool::new(false)),
            Duration::from_millis(30),
        ))
        .unwrap();
    assert_eq!(report["complete"], true);
    assert_eq!(report["requests_started_this_run"], 16);
    assert!(report["blocked_queue_sends"].as_u64().unwrap() > 0);
    assert_eq!(report["queue_capacity"], 1);
}
