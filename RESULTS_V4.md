# Market Lab 0.4 — verified engineering results

December 4, 2026. Three requested Rust additions are implemented in the existing
market-replay project. These are tools and synthetic engineering measurements,
not newly discovered profitable strategies or live trading results.

| Tool | Delivered behavior | Evidence |
|---|---|---|
| Account simulator | Shared cash, FIFO basis, fees, explicit settlement, earned withdrawals, valuation/missingness | Exact numerical fixtures, full loss, adverse cash/settlement constraints, benchmark |
| Asynchronous collector | Finite GET manifest, bounded workers/queue/bytes, durable spool, rate-limit cooldown and safe resume | Actual owned loopback HTTP server, cancellation, slow storage, unknown/denial/byte/hash cases |
| Order lifecycle | Submission/cancellation latency, partial fills, reservations, fee limits, idempotent execution IDs | Exact adverse lifecycle fixture and replay-leg consumer check |

## Checks passed

**40 Rust tests on Windows x64 and Linux x64/musl in existing Ubuntu WSL:**
17 original market-data tests, 4 batch tests, 8 journal tests and 11 lab tests.
Clippy passed with warnings denied. Normal release builds exclude fault
injection. The older SQLite process-kill results remain in RESULTS_V3.md;
this release did not repeat physical crash or power-loss tests.

New checks verify:

- Fees and FIFO basis reconcile; a partial lot's fractional residual is conserved
  when the position closes. A supplied zero value or full loss is retained.
- Starting principal, unsettled positive gains and already-known unsettled losses
  cannot be used to manufacture earned withdrawals. Cash and deployment limits
  are enforced, and an unmarked final open position has null equity/net.
- Orders cannot double-spend reserved cash or double-sell reserved inventory.
  Partial fills before cancellation takes effect count; a fill at or after its
  effective timestamp is rejected. An exact execution replay posts no second fill.
- The finite collector waits for the declared `Retry-After`, reuses verified
  responses on restart with zero new requests, and does not retry denial,
  unknown or oversized-response outcomes.
- Cancellation drains an in-flight response and prevents the next source request.
  An additional feature-gated slow-storage test saturates the actual queue:
  blocked producer sends are observed and all 16 synthetic snapshots complete.
- Raw snapshots are ordered by recorded receipt time; missing supplied source
  clocks remain missing. Response tampering is detected before new journal import.
- Collector → existing validator → SQLite journal → exact export → existing
  replay produces byte-identical data and identical six-scenario reports.
  The replay's exact legs feed one simulated order and the shared account.

The numerical demo outcomes ($47 and $62 net including withdrawals) are
hand-constructed **test fixtures**, not strategy performance. Their deliberate
rejections are audited and preserve exit code 2. The replay-linked example also
retains a negative marked result after its explicit fee, rather than replacing
it with a favorable average price.

## Measurements

The synthetic collector check processed **4,096 records in 16 pages**, with a
four-request admission limit and queue capacity one. The Windows release check
took **0.446 seconds including journal initialization**, with two requests
observed concurrently at the synthetic server. Its saved receipt records
elapsed time including journal initialization, observed server concurrency and
blocked sends. The ordinary fast loopback benchmark need not saturate the queue;
the separate slow-storage test proves that behavior.

The account benchmark processes **4,003 events / 2,000 synthetic round trips**
in three fresh invocations. It checks all events accepted, exact ending cash,
fees and withdrawals. Three payments in one UTC month count as **one paying
month**, not three. The release benchmark receipt reports time and Windows
native-process peak working set; OS cache and other processes are excluded.
Median processing time was **26.74 milliseconds**, with a maximum measured
native-process working set of **12,423,168 bytes (11.85 MiB)**.

Detailed numerical timing and final executable hashes are in the build receipt
and release manifest below. These small synthetic workloads do not establish
production capacity or performance against another engine.

## Evidence and packages

- `local-results/v0.4/release-tests.log`
- `local-results/v0.4/release-clippy.log`
- `local-results/v0.4/windows-release/RESULT.json`
- `local-results/v0.4/linux-release.json` and its native Linux result directory
- `local-results/v0.4/account-benchmark-release/RESULT.json`
- `local-results/v0.4/BUILD_RECEIPT.json`
- `dist/market-lab-0.4.0-manifest.json`

Native Windows and Linux packages contain the new lab and journal executables,
synthetic examples and guides. The already verified replay executable is included
as a separately identified older companion, so the end-to-end demo works without
rebuilding or replacing the live browser preview. Source archives contain tests
and harnesses, but exclude actual market samples, databases, WAL/spool files,
installers, credentials and fault-injection executables. Previous release
archives are hash-verified unchanged.

No current collector, forecast, provider account, trading book, schedule or VPS
configuration was changed. All HTTP in these checks was synthetic loopback.
The goal remains cleared. Read LAB.md for exact operating limits, input contracts
and the code/interview walkthrough.
