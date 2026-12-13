use market_replay::{Limits, MAX_SCENARIOS, ReplayRequest, run, run_batch};
use std::{
    cell::Cell,
    io::{self, BufReader, Cursor, Read},
    rc::Rc,
};

fn requests() -> Vec<ReplayRequest> {
    serde_json::from_str(include_str!("../examples/batch-requests.json")).unwrap()
}

struct Counted {
    data: Cursor<&'static [u8]>,
    count: Rc<Cell<usize>>,
}
impl Read for Counted {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.data.read(out)?;
        self.count.set(self.count.get() + n);
        Ok(n)
    }
}

#[test]
fn one_input_pass_matches_all_independent_replays_in_original_order() {
    let bytes = include_bytes!("../examples/mixed.jsonl");
    let count = Rc::new(Cell::new(0));
    let input = BufReader::new(Counted {
        data: Cursor::new(bytes),
        count: count.clone(),
    });
    let mut requests = requests();
    requests.reverse();
    let batch = run_batch(input, &requests, Limits::default()).unwrap();
    assert_eq!(count.get(), bytes.len());
    assert_eq!(batch.input_passes, 1);
    for (i, r) in requests.iter().enumerate() {
        let single = run(Cursor::new(bytes), Some(r), Limits::default()).unwrap();
        assert_eq!(batch.scenarios[i].scenario_index, i);
        assert_eq!(batch.scenarios[i].result, single.replay.unwrap());
        assert_eq!(batch.validation.input_sha256, single.input_sha256);
    }
}

#[test]
fn duplicates_are_independent_and_partial_and_unknown_are_retained() {
    let mut list = requests();
    list.push(list[3].clone());
    let batch = run_batch(
        Cursor::new(include_str!("../examples/mixed.jsonl")),
        &list,
        Limits::default(),
    )
    .unwrap();
    assert_eq!(batch.scenarios[0].result["gross_notional"], "4.92");
    assert_eq!(batch.scenarios[1].result["gross_notional"], "4.94");
    assert_eq!(batch.scenarios[4].result["unfilled"], "0.8");
    assert_eq!(batch.scenarios[5].result["reason"], "stale_book");
    assert_eq!(batch.scenarios[3].result, batch.scenarios[6].result);
}

#[test]
fn invalid_or_oversized_batches_are_rejected_before_input_read() {
    for list in [vec![], vec![requests()[0].clone(); MAX_SCENARIOS + 1]] {
        let count = Rc::new(Cell::new(0));
        let input = BufReader::new(Counted {
            data: Cursor::new(include_bytes!("../examples/mixed.jsonl")),
            count: count.clone(),
        });
        assert!(run_batch(input, &list, Limits::default()).is_err());
        assert_eq!(count.get(), 0);
    }
    let mut invalid = requests();
    invalid[0].latency_ms = -1;
    assert!(run_batch(Cursor::new("not read"), &invalid, Limits::default()).is_err());
}

#[test]
fn unbracketed_unknown_keeps_request_and_no_profit_claim() {
    let mut list = requests();
    for r in &mut list {
        r.decision_ts_ms = 10000;
    }
    let batch = run_batch(
        Cursor::new(include_str!("../examples/mixed.jsonl")),
        &list,
        Limits::default(),
    )
    .unwrap();
    for result in batch.scenarios {
        assert_eq!(
            result.result["reason"],
            "capture_does_not_bracket_execution_time"
        );
        assert!(result.result["request"].is_object());
        assert!(result.result["net_profit"].is_null());
        assert_eq!(result.result["live_authorized"], false);
    }
}
