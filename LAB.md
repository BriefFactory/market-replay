# Market Lab: account simulator, asynchronous collector and order lifecycle

These are three working extensions of the Rust replay/journal project, exposed
through one `market-lab` CLI. They share the existing exact arithmetic, validator
and SQLite journal. Existing live collectors and the older browser preview are
unchanged. Tests use synthetic data and a loopback HTTP server, not a provider.

## Run it

From this project folder:

```powershell
.\Lab.ps1 account --input examples/account.json
.\Lab.ps1 orders --input examples/orders.json
```

Both examples deliberately contain rejected actions and return **exit 2**.
Their JSON still contains the full accepted/rejected audit and account result.
Exit 0 means all actions accepted or collection complete; exit 1 means malformed
configuration/I/O failure; exit 2 means a rejected simulated action or incomplete
collection. Shell wrappers preserve these codes. Outputs go to stdout; input
files are never overwritten.

Native Windows packages use `market-lab.exe`; Linux uses `./market-lab`.
No Rust/Python installation is needed for account/order commands. The collector
also requires the installed `curl` executable for TLS and HTTP. Python's standard
library is needed only to run the integration harness and benchmark.

## 1. Cash-account simulator

Code: `src/account.rs`. Input: `examples/account.json`.

Start with one account, normally $5,000, a $4,500 deployment cap and a $500
settled-cash floor. Events are chronological and have unique IDs. Supported
operations are `buy`, `sell`, `withdraw`, `value` and `advance`.

- Buys debit settled cash immediately, including the supplied fee. Existing
  positions count against the deployment cap at acquisition cost including fees.
- Sales reduce inventory using FIFO cost basis. Proceeds become spendable only
  at the **explicit** `settle_ts_ms`. The program does not guess holidays or
  broker settlement rules from a fixed number of milliseconds.
- Withdrawals require net settled realized gains, available cash above the
  floor, and enough gains remaining after all already-known realized losses.
  Unsettled positive gains do not fund withdrawals. Prior payouts are not
  retroactively reversed if a later trade loses money.
- No shorting, margin, automatic tariffs, interest, dividends, tax or exchange
  permissions are inferred. Fees are explicit dollar inputs; a calling strategy
  must supply its qualified fee/slippage/fill and settlement assumptions.
- Quantity and price inputs use the existing exact eight-decimal parser.
  Products and account money use checked `i128` arithmetic at sixteen decimals.
  Partial FIFO basis allocation rounds down at the final sixteen-decimal atom;
  the residual stays with the remaining lot, so a complete sale conserves basis.

`value` must price every open instrument exactly once, at that event's clock.
Zero marks and a zero-proceeds complete loss are supported. An open account
without a complete valuation at its final clock reports **null ending equity and
null net profit**. It does not reuse an old price as a current mark.

The report separates settled cash, unsettled proceeds, ending equity, realized
net, fees, withdrawals, payout count and the actual distinct UTC payout months.
The accounting identity is:

```text
net including withdrawals = ending equity + withdrawals - starting cash
```

Drawdown uses total equity plus previous withdrawals, preventing a payout from
being mistaken for a trading loss. It is measured only at supplied complete
valuation snapshots and flat-account events. Missing intermediate marks mean
this is **observed drawdown**, not a certified daily or intraday maximum.

Bounds: 10,000 events, 4,096 open lots, starting cash at most $1bn and a $10bn
cash/proceeds ceiling. A fresh invocation starts a separate account. Strategies
must share one chronological event stream to test a genuinely shared budget;
adding separate backtest returns is not portfolio simulation.

## 2. Order-lifecycle simulator

Code: `src/orders.rs`. Input: `examples/orders.json`.

Orders have explicit states: pending, open, cancellation pending, filled,
canceled or rejected. Submission latency determines when an order first becomes
eligible. A cancel request keeps the order fillable until its cancellation time;
at the exact cancellation timestamp, cancellation takes precedence over a fill.
This tie policy is deliberate and deterministic.

A buy reserves remaining quantity times its limit plus its remaining fee
budget. Other orders and withdrawals cannot spend that reservation. Sell orders
reserve existing inventory; two sell orders cannot promise the same shares.
Partial fills reduce quantity and fee budgets, release price improvement, and
post their actual supplied fees to the same cash-account engine. Terminal
cancellation/rejection releases the remaining reservation.

Fills before activation, beyond remaining size, over the fee budget, outside
the limit, after cancellation or without inventory are rejected. Each execution
ID is remembered: an exact duplicate returns its original disposition without
posting cash again, while contradictory reuse is rejected. Order/event identity
and execution identity have separate roles.

Events: `submit`, `fill`, `cancel`, `reject`, `withdraw`, `value`, `advance`.
There are at most 1,024 order IDs and 10,000 events. Orders have positive prices;
the lower-level account tool can separately represent a zero-value writeoff.

**These are supplied hypothetical fills.** This is not a matching exchange,
market-maker queue model or live order client. No queue priority, displayed
liquidity reservation or actual fill is inferred. The end-to-end harness takes
the existing replay's exact price/quantity legs into one order, rather than
using its rounded average price. Independent replay scenarios must not each
consume the same historical depth and then be labeled a shared-book simulation.

## 3. Bounded asynchronous collector

Code: `src/collect.rs`; CLI orchestration: `src/lab_main.rs`.

This is a **finite manifest-driven public GET collector**, not an always-on
daemon or a replacement for current collectors. It uses the already installed
Tokio runtime and native curl. There is no new HTTP/TLS framework or custom TLS.

A manifest fixes the source ID, exact URLs, record format, worker count, bounded
queue size, response-byte bound and maximum attempts. Only explicit loopback
HTTP is enabled by default. Public HTTPS requires `allow_public_https:true`
inside that manifest and the existing project's source authority/budget. The
program never signs in, loads curl configuration, posts, follows redirects,
places an order or creates a provider account. Authentication is unsupported.

Example manifest for two finite synthetic JSONL pages on your own local server:

```json
{
  "source":"demo-pages",
  "pages":[
    {"url":"http://127.0.0.1:8080/first","format":{"kind":"jsonl"}},
    {"url":"http://127.0.0.1:8080/last","format":{"kind":"jsonl"}}
  ],
  "workers":2,
  "queue_capacity":1,
  "max_response_bytes":8192,
  "max_attempts":2,
  "allow_public_https":false
}
```

Create an owned journal first, then collect:

```powershell
New-Item -ItemType Directory -Force local-results | Out-Null
.\Journal.ps1 init --db local-results/collection.sqlite
.\Lab.ps1 collect --manifest my-manifest.json --spool local-results/new-spool --db local-results/collection.sqlite
.\Journal.ps1 export --db local-results/collection.sqlite --source demo-pages --output local-results/new-export.jsonl
```

`jsonl` pages retain their original receipt/source clocks and must arrive from
an already normalized export. Nonfinal pages must end at a newline boundary.
They are assembled in manifest order. The collector does not fabricate a
historical capture time from today's download.

For a raw REST book response, use this page format instead:

```json
{"kind":"snapshot","venue":"coinbase","stream":"my-capture","instrument":"BTC-USD"}
```

Raw snapshots are wrapped with the time this process observed the complete
response, preserved native message and an explicitly absent supplied source
clock. The existing adapter can read an actual native clock if present. Snapshot
pages are ordered by their recorded receipt times. A manifest cannot mix raw
snapshot pages with already timestamped historical JSONL pages. Caller-supplied
instrument/stream identity is not independently certified by a URL.

### Failure and memory behavior

- A semaphore admits 1–4 fetching tasks. Its permit remains held while a full
  result queue blocks the producer, so finished responses cannot accumulate in
  an unbounded list of waiting senders. The queue holds 1–16 responses.
- Every request gets an immutable, synced intent before the HTTP request. Raw
  curl response bytes, hash/status receipt and normalized page are retained in
  the owned spool. The spool is locked and bound to the full original manifest.
- HTTP 429 retries require an unambiguous `Retry-After` of at most 30 seconds
  and an unused original attempt. The global cooldown applies to new requests
  and is read back on restart. Longer/unknown cooldowns stop new requests.
  Other status codes, including denials, do not automatically retry.
- A saved intent with no committed response receipt is **unknown**. A transport
  failure, oversized response or interruption is retained and never silently
  reissued. The same command can reuse verified completed responses, without
  a new HTTP request. It cannot reset the immutable attempt allowance.
- Ctrl+C stops admission of new requests and drains already running requests
  and queued responses. Each curl child has a bounded timeout and is owned
  and reaped by its original process handle. No other process is searched/killed.
- Pages are spooled before final ordering, so a slow first page does not grow
  an in-memory reorder buffer. Completed assembly is hash-checked against those
  verified pages, passed through the existing validator and then imported into
  the existing journal. Incomplete or invalid sources do not become a new
  complete journal recording.

Bounds: 1–64 pages, at most 3 attempts per page, 1 KiB–1 MiB response bodies,
64 KiB headers and at most 256 MiB in the declared worst-case response allowance.
Retained response/page/export/database copies need additional disk space; this
is not a disk-quota manager. The reported wire-buffer bound excludes parsed
JSON trees, OS caches and curl subprocess memory. No production memory reduction
is claimed from a synthetic benchmark.

## Reproduce the combined check

```powershell
cargo test --locked --no-default-features --features lab,fault-injection -- --test-threads=2
cargo clippy --all-targets --locked --no-default-features --features lab,fault-injection -- -D warnings
cargo build --release --locked --no-default-features --features lab --bin market-lab --bin market-journal
python scripts/lab_check.py --output local-results/my-new-lab-check
python scripts/benchmark_lab.py
```

The integration script starts only an owned synthetic loopback server. It
checks rate-limit timing, cached resume, raw snapshots, byte bounds, denial and
unknown handling, tamper rejection, journal export equality and the exact replay
legs → order → account path. A new results directory is required. Existing
receipts are not overwritten. Native package users pass `--binary`, `--journal`
and `--replay` paths explicitly to `lab_check.py`.

The Rust suite additionally uses a feature-gated slow storage sink to saturate
the real collector queue and verify blocked producers. This hook has no CLI
switch and is excluded from normal native releases.

On this Windows PC, `scripts/check_lab_linux.py` uses installed Rust/musl and
Zig to cross-build, then runs the checks in existing Ubuntu WSL with native
`/tmp` test data. See JOURNAL.md for the pinned free compiler. It does not
install Linux packages, touch the VPS or share a live SQLite WAL across OSes.

## Explain it in interviews

The useful story is one connected system: **collect → validate → journal →
replay → order lifecycle → settled-cash accounting**.

> I built Rust tools for my market-data research. The ingestion path uses
> bounded concurrency and queues, so slower storage applies backpressure
> instead of growing memory indefinitely. A durable request record preserves
> uncertain outcomes, and completed data goes through a validator and SQLite
> journal. The execution side models delayed cancellation and partial fills,
> reserves cash and inventory, and posts accepted fills into an exact
> cash-account ledger. That ledger separates sale proceeds from settled cash
> and distinguishes earned withdrawals from ending balance. I tested the
> connected path on Windows and Linux using a local HTTP server and deliberately
> adverse events, without connecting a live trading account.

Code walkthrough:

1. `account::Account::apply`: checked money arithmetic, FIFO lots, settlement and
   accounting invariants. `report` makes missing valuations explicit.
2. `orders::simulate`: enums and exhaustive matches encode state changes;
   reservations and execution identity prevent double spending/duplicate fills.
3. `collect::collect`: semaphore and bounded channel control pressure; `page`
   owns durable attempts and cooldowns; `fetch` owns only its curl child.
4. `tests/lab.rs` and `scripts/lab_check.py`: demonstrate the failure cases and
   the complete consumer path rather than relying only on compilation.

Suggested resume bullet, once the results receipt is present:

**Built a Rust market-data research toolkit with bounded asynchronous ingestion,
crash-safe SQLite journaling, deterministic order-lifecycle simulation and exact
settled-cash accounting; verified recovery and end-to-end behavior on Windows
and Linux.**

Do not describe the tools as an independently profitable strategy, a production
collector migration, an exchange matching engine or exactly-once external
execution. See RESULTS_V4.md for the measured engineering evidence.
