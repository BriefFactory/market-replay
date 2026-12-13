# Understand the code and explain it in interviews

For cash accounting, asynchronous collection and order lifecycles, follow the
[Market Lab walkthrough](LAB.md#explain-it-in-interviews).

For the new durable journal, transaction/recovery design and failure harness,
use the [version 0.3 code walkthrough](JOURNAL.md#rust-concepts-worth-explaining).

Start with the working demos in README. Then follow this path; there is no need
to understand every Rust syntax detail before understanding the program.

`main.rs -> run() -> JSON/envelope validation -> decode() -> Engine::process()
-> Engine::apply() -> Engine::replay() -> report`

## 1. The problem you are solving

A trading backtest can look profitable if it accidentally uses a price that
arrived after the decision, assumes unlimited size at the best price, or keeps
using an order book after missing updates. This component checks those claims
before an existing Python strategy treats the data as usable.

It is not the strategy or a profitable trading bot. Its deliverable is reliable
data validation and an explicitly conditional execution-price calculation.

## 2. main.rs: the small executable boundary

`execute()` reads `validate` or `replay`, checks arguments, opens the input, and
calls the library. It does not know how a Coinbase update changes a price level.
That separation lets a research script use the same engine as the CLI.

`Result<i32, String>` says: return a meaningful exit code on success, or an error
message on failure. `?` passes an error to the caller rather than crashing or
continuing with a made-up default. The final `match` maps errors to exit 1.
CSV files are opened with `create_new`, so a mistaken output path cannot
overwrite a saved experiment. The Python bridge preserves exit 2 as data that
needs attention instead of silently treating it as a successful trade.

Interview explanation: **“I kept the input/output boundary separate from market
logic, so I could test the engine without a real file, network or broker.”**

## 3. fixed.rs: money without floating-point drift

`SCALE = 100_000_000` means $0.48 is the integer 48,000,000. Quantity 0.25 is
25,000,000 quantity atoms. Multiplying price atoms by quantity atoms creates a
16-decimal-place exact notional in `i128`. Checked operations reject overflow.

The weighted-average price is retained as an exact numerator/denominator. The
human-readable value is explicitly a floor to eight places, not the exact
rational or a venue-compliant limit price. No float participates in money math.

Why not arbitrarily round the input? That could increase liquidity or change
whether a boundary-price trade qualifies. This version rejects precision beyond
eight places. Supporting a venue with finer units requires an explicit design
change and tests, not a cast.

Interview explanation: **“I used fixed-point integers for prices and quantities,
widened products to i128, and preserved an exact rational for VWAP.”**

## 4. adapter.rs: two markets, one engine

The `Venue`, `Side`, and sequence-policy enums express a finite set of choices.
The compiler checks `match` arms when another venue is added. `Envelope` is the
typed input contract; unknown envelope fields are rejected so a typo does not
silently disable an intended check.

`decode(&Envelope)` borrows the input. The `&` means it can inspect the message
without taking ownership or copying the complete JSON record.

Kalshi provides YES and NO bids. Buying YES uses complementary NO bids: NO bid
$0.52 becomes a YES ask of $0.48, retaining exactly the same quantity. Buying NO
uses the reverse transformation of YES bids. Signed Kalshi deltas ADD quantity.

Coinbase spot has ordinary bids/asks. A Coinbase update saying size 0.2 means
**replace the level with 0.2**, not add 0.2. A zero size deletes the level. The
adapter converts those venue-specific differences into common `Change` values.

This is where real integration has been checked against an explicitly released
Kalshi snapshot and Coinbase L1 snapshot. Multi-level crypto and delta behavior
are tested synthetically; an actual Coinbase L2 feed is not yet certified.

## 5. lib.rs: ownership, ordered state and damaged streams

`Engine` owns the current books in a `BTreeMap`. It does not retain the entire
history. Ordered maps make the best bid/ask and depth walk straightforward and
produce deterministic reports. All levels are bounded; there is no eviction
that could erase missing-data evidence silently.

`get_mut` borrows one book for an update. Rust prevents other code from accessing
that book incompatibly while the mutable borrow exists. The replay core remains
single-threaded. Version 0.2 adds an async local HTTP service with two runtime
workers and one admitted blocking replay job; it is not a distributed system.
The batch speedup comes from reusing one input pass, not parallel strategy runs.

Stream sequences are tracked separately from individual ticker books because a
subscription can multiplex markets. If sequence 2 is for market B, market A's
next sequence 3 is not itself a gap. If a true stream gap appears, every book
on that stream becomes invalid. A new full snapshot restores only that market;
an incremental update cannot reconstruct the missing past.

`apply()` marks a book invalid while checking updates. On error it stays
quarantined; partial mutation is never published as valid depth. A fresh snapshot
is the recovery path. This avoids copying a whole book for every delta.

## 6. run(): streaming and Rust's borrowing in action

`run<R: BufRead>` accepts any buffered reader. Production uses `BufReader<File>`;
tests use `Cursor` over an in-memory tape. Rust specializes the generic function
for each reader type. There is no custom storage abstraction or mock framework.

`fill_buf()` lends the current bytes. The code checks size BEFORE extending its
line buffer, hashes those exact bytes, then `consume()` advances the reader.
Calling ordinary `read_until()` without a bound could allocate an enormous line
before the tool got a chance to reject it.

`json.rs` rejects duplicate object keys before typed parsing. Two bounded passes
are a deliberate simplicity/performance tradeoff. Do not remove a correctness
check just to improve a benchmark; profile before merging the passes.

History length does not accumulate in memory. Current books, one capped record,
aggregated counters, at most 20 issue examples, and one replay result are kept.
The benchmark verifies this for fixed book/depth limits; it does not prove the
same RAM use for arbitrarily many active books.

## 7. replay(): latency without looking ahead

Execution time is decision time plus latency. The candidate state is captured
BEFORE applying a record at or after execution time. Even equal-millisecond
records are excluded because finer ordering is not established. Input is never
sorted to hide arrival problems. A following same-stream record must bracket
the execution time; a broken boundary or stale/missing source clock yields
unknown.

The engine walks best prices until the requested quantity is met or visible
depth is exhausted. A partial fill includes its exact unfilled remainder.
It does not assume the rest traded at the last displayed price. Every replay
leaves fees and net profit unknown and describes the displayed-depth assumption.

## Hands-on: changes you should make and explain

1. Run both demos. Set the crypto request latency to **0** in a separate copy:
   gross cost becomes **100.5** instead of **100.8**. Find the intervening update
   that caused the difference. No real BTC trade occurred.
2. Set `max_age_ms` to **20** in a copy. Explain why the result is unknown rather
   than zero profit. Restore the original fixture; do not overwrite evidence.
3. Set crypto quantity to **2**. Before the cutoff only 1.2 units are visible,
   so it must report 0.8 unfilled. Show the exact levels in the output.
4. In `tests/research.rs`, add a test that inserts a negative signed Kalshi
   delta larger than its existing level. Predict the quarantine result, run
   `cargo test`, then explain the failing condition before discussing syntax.
5. Open the Run and Debug menu, select a demo, and set breakpoints in `decode`,
   `apply`, and `replay`. Watch ownership via local variables and `remaining`
   decrease as each level is consumed. Debug configurations build first.

## A defensible 60-second interview answer

“My existing research ran in Python. I built a Rust component to validate saved
Kalshi and crypto market data and replay visible execution prices. It rejects
timestamp contradictions, sequence gaps and corrupt depth instead of assuming
missing data was tradable. Venue adapters handle Kalshi's complementary YES/NO
books and Coinbase's absolute-size updates. The core streams files with bounded
state, uses fixed-point arithmetic, and integrates through a small subprocess
interface. I tested synthetic failure cases, checked two released real snapshot
formats, and measured speed and memory on a reproducible synthetic workload.”

Add only the measured figures from RESULTS.md. Explain your actual contribution
and AI assistance honestly. This demonstrates Rust engineering work; it is not
proof of personal trading profits, production live-feed operation, or expertise
in every Rust feature.

For the batch scheduler, async API, browser integration and new measurements,
continue with [WORKBENCH.md](WORKBENCH.md) and [RESULTS_V2.md](RESULTS_V2.md).
