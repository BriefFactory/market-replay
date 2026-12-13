//! Cash-backed, long-only USD ledger. No quote, fee, calendar or broker assumptions.
use crate::fixed::{SCALE, display, parse};
use chrono::DateTime;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(crate) fn money(s: &str) -> Result<i128, String> {
    Ok(i128::from(parse(s)?) * i128::from(SCALE))
}
pub(crate) fn dollars(n: i128) -> String {
    display(n, 16)
}
pub(crate) fn quantity(s: &str) -> Result<i64, String> {
    let n = parse(s)?;
    if n <= 0 {
        return Err("quantity/price must be positive".into());
    }
    Ok(n)
}
pub(crate) fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:/".contains(&b))
}
fn add(a: i128, b: i128) -> Result<i128, String> {
    a.checked_add(b).ok_or("money overflow".into())
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub starting_cash: String,
    pub deployment_cap: String,
    pub cash_floor: String,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Buy {
        instrument: String,
        quantity: String,
        price: String,
        fee: String,
    },
    Sell {
        instrument: String,
        quantity: String,
        price: String,
        fee: String,
        settle_ts_ms: i64,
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
    pub event: Operation,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub config: Config,
    pub events: Vec<Event>,
}

#[derive(Clone)]
struct Lot {
    quantity: i64,
    basis: i128,
}
struct Settlement {
    at: i64,
    cash: i128,
    pnl: i128,
}

pub struct Account {
    start: i128,
    cap: i128,
    floor: i128,
    cash: i128,
    lots: BTreeMap<String, VecDeque<Lot>>,
    pending: Vec<Settlement>,
    last: i64,
    ids: BTreeSet<String>,
    paid: i128,
    realized: i128,
    settled_pnl: i128,
    fees: i128,
    buys: usize,
    sells: usize,
    paid_months: BTreeSet<String>,
    payouts: usize,
    high: i128,
    drawdown: i128,
    valuations: usize,
    last_value: Option<(i64, i128)>,
}
impl Account {
    pub fn new(c: &Config) -> Result<Self, String> {
        let (start, cap, floor) = (
            money(&c.starting_cash)?,
            money(&c.deployment_cap)?,
            money(&c.cash_floor)?,
        );
        if start <= 0
            || start > money("1000000000")?
            || cap <= 0
            || floor < 0
            || cap > start - floor
        {
            return Err("account requires positive cash/cap, nonnegative floor and cap <= cash - floor (cash <= $1bn)".into());
        }
        Ok(Self {
            start,
            cap,
            floor,
            cash: start,
            lots: BTreeMap::new(),
            pending: Vec::new(),
            last: -1,
            ids: BTreeSet::new(),
            paid: 0,
            realized: 0,
            settled_pnl: 0,
            fees: 0,
            buys: 0,
            sells: 0,
            paid_months: BTreeSet::new(),
            payouts: 0,
            high: start,
            drawdown: 0,
            valuations: 0,
            last_value: None,
        })
    }
    pub(crate) fn cash(&self) -> i128 {
        self.cash
    }
    pub(crate) fn floor(&self) -> i128 {
        self.floor
    }
    pub(crate) fn headroom(&self) -> i128 {
        self.cap - self.deployed()
    }
    pub(crate) fn held(&self, instrument: &str) -> i64 {
        self.lots
            .get(instrument)
            .map_or(0, |lots| lots.iter().map(|l| l.quantity).sum())
    }
    fn deployed(&self) -> i128 {
        self.lots
            .values()
            .flat_map(|v| v.iter())
            .map(|l| l.basis)
            .sum()
    }
    pub(crate) fn advance(&mut self, at: i64) -> Result<(), String> {
        if at < 0 || at < self.last {
            return Err("account timestamps must be nonnegative and ordered".into());
        }
        for s in self.pending.iter().filter(|s| s.at <= at) {
            self.cash = add(self.cash, s.cash)?;
            self.settled_pnl = add(self.settled_pnl, s.pnl)?;
        }
        self.pending.retain(|s| s.at > at);
        self.last = at;
        Ok(())
    }
    fn observe(&mut self, equity: i128) {
        let total = equity + self.paid;
        self.high = self.high.max(total);
        self.drawdown = self.drawdown.max(self.high - total);
        self.valuations += 1;
        self.last_value = Some((self.last, equity));
    }
    pub fn apply(&mut self, e: &Event) -> Result<(), String> {
        if !valid_id(&e.id) || self.ids.contains(&e.id) || self.ids.len() >= 10000 {
            return Err("invalid/duplicate event id or 10000-event limit".into());
        }
        self.advance(e.ts_ms)?;
        match &e.event {
            Operation::Buy {
                instrument,
                quantity: q,
                price,
                fee,
            } => {
                if !valid_id(instrument) {
                    return Err("invalid instrument".into());
                }
                let (q, p, f) = (quantity(q)?, quantity(price)?, money(fee)?);
                let gross = i128::from(q) * i128::from(p);
                let debit = add(gross, f)?;
                if f < 0
                    || debit > self.cash - self.floor
                    || debit > self.headroom()
                    || self.lots.values().map(VecDeque::len).sum::<usize>() >= 4096
                    || self.held(instrument).checked_add(q).is_none()
                {
                    return Err("buy exceeds settled cash, deployment cap, position bound or fee constraint".into());
                }
                self.cash -= debit;
                self.fees = add(self.fees, f)?;
                self.lots
                    .entry(instrument.clone())
                    .or_default()
                    .push_back(Lot {
                        quantity: q,
                        basis: debit,
                    });
                self.buys += 1;
                self.last_value = None;
            }
            Operation::Sell {
                instrument,
                quantity: q,
                price,
                fee,
                settle_ts_ms,
            } => {
                let (q, p, f) = (quantity(q)?, parse(price)?, money(fee)?);
                let net = i128::from(q) * i128::from(p) - f;
                if f < 0
                    || p < 0
                    || net < 0
                    || net > money("10000000000")?
                    || self.cash + self.pending.iter().map(|s| s.cash).sum::<i128>() + net
                        > money("10000000000")?
                    || *settle_ts_ms < e.ts_ms
                    || self.held(instrument) < q
                {
                    return Err(
                        "sell exceeds inventory, $10bn cash bound, or has invalid fee/settlement"
                            .into(),
                    );
                }
                let mut lots = self.lots.get(instrument).ok_or("inventory absent")?.clone();
                let (mut remaining, mut basis) = (q, 0_i128);
                while remaining > 0 {
                    let lot = lots.front_mut().ok_or("inventory mismatch")?;
                    let take = remaining.min(lot.quantity);
                    // ponytail: FIFO fee basis rounds down at 16 decimals; residual stays in the lot until its final sale.
                    let share = if take == lot.quantity {
                        lot.basis
                    } else {
                        lot.basis
                            .checked_mul(i128::from(take))
                            .ok_or("basis overflow")?
                            / i128::from(lot.quantity)
                    };
                    basis = add(basis, share)?;
                    lot.basis -= share;
                    lot.quantity -= take;
                    remaining -= take;
                    if lot.quantity == 0 {
                        lots.pop_front();
                    }
                }
                let pnl = net - basis;
                let realized = add(self.realized, pnl)?;
                let fees = add(self.fees, f)?;
                if lots.is_empty() {
                    self.lots.remove(instrument);
                } else {
                    self.lots.insert(instrument.clone(), lots);
                }
                self.realized = realized;
                self.fees = fees;
                self.pending.push(Settlement {
                    at: *settle_ts_ms,
                    cash: net,
                    pnl,
                });
                self.sells += 1;
                self.last_value = None;
                self.advance(e.ts_ms)?;
            }
            Operation::Withdraw { amount } => {
                let amount = money(amount)?;
                if amount <= 0
                    || amount > self.cash - self.floor
                    || amount > self.settled_pnl.min(self.realized) - self.paid
                {
                    return Err(
                        "withdrawal not funded by net settled realized gains above cash floor"
                            .into(),
                    );
                }
                let date = DateTime::from_timestamp_millis(e.ts_ms)
                    .ok_or("withdrawal date out of range")?;
                self.cash -= amount;
                self.paid = add(self.paid, amount)?;
                self.payouts += 1;
                self.paid_months.insert(date.format("%Y-%m").to_string());
                self.last_value = None;
            }
            Operation::Value { prices } => {
                if prices.len() > 4096 || prices.len() != self.lots.len() {
                    return Err("valuation must price every open instrument exactly once".into());
                }
                let mut equity = add(self.cash, self.pending.iter().map(|s| s.cash).sum())?;
                for instrument in self.lots.keys() {
                    let price = parse(prices.get(instrument).ok_or("valuation price missing")?)?;
                    if price < 0 {
                        return Err("valuation prices must be nonnegative".into());
                    }
                    equity = add(
                        equity,
                        i128::from(price) * i128::from(self.held(instrument)),
                    )?;
                }
                self.observe(equity);
            }
            Operation::Advance => {}
        }
        self.ids.insert(e.id.clone());
        if self.lots.is_empty() {
            self.observe(self.cash + self.pending.iter().map(|s| s.cash).sum::<i128>());
        }
        Ok(())
    }
    pub fn report(&self) -> Value {
        let unsettled = self.pending.iter().map(|s| s.cash).sum::<i128>();
        let equity = if self.lots.is_empty() {
            Some(self.cash + unsettled)
        } else {
            self.last_value
                .filter(|(t, _)| *t == self.last)
                .map(|(_, v)| v)
        };
        json!({"starting_cash":dollars(self.start),"settled_cash":dollars(self.cash),"unsettled_proceeds":dollars(unsettled),"ending_equity":equity.map(dollars),"net_including_withdrawals":equity.map(|v|dollars(v+self.paid-self.start)),"realized_net":dollars(self.realized),"settled_realized_net":dollars(self.settled_pnl),"withdrawals":dollars(self.paid),"payout_count":self.payouts,"paying_months":self.paid_months,"payout_calendar":"UTC","fees_paid":dollars(self.fees),"buy_fills":self.buys,"sell_fills":self.sells,"open_instruments":self.lots.len(),"deployed_cost_basis":dollars(self.deployed()),"observed_drawdown_including_withdrawals":dollars(self.drawdown),"valuation_points":self.valuations,"drawdown_scope":"Only supplied complete valuation snapshots and flat-account events; not continuous or certified daily drawdown","live_authorized":false})
    }
}
pub fn simulate(s: &Scenario) -> Result<Value, String> {
    if s.events.is_empty() || s.events.len() > 10000 {
        return Err("account scenario needs 1..10000 events".into());
    }
    let mut account = Account::new(&s.config)?;
    let mut audit = Vec::new();
    let mut seen = BTreeSet::new();
    for e in &s.events {
        // Financial constraints reject the event; invalid chronology/identity is an input error.
        if e.ts_ms < 0 || e.ts_ms < account.last || !valid_id(&e.id) || !seen.insert(e.id.clone()) {
            return Err("invalid clock or duplicate event identity".into());
        }
        let result = account.apply(e);
        audit.push(json!({"id":e.id,"accepted":result.is_ok(),"reason":result.err()}));
    }
    Ok(
        json!({"schema":"market-account-v1","account":account.report(),"events":audit,"fees":"Explicit input amounts; no implied broker tariff","live_authorized":false}),
    )
}
