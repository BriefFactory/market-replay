# Version 0.3 journal results — December 3, 2026

Delivered a separate Rust/SQLite journal plus an opt-in synthetic fault writer
and a process-kill harness. No live collector was migrated or interrupted.
These are engineering results, not income or live-execution results.

## Verification

| Check | Windows x64 | Linux x64 musl in existing Ubuntu WSL |
|---|---|---|
| Rust tests | 29 passed: 8 journal + 21 existing replay/batch | Same 29 passed |
| Kill after durable intent, before page write | Previous 2-record checkpoint; 1 uncertain intent | Same |
| Kill after uncommitted WAL write | Previous 2-record checkpoint; 1 uncertain intent | Same |
| Kill after committed page, acknowledgement lost | 4 records retained; no uncertain intent or duplicate | Same |
| Kill after last page commit, before complete marker | 6 records retained; resumed finalization without duplicate | Same |
| SQLite page-quota FULL | Committed prefix preserved; explicit reconciliation succeeded | Same |

Each recovered source finished with 6 records in 3 pages and a byte-identical
export. Writer-lock exclusion, read-only observation, truncated-input rejection
and foreign-database preservation also passed. Clippy passed with warnings
denied. The failure harness never filled a real drive: it constrained only
a disposable test database. Kill targets were original owned child handles,
verified against their PID/phase handshake.

The pre-commit case forced dirty SQLite pages to WAL before termination.
Recovery retained the earlier checkpoint rather than publishing that transaction.
Ordinary binaries omit the fault-injection feature; the writer requires a
synthetic-test sentinel. No provider calls or automatic request retries occurred.

## Performance measurement

Three fresh Windows databases; normal production-feature binary; 100,000
synthetic one-book Coinbase records, **19,534,021 input bytes**. Page size was
256 records; each import produced 391 pages and a 19,832,832-byte closed database.

- Median import: **1.387702 seconds** (individual runs 1.357001–1.413649 seconds).
- Peak native process working set: **7,766,016 bytes**, about **7.41 MiB**.
- Reimport of the exact same source added no records/pages; elapsed 0.407–0.409 s.
- Every exported file matched the full original SHA-256.

Time includes process startup, full existing-parser validation, durable intent
and page transactions, and final stored-source verification. Memory excludes
the operating system's file cache and all other processes. This small synthetic
workload is not a production throughput guarantee or a comparison with a
different collector. Use `python scripts/benchmark_journal.py` to reproduce in
a new results directory; it refuses to overwrite an existing benchmark.

## Existing research-tool integration

The six-record mixed Kalshi/Coinbase demo was imported into a fresh journal,
verified and exported. The existing replay executable returned **identical
six-scenario JSON** for original and restored inputs, preserving exit 2 for
partial/unknown scenarios. No incomplete source became a complete recording.
The older review server and its executable were left untouched.

## Artifacts and evidence

Native executable SHA-256:

| Executable | SHA-256 |
|---|---|
| Windows normal journal | `493399767f29b29cf950e9d9003714093a4297a8ed47de7c02c60b82e1a4b547` |
| Linux normal journal | `4722523699030f4b6c115c604cc45962c36d48906d72ce6568917b15c872543a` |

Both report journal 0.3.0, bundled SQLite 3.54.1 and `fault_injection:false`.
Builds used Rust 1.100.1 with bundled SQLite; the Linux C build used the free
checksum-verified Zig 0.17.1 compiler. No global PATH change was required for Zig.

Local detailed receipts, deliberately excluded from the source archive:

- `local-results/v0.3/windows-tests.log`, `clippy.log`
- `local-results/v0.3/final-fault-harness/RESULT.json`
- `local-results/v0.3/linux-journal-check.json`
- `local-results/v0.3/benchmark/RESULT.json`
- `local-results/v0.3/pipeline/RESULT.json`
- `local-results/v0.3/BUILD_RECEIPT.json`

Versioned native packages contain the journal executable, synthetic demo and
guides. The clean source package includes the reproducible fault harness and
tests; it excludes databases, WAL files, installers, real-market samples and
fault-injection executables. The source manifest and package hashes are in
`dist/market-journal-0.3.0-manifest.json`. Prior release archives are preserved.

## Limits of the evidence

Verified: process termination/restart and simulated SQLite FULL, exact local
storage identity, bounded page handling, and compatibility with existing replay.
Not verified: physical power-loss durability, actual full-disk behavior,
deployment into a production collector, distributed exactly-once processing,
any new market-data entitlement, or trading profitability. Inputs are finite
frozen exports up to 256 MiB; live SQLite files belong on local storage.

Read [JOURNAL.md](JOURNAL.md) for commands, recovery boundaries and an interview
walkthrough tied to this implementation.
