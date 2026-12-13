//! Supplied-fill lifecycle simulation. Never infers queue position or actual fills.
use crate::account::{
    Account, Config, Event as CashEvent, Operation, dollars, money, quantity, valid_id,
};
use crate::fixed::display;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Buy,
    Sell,
}
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum State {
    Pending,
    Open,
    CancelPending,
    Filled,
    Canceled,
    Rejected,
}
impl State {
    fn active(self) -> bool {
        matches!(self, Self::Pending | Self::Open | Self::CancelPending)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Submit {
        order_id: String,
        instrument: String,
        side: Side,
        quantity: String,
        limit_price: String,
        fee_budget: String,
        latency_ms: i64,
    },
    Fill {
        order_id: String,
        execution_id: String,
        quantity: String,
        price: String,
        fee: String,
        settle_ts_ms: i64,
    },
    Cancel {
        order_id: String,
        latency_ms: i64,
    },
    Reject {
        order_id: String,
        reason: String,
    },
    Withdraw {
        amount: String,
    },
    Value {
        prices: BTreeMap<String, String>,
    },
    Advance,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub id: String,
    pub ts_ms: i64,
    pub event: Action,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub config: Config,
    pub events: Vec<Event>,
}
struct Order {
    instrument: String,
    side: Side,
    left: i64,
    filled: i64,
    limit: i64,
    fee_left: i128,
    live_at: i64,
    cancel_at: Option<i64>,
    state: State,
}
impl Order {
    fn reserve(&self) -> i128 {
        if self.side == Side::Buy && self.state.active() {
            i128::from(self.left) * i128::from(self.limit) + self.fee_left
        } else {
            0
        }
    }
}

pub fn simulate(s: &Scenario) -> Result<Value, String> {
    if s.events.is_empty() || s.events.len() > 10000 {
        return Err("order scenario needs 1..10000 events".into());
    }
    let mut account = Account::new(&s.config)?;
    let mut orders: BTreeMap<String, Order> = BTreeMap::new();
    let mut executions: BTreeMap<String, (Value, bool, Option<String>)> = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut audit = Vec::new();
    let mut fills = 0;
    for (index, e) in s.events.iter().enumerate() {
        if !valid_id(&e.id) || !seen.insert(e.id.clone()) {
            return Err("invalid or duplicate lifecycle event id".into());
        }
        account.advance(e.ts_ms)?;
        for o in orders.values_mut().filter(|o| o.state.active()) {
            // Cancellation is effective before a fill at the exact same timestamp.
            if o.cancel_at.is_some_and(|at| at <= e.ts_ms) {
                o.state = State::Canceled;
            } else if o.state == State::Pending && o.live_at <= e.ts_ms {
                o.state = State::Open;
            }
        }
        let reserved: i128 = orders.values().map(Order::reserve).sum();
        let cash_event = |event| CashEvent {
            id: format!("lifecycle-{index}"),
            ts_ms: e.ts_ms,
            event,
        };
        let mut duplicate = false;
        let outcome = (|| -> Result<(), String> {
            match &e.event {
                Action::Submit {
                    order_id,
                    instrument,
                    side,
                    quantity: q,
                    limit_price,
                    fee_budget,
                    latency_ms,
                } => {
                    if !valid_id(order_id)
                        || !valid_id(instrument)
                        || orders.contains_key(order_id)
                        || orders.len() >= 1024
                        || *latency_ms < 0
                    {
                        return Err("invalid/duplicate order, latency or 1024-order limit".into());
                    }
                    let (q, limit, fee) =
                        (quantity(q)?, quantity(limit_price)?, money(fee_budget)?);
                    let live_at = e
                        .ts_ms
                        .checked_add(*latency_ms)
                        .ok_or("order clock overflow")?;
                    if fee < 0 {
                        return Err("negative fee budget".into());
                    }
                    if *side == Side::Buy {
                        let debit = i128::from(q) * i128::from(limit) + fee;
                        if debit > account.cash() - account.floor() - reserved
                            || debit > account.headroom() - reserved
                        {
                            return Err(
                                "insufficient unreserved settled cash or deployment headroom"
                                    .into(),
                            );
                        }
                    } else {
                        let held = orders
                            .values()
                            .filter(|o| {
                                o.state.active()
                                    && o.side == Side::Sell
                                    && o.instrument == *instrument
                            })
                            .try_fold(0_i64, |n, o| {
                                n.checked_add(o.left).ok_or("reservation quantity overflow")
                            })?;
                        if q > account.held(instrument) - held {
                            return Err(
                                "insufficient unreserved inventory; shorting is disabled".into()
                            );
                        }
                    }
                    orders.insert(
                        order_id.clone(),
                        Order {
                            instrument: instrument.clone(),
                            side: *side,
                            left: q,
                            filled: 0,
                            limit,
                            fee_left: fee,
                            live_at,
                            cancel_at: None,
                            state: if *latency_ms == 0 {
                                State::Open
                            } else {
                                State::Pending
                            },
                        },
                    );
                }
                Action::Fill {
                    order_id,
                    execution_id,
                    quantity: q,
                    price,
                    fee,
                    settle_ts_ms,
                } => {
                    if !valid_id(execution_id) {
                        return Err("invalid execution id".into());
                    }
                    let payload = json!({"ts_ms":e.ts_ms,"fill":e.event});
                    if let Some((prior, accepted, reason)) = executions.get(execution_id) {
                        if prior != &payload {
                            return Err("execution id reused with contradictory fill".into());
                        }
                        duplicate = true;
                        return if *accepted {
                            Ok(())
                        } else {
                            Err(reason.clone().unwrap_or_default())
                        };
                    }
                    let result = (|| -> Result<(), String> {
                        let o = orders.get_mut(order_id).ok_or("unknown order")?;
                        let (q, p, f) = (quantity(q)?, quantity(price)?, money(fee)?);
                        if !o.state.active()
                            || e.ts_ms < o.live_at
                            || q > o.left
                            || f < 0
                            || f > o.fee_left
                            || *settle_ts_ms < e.ts_ms
                        {
                            return Err(
                                "fill violates state, latency, quantity, fee budget or settlement"
                                    .into(),
                            );
                        }
                        if (o.side == Side::Buy && p > o.limit)
                            || (o.side == Side::Sell && p < o.limit)
                        {
                            return Err("fill violates limit price".into());
                        }
                        let operation = match o.side {
                            Side::Buy => Operation::Buy {
                                instrument: o.instrument.clone(),
                                quantity: q_string(q),
                                price: price.clone(),
                                fee: fee.clone(),
                            },
                            Side::Sell => Operation::Sell {
                                instrument: o.instrument.clone(),
                                quantity: q_string(q),
                                price: price.clone(),
                                fee: fee.clone(),
                                settle_ts_ms: *settle_ts_ms,
                            },
                        };
                        account.apply(&cash_event(operation))?;
                        o.left -= q;
                        o.filled += q;
                        o.fee_left -= f;
                        if o.left == 0 {
                            o.state = State::Filled;
                        }
                        fills += 1;
                        Ok(())
                    })();
                    executions.insert(
                        execution_id.clone(),
                        (payload, result.is_ok(), result.as_ref().err().cloned()),
                    );
                    result?;
                }
                Action::Cancel {
                    order_id,
                    latency_ms,
                } => {
                    let o = orders.get_mut(order_id).ok_or("unknown order")?;
                    if !o.state.active() || o.cancel_at.is_some() || *latency_ms < 0 {
                        return Err("cancel needs an active order and nonnegative latency; duplicate cancel rejected".into());
                    }
                    let at = e
                        .ts_ms
                        .checked_add(*latency_ms)
                        .ok_or("cancel clock overflow")?;
                    o.cancel_at = Some(at);
                    o.state = if at == e.ts_ms {
                        State::Canceled
                    } else {
                        State::CancelPending
                    };
                }
                Action::Reject { order_id, reason } => {
                    let o = orders.get_mut(order_id).ok_or("unknown order")?;
                    if !matches!(o.state, State::Pending | State::Open)
                        || o.filled > 0
                        || reason.is_empty()
                        || reason.len() > 256
                    {
                        return Err("exchange rejection requires an unfilled pending/open order and bounded reason".into());
                    }
                    o.state = State::Rejected;
                }
                Action::Withdraw { amount } => {
                    if money(amount)? > account.cash() - account.floor() - reserved {
                        return Err("withdrawal would spend order-reserved cash".into());
                    }
                    account.apply(&cash_event(Operation::Withdraw {
                        amount: amount.clone(),
                    }))?;
                }
                Action::Value { prices } => account.apply(&cash_event(Operation::Value {
                    prices: prices.clone(),
                }))?,
                Action::Advance => account.apply(&cash_event(Operation::Advance))?,
            }
            Ok(())
        })();
        audit.push(json!({"id":e.id,"ts_ms":e.ts_ms,"accepted":outcome.is_ok(),"duplicate_execution":duplicate,"reason":outcome.err()}));
    }
    let reserved: i128 = orders.values().map(Order::reserve).sum();
    let snapshots:Vec<Value>=orders.iter().map(|(id,o)|json!({"order_id":id,"instrument":o.instrument,"side":o.side,"state":o.state,"filled":q_string(o.filled),"remaining":q_string(o.left),"cash_reserved":dollars(o.reserve()),"fee_budget_remaining":dollars(o.fee_left),"live_at_ms":o.live_at,"cancel_at_ms":o.cancel_at})).collect();
    Ok(
        json!({"schema":"market-orders-v1","orders":snapshots,"events":audit,"accepted_fill_count":fills,"reserved_cash":dollars(reserved),"account":account.report(),"fill_scope":"Caller-supplied hypothetical fills; no queue, liquidity, matching priority or live fill proof","live_authorized":false}),
    )
}
fn q_string(q: i64) -> String {
    display(i128::from(q), 8)
}
