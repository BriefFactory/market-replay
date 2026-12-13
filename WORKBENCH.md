# Using and explaining the version 0.2 workbench

## Review a completed project result

Use `./Run.ps1 review` on Windows, or open `web/index.html` directly. Select a saved Rust validator, batch, or Fair Price cash post-run comparison JSON. Market reports show the instrument, prices, clock, warnings and replay outcome. Cash reports show ledger values alongside the two Rust differences and the extent of drawdown verification. The original JSON text remains available. This mode needs no running server or replay permission. Use it to check a released report before citing it in a project decision.

## Open the local application

From this project folder:

```powershell
.\Run.ps1 serve --port 8765
```

Open `http://127.0.0.1:8765` on the Windows PC. The executable contains its HTML,
CSS, JavaScript and synthetic examples. There is no frontend package installation
or hosted account. A native bundle can start with `market-replay.exe serve`.
The service runs only while you keep that command running; Ctrl+C stops it.
There is no scheduled restart or job watcher. If the port is occupied, select
another port instead of stopping an unknown process.

The initial six-scenario demo includes four complete visible-depth results,
one partial result and one unknown. None is a profit or actual fill.

1. Select a row to inspect its consumed levels. Compare delay/price only for
   matching market, action, quantity, decision time and age limit.
2. Change quantity or delay and click **Add scenario**. The new row preserves
   the selected scenario's other fields. Run again to calculate every row.
3. The JSON editor can define different markets/actions/clocks. Every scenario
   must reference a stream/instrument actually present in the recording.
4. Import an explicitly authorized local UTF-8 JSONL recording. Browser imports
   are capped at 4 MiB. Original UTF-8 line endings are retained for the input
   hash; editing the recording intentionally creates a changed input. Invalid
   UTF-8 is rejected. The textarea is not used to silently normalize an import.
5. **Export JSON** saves the exact server response, including input hash,
   assumptions, warnings, partial quantities and unknowns. No result is saved
   to the server. The browser does not round-trip the exported response through
   JavaScript numbers. Request clock integers must be JavaScript-safe integers.

Changing inputs clears old results. A response arriving after an in-flight edit
is discarded instead of being displayed as a result for the new input. There
are no automatic retries or external market requests.

## Batch research from the CLI

```powershell
.\Run.ps1 batch --input examples/mixed.jsonl --requests examples/batch-requests.json --csv local-results/scenarios.csv
```

`--requests` is a JSON array of the same request objects used by single replay.
The array is frozen before the input is processed. CLI maximum: 128 scenarios,
128 KiB scenario file. All scenarios are retained in original request order.
The mixed example returns exit 2 because partial and unknown results are present;
that is expected. CSV includes every scenario and refuses to overwrite a file.

Use `scripts.research_bridge.evaluate_batch(input_path, requests_path)` from
Python. It returns exit code and parsed report without importing a bot. A batch
has `schema: market-replay.batch.v1`, one shared `validation` report and a
`scenarios` array. The zero-based `scenario_index` refers to the original array.
Each result contains its exact request. No scenario consumes another's depth;
this is sensitivity testing, not a portfolio sharing inventory or capital.

Batch memory includes current book state and retained per-scenario results.
It does not retain the whole tape. Memory still grows with the configured book,
level and scenario counts; the benchmark does not establish constant memory
for unlimited output depth. Fees, settlements and cash remain outside this tool.

## HTTP contract

- `GET /api/health`: version and fixed service limits.
- `GET /api/demo`: embedded synthetic tape and requests.
- `POST /api/batch`: JSON object with exactly `tape` (UTF-8 text) and `requests`.
- `/`, `/app.js`, `/style.css`: embedded browser app. No arbitrary file serving.

The service binds **127.0.0.1 only**. It checks Host and Origin, rejects cross-site
requests, has no CORS opt-in, and accepts no filesystem path, URL, credentials or
order instruction. Browser content cannot turn it into a file reader or proxy.
Responses are no-store and the app uses a restrictive content-security policy.

Service caps: 8 MiB JSON body, 32 scenarios, 16 books/streams, 512 levels per
side, 256 KiB per record, one admitted replay job. Larger recordings use the CLI.
Both advertised Content-Length and streamed body limits are checked. Busy
requests return 429 and are not queued. A 15-second HTTP timeout does not release
the blocking worker's resource slot prematurely. Partial/unknown computations
return a 200 report; malformed JSON is 400, invalid tape 422, oversized bodies
413, unsupported content type 415, and cross-origin/Host violations 403.

The input hash covers the UTF-8 tape submitted to the engine. It does not itself
certify source capture or prove a receipt's identity. Keep original study grants
and source hashes; never use this UI to open a protected confirmation sample.

## The code you should explain in an interview

**`run_many` in `src/lib.rs`:** order scenario indices by execution time. As the
reader advances, calculate each due scenario before applying the first record
at or after its cutoff. Keep a small map of scenarios waiting for their first
following record on the correct stream. That verifies the same boundary checks
as single replay. The input is hashed and validated once. Results are then
returned in the original request order. A counting-reader test proves the tape
is consumed once; equivalence tests cover all six example scenarios.

**`src/server.rs`:** Axum handles routing, typed boundaries and response codes.
Tokio handles async HTTP. CPU-heavy parsing/replay moves to `spawn_blocking`
instead of blocking the network executor. A semaphore admits one job before
body buffering. An `Arc`-owned permit moves into the blocking closure, so a
disconnected browser cannot release the slot while its work is still running.
This demonstrates ownership across threads without a shared mutable book.

**`web/app.js`:** plain JavaScript calls the API and renders text through DOM
text properties. Revision counters suppress stale responses. Original imported
tape text stays separate from the textarea's normalized display. JavaScript
numbers are used only for chart display; exact costs stay in Rust strings and
the exported response. The actual browser test checks line-ending hashes,
untrusted labels, edited inputs, imports, exports and responsive layout.

An accurate summary is: **“I built a single-pass Rust replay engine, exposed it
through a resource-bounded async API, and created a local browser workbench. I
verified equivalence against separate replays and measured the benefit of
avoiding repeated parsing.”** Add the measured numbers from RESULTS_V2.md.
