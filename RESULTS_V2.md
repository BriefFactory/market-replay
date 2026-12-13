# Version 0.2 — measured workbench results

Verified December 3, 2026. The first release and its original archives/receipts
remain preserved. This release adds batch processing, a local async API and an
interactive browser interface. No strategy, collector or protected sample was
changed; there were zero new market-source requests or real-money orders.

## The useful performance improvement

Sixteen fixed scenarios were run against the same 400,000-record synthetic
Coinbase tape, with the optimized Windows executable. Each scenario varied a
declared size, delay or decision time. Three runs per method; startup included.

| Method | Median total time | Input passes | Results |
|---|---:|---:|---|
| Sixteen separate replays | 21.923 seconds | 16 | All retained |
| One batch | 1.373 seconds | 1 | Exactly identical |

This is approximately **15.97 times faster** on the measured workload. The batch
process peaked at **4,018,176 bytes (3.83 MiB)** working set. That excludes the
browser, kernel and unrelated processes. The improvement comes from avoiding
repeated input parsing/hashing, not parallelizing the scenarios. It is not a
profit result, exchange-latency claim, or general speed guarantee.

`batch-benchmark-results.json` contains the exact final binary/input hashes,
all run timings and memory values. The input is the same 78,784,021-byte,
one-book tape used in the original synthetic benchmark. All sixteen outputs
were compared field-for-field against each independent replay. There was no
selection of profitable scenarios or use of an experimental payoff.

## Checks completed

- **21 Rust tests pass on Windows and Linux:** the original 17 plus four batch
  cases. A counting reader confirms one pass. Other batch cases verify original
  request order, independent duplicate scenarios, partial/unknown retention,
  invalid-batch rejection before reading and full unknown-result metadata.
- **API:** actual loopback HTTP requests verify exact scenario results, partial
  and unknown outcomes, source/Host protections, strict JSON, content type,
  scenario/body caps, invalid-tape responses, method rejection, overload refusal,
  an upload holding its admission slot, responsive health while busy and slot
  recovery after that upload is aborted.
- **Browser:** actual Microsoft Edge in an isolated headless profile verifies
  initial demo/metrics, row selection and chart filtering, scenario additions,
  JSON errors, local imports, exact CRLF input hash, stale in-flight suppression,
  untrusted labels rendered as text, exact JSON export, mobile/desktop layout,
  no page errors and no external page requests. Screenshots are retained locally.
- **Regression:** the two explicitly released real snapshots produce exactly
  the same validation reports as version 0.1. Neither was financially replayed.
  Actual Coinbase L2 capture completeness remains unverified.
- **Tooling:** rustfmt, Clippy with warnings denied, existing Python/CLI checks
  and the new Python batch bridge pass.

Linux x86_64/musl was built from Windows with Rust's existing rust-lld, then its
21 tests and both CLI examples ran in the existing Ubuntu WSL. HTTP/browser
integration was exercised on Windows; Linux HTTP operation was not separately
tested. The reviewed browser workbench uses the API, not WebAssembly.

An actual test caught the need to reject advertised oversized bodies before
waiting for upload. Another check caught the difference between original CRLF
file bytes and a textarea's normalized display. Both were corrected and checked.
Earlier attempts and version 0.1 receipts remain available under local-results.

## Runtime and reproducibility

The app binds only to localhost. Fixed caps and one admitted CPU job prevent
unbounded batch fan-out. It uses Axum/Tokio for HTTP, with a blocking worker for
the synchronous replay core. A browser disconnect does not prematurely release
that worker's semaphore permit. No file-reading API, proxy, provider credentials,
order route, periodic collector or automatic retry is present.

Start with `Run.ps1 serve --port 8765`, or run `batch` directly. Native packages
embed the UI; no Node/frontend install is needed to run the app. The optional
server can be excluded with `--no-default-features`. See WORKBENCH.md for limits,
API contracts and the code walkthrough.

Receipts: `local-results/v0.2/final-batch-benchmark/RESULT.json`,
`final-api-check.json`, `final-browser/browser-check.json`,
`linux-verification.json`, and `snapshot-regression.json`. Benchmark replays
can be reproduced with `scripts/benchmark_batch.py --output-dir NEW_DIRECTORY`.
The API/browser checks use only synthetic data and their own temporary servers.

## Resume and interview wording

> Built a Rust market-data replay engine, resource-bounded async API and local
> browser workbench integrated with Python. Verified 21 tests on Windows/Linux
> and matched all scenario outputs while reducing a 16-scenario synthetic replay
> workload from 21.92 seconds to 1.37 seconds through single-pass processing.

Explain your actual contribution and assistance honestly. This supports claims
about Rust ownership, exact arithmetic, bounded streaming, chronological replay,
async/blocking separation, API validation and frontend integration. It does not
establish live trading, profitable strategies or complete real crypto L2 data.
