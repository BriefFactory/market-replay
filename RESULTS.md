# Verified engineering results — December 3, 2026

These are the preserved **version 0.1** results. For the current batch/API/browser
release, see [RESULTS_V2.md](RESULTS_V2.md).

This is a data-validation and replay component. No real-money order was placed,
no income result was produced, and no collector or frozen strategy was changed.

## Correctness and integration

- **17 Rust tests pass on Windows and Linux.** The Linux x86_64/musl binary and
  the same test suite ran in the PC's existing Ubuntu WSL. Both venue replay
  demos also passed on Linux. No VPS deployment or Linux package install.
- **Clippy:** all targets pass with warnings denied. **rustfmt:** passes.
- **Python/CLI check:** both exact replay examples, latency sensitivity,
  partial-depth/exit 2, stale unknown, input SHA256, CSV create-new protection,
  malformed/duplicate JSON exit 1, and original fixture immutability pass.
- **Actual Kalshi parsing:** an explicitly released 850-byte public snapshot
  and its original receipt were hash-verified. Rust matched the existing saved
  normalization: best YES bid 0.47, derived YES ask 0.48, best-ask quantity
  **158.09**, total visible ask quantity **15,486.01**. These quantities are
  deliberately distinct. The original observation remains no-paper; it was
  never used for a new financial replay.
- **Actual Coinbase parsing:** an explicitly released 174-byte public BTC-USD
  **Level 1** snapshot and receipt were hash-verified. Both exact top prices and
  quantities match direct Decimal inspection of the original JSON. No legacy
  collector/parser entry point was executed. Real multi-level/delta feed
  integration remains **unverified**; synthetic tests establish code behavior,
  not a complete historical capture.

The actual samples/receipts and private release metadata are not included in the
portfolio source archive. The underlying files remain unchanged in their owners'
custody; derived checks stay under ignored `local-results/released-samples/`.

## Reproducible synthetic benchmark

Windows native optimized executable, Rust 1.100.1, three runs per workload.
Medians include process startup, input parsing, book updates and SHA256. Inputs
contain one Coinbase book with two ask levels and absolute-size updates.

| Records | Input bytes | Rust median | Python reference median | Rust maximum peak working set |
|---:|---:|---:|---:|---:|
| 100,000 | 19,534,021 | 0.340 s | 0.577 s | 3.30 MiB |
| 400,000 | 78,784,021 | 1.355 s | 1.980 s | 3.29 MiB |

On the larger workload Rust was approximately **1.46 times faster** than this
focused Python Decimal/hash reference, which peaked at approximately **21.75
MiB**. Both paths matched record count, input hash and final best-ask price/size.

This is not a full-engine equivalence benchmark, an improvement measurement of
the existing production bot, a latency SLA, or proof of profit. Rust also performs
checks the small reference does not, including duplicate JSON key rejection.
The fixed-book benchmark supports history-independent memory under the tested
limits; it does not prove constant RAM with unlimited active books or depth.
Peak working set covers the measured native process, not kernel or whole-PC RAM.

The full receipt is `local-results/benchmark-release.json`, also copied to
`benchmark-results.json` for the clean source package. It records the exact
binary/input hashes, Python version, per-run times, and memory measurements.

To generate new evidence without overwriting the original:

```powershell
python scripts/benchmark.py --counts 100000 400000 --repeats 3 --reuse-inputs --output local-results/benchmark-new.json
```

## Research use and current boundaries

Use the tool as an additional offline input-quality check before an existing
research engine consumes an explicitly released tape. Its caller must still
apply that study's source, custody, account, cash, fee and confirmation rules.

Gross depth projections do not include fees. No binary payout/settlement,
strategy P&L, reserve management, funding, liquidation, AMM curve, blockchain
finality, resting-order queue or actual exchange fill is simulated. The Python
cash ledger and existing study engines remain authoritative for those jobs.

## Resume wording supported by this build

> Built a Rust market-data validator and deterministic replay tool for Kalshi
> and crypto research, integrating with Python and using exact fixed-point
> arithmetic, sequence-gap quarantine and bounded-memory streaming. Verified
> 17 tests on Windows and Linux; processed 400,000 synthetic updates in 1.36
> seconds at approximately 3.3 MiB peak process memory.

Describe your actual contribution and be able to explain the code and tests.
Do not claim a profitable trading strategy, live exchange deployment, complete
real crypto L2 coverage, or benchmark results for other machines/workloads.
