# Market Replay

Market Replay validates recorded Kalshi and Coinbase order books and estimates
what their visible depth could support at a given order size and delay. It is
an offline Rust CLI and library. Reported fills are simulations.

On a synthetic recording of 400,000 events, one batch replayed 16 scenarios
in 1.37 seconds. Running them separately took 21.9 seconds. The outputs
matched exactly. [Benchmark method and results](RESULTS_V2.md)

## Run a replay

Install a current stable Rust toolchain. From this directory:

```sh
cargo run --release --locked -- validate --input examples/mixed.jsonl
cargo run --release --locked -- replay --input examples/mixed.jsonl --request examples/kalshi-request.json
cargo run --release --locked -- batch --input examples/mixed.jsonl --requests examples/batch-requests.json
```

The bundled Kalshi example prices a hypothetical purchase of 10 YES
contracts at an average of $0.494. To explore the same recording in a browser,
run `cargo run --release --locked -- serve --port 8765` and open the printed
address. [Workbench guide](WORKBENCH.md)

The same codebase includes a [SQLite journal](JOURNAL.md), a [cash and order
simulator with a bounded collector](LAB.md), and [a quote index, restore
verifier, and Linux profiler](SYSTEMS.md). The [flight recorder demo](examples/flight-demo.html)
opens directly in a browser. The [code walkthrough](WALKTHROUGH.md) starts
at the venue adapters and follows one message into the replay engine.

Supported now:

- **Kalshi:** explicit dollar REST books, legacy integral-cent REST books,
  fixed-point WebSocket snapshots and signed quantity deltas. YES/NO complements,
  fractional quantities, and subscription-wide sequence checking.
- **Coinbase Exchange spot:** REST L1/L2-style ladders and WebSocket `snapshot` /
  `l2update`. Sizes replace the level; zero removes it. This is crypto support,
  not a PumpSwap AMM/vault simulator or a futures account simulator.
- Exact fixed-point arithmetic, duplicate-key/level rejection, stale and
  contradictory clocks, gaps, crossed/locked books, partial depth, JSON/CSV,
  input SHA256, deterministic results, and bounded history memory.

## Windows shortcuts

`Run.ps1` resolves Cargo from the standard rustup location. Run these
commands from the project directory.

```powershell
.\Run.ps1 replay --input examples/mixed.jsonl --request examples/crypto-request.json
.\Run.ps1 review
```

The Coinbase fixture prices one synthetic BTC at $100.80. Review mode opens
saved JSON reports without running a replay.

For a built executable, skip Cargo entirely:

```powershell
.\target\release\market-replay.exe replay --input examples/mixed.jsonl --request examples/crypto-request.json --csv local-results/demo.csv
python scripts/research_bridge.py examples/mixed.jsonl --request examples/kalshi-request.json
```

CSV uses create-new semantics: an existing output is never overwritten. JSON is
printed to stdout. Keep inputs separate from shell redirection destinations.
`local-results` must exist before using it as an output folder.

The 0.4 release passed 40 tests on Windows x64 and Linux x86_64/musl. The
Linux tests ran in Ubuntu under WSL. [Release checks](RESULTS_V4.md)

To reproduce the Linux cross-check from this Windows PC:

```powershell
rustup target add x86_64-unknown-linux-musl
python scripts/check_linux.py
```

The check creates a new `local-results/v0.2/linux-verification.json` receipt and
refuses to overwrite one. It reuses rust-lld from Rust's installed toolchain;
there is no new Linux package installation or VPS deployment.

## Recorded input contract

One complete JSON object per line; UTF-8, no comments or blank lines. Retain the
original message inside this explicit receipt envelope:

```json
{"venue":"coinbase","stream":"connection-1/BTC-USD","instrument":"BTC-USD","received_ts_ms":1001,"source_ts_ms":990,"sequence_policy":"unknown","message":{"type":"snapshot","product_id":"BTC-USD","bids":[["99","1"]],"asks":[["100","0.5"]]}}
```

`received_ts_ms` is recorded local arrival, not a later file's modification time.
Use `source_ts_ms` only when its actual meaning is documented. Native `time`,
`ts_ms`, or `sending_ts_ms` is read where available; a conflicting supplied clock
is rejected. Native source clocks take precedence within a message. Missing
source time remains missing. RFC3339 source clocks are reduced to milliseconds;
sub-millisecond ordering is not claimed.

`stream` identifies a real connection/subscription scope. For Kalshi, preserve
all messages sharing its subscription sequence, including other tickers. Do not
filter out other tickers then claim sequence continuity. Start a new stream name
after reconnection/sequence reset. Allowed sequence policies:

- `contiguous`: every successive sequence must advance by one.
- `monotonic`: must strictly increase; omitted messages are not ruled out.
- `unknown` (default): no sequence continuity is established. Coinbase `level2`
  snapshots/updates lack native sequence fields; do not invent counters for them.

Caller labels do not authenticate capture, identity, continuity or historical
availability. When a REST response lacks instrument identity, the report says
the identity came only from the envelope. The tool does not manufacture it in
the original payload. Do not pass HTTP Date as a proven book event timestamp.

Decimal strings are preferred. Prices and quantities support **at most eight
fractional places**; excess precision, nonfinite values and exponent notation
are rejected, never rounded into an apparently valid trade. Coinbase REST
three-item levels accept a positive integer order-count field; that count is
not substituted for available quantity. Auction-mode books are rejected.

## Replay contract and limits

Request fields are illustrated in `examples/*-request.json`. Quantity is in
contracts/payout units for Kalshi, base-asset units for Coinbase. There is no
automatic currency conversion or account-level sizing. `buy_yes`, `sell_yes`,
`buy_no`, `sell_no` are explicit; spot uses `buy` or `sell`.

Execution time = decision time + nonnegative latency. Only book records received
**strictly before execution time** may contribute; even equal-millisecond
records are excluded. Input order is never repaired by sorting. The tape must
also contain a following record from the same venue/stream at or after execution
time. A broken following boundary, unbracketed capture, missing clock, stale
book or quarantined state yields `unknown`, not a no-trade or zero loss.

Snapshots replace the book. A detected subscription gap quarantines every book
on that stream. Each needs a fresh advancing snapshot before reuse. Invalid
deltas cannot heal a quarantined book. Duplicate price levels, negative depth,
mixed units, and locked/crossed books also quarantine. A resnapshot can recover
usable state, but earlier validation errors remain in the report and exit code.

The replay is a **conditional displayed-depth scenario**: it assumes the last
recorded book persists until replaced. It does not reserve depth, establish
queue priority, or prove fills. All venue fees, rebates, market-open status,
minimum orders, settlement, cash reuse, exits, tax and account permissions remain
outside this tool. `fees` and `net_profit` are null. It must not turn an old
observation-only study into a trade, or replace a study's existing admission.

Default retained-state limits: 1 MiB per input line, 64 books/streams, 4,096
levels per side, 20 example issues. Counters are aggregated. Limits can be
changed with `--max-record-bytes`, `--max-books`, `--max-levels`; exceeding one
never silently truncates the input into apparently complete depth. Memory grows
with configured book/depth limits, **not with number of historical records**.

Exit codes: `0` structurally valid/complete scenario (warnings possible), `2`
validation errors or unknown/partial/empty replay, `1` I/O, configuration,
malformed JSON, empty input or exhausted top-level capacity. Consumers must
inspect both the exit code and warnings; zero is not trading clearance.

## Verify and learn

Python helpers use the standard library and require Python 3.11 or newer.
Run the offline backup and process-cleanup regression check from a fresh clone:

```sh
python scripts/check_review_fixes.py
```


```powershell
cargo test --locked --features lab
cargo clippy --all-targets --locked --features lab -- -D warnings
cargo fmt --all -- --check
cargo build --release --locked
python scripts/self_check.py
```

Builds use one Cargo job to limit contention with research. The core uses
`serde`/`serde_json`, `chrono` for RFC3339, and `sha2`; the lockfile pins exact
dependencies. No exchange client, credentials or order endpoints are present.
The default build includes Axum/Tokio for the local HTTP service; CLI commands
do not start that service. `cargo build --release --locked --no-default-features`
builds the CLI without the HTTP feature. Installation/build dependency downloads
are separate from research data acquisition.

Read [the guided code walkthrough](WALKTHROUGH.md),
[measured results and research boundaries](RESULTS.md), and
[the Python integration](scripts/research_bridge.py).

Primary schema references checked December 3, 2026:
[Kalshi books](https://docs.kalshi.com/getting_started/orderbook_responses),
[Kalshi WebSocket snapshots/deltas](https://docs.kalshi.com/websockets/orderbook-updates),
[Coinbase level2 semantics](https://docs.cdp.coinbase.com/exchange/websocket-feed/channels).
These are format references, not current fee authority or a live capture.
