# Crash-safe market-data journal: run it and explain it

`market-journal` stores finite, frozen Kalshi/Coinbase JSONL exports in a local
SQLite database. It preserves original bytes and a verified progress checkpoint
so an interrupted import can be reconciled without duplicating pages.
Its exports feed the existing validator, replay CLI and browser workbench.
It does not collect from an exchange or certify a profitable strategy.

## Run the demo

From this folder, using a **new** database and output path:

```powershell
New-Item -ItemType Directory -Force local-results | Out-Null
.\Journal.ps1 init --db local-results/my-journal.sqlite
.\Journal.ps1 import --db local-results/my-journal.sqlite --source demo --input examples/mixed.jsonl --page-records 2
.\Journal.ps1 verify --db local-results/my-journal.sqlite --source demo
.\Journal.ps1 export --db local-results/my-journal.sqlite --source demo --output local-results/my-export.jsonl
.\Run.ps1 batch --input local-results/my-export.jsonl --requests examples/batch-requests.json
```

The mixed demo contains deliberately incomplete scenarios: replay exit 2 means
the report needs attention, not that every requested simulated fill succeeded.
Native packages run the same commands with `market-journal.exe` (Windows) or
`./market-journal` (Linux); Rust, Python and a separate SQLite install are not
needed to run the journal. Python is needed only for the failure harness.

Commands print JSON. Exit 0 means command success; 1 means invalid input,
conflicting content or storage failure; 2 means a writer owns the database or
an uncertain/incomplete source needs attention. Errors never trigger a retry.

## What happens during an import

Follow `src/journal_main.rs -> Journal::open -> prepare -> import_inner ->
begin -> commit -> verify_conn`. The existing parser and SHA-256 logic are
reused rather than creating another market-data parser.

1. `prepare` validates the entire frozen input, binds its hash, byte count,
   record count and page size, and checks existing stored bytes against it.
2. `begin` durably records the next page's intent before the response is saved.
3. `commit` stores bytes and their hash, marks the intent committed, and advances
   the byte/record/page checkpoint in **one SQLite transaction**.
4. Only a verified full-source hash allows the source to become complete.

Tables are `sources` (identity/checkpoint), `attempts` (intent/outcome), and
`pages` (ordered original bytes). Primary keys and a partial unique index
prevent duplicate requests and multiple unresolved intents per source.
SQLite supplies WAL and FULL synchronous commits; this project does not
implement a database engine. See [SQLite WAL](https://www.sqlite.org/wal.html)
and [synchronous modes](https://www.sqlite.org/pragma.html#pragma_synchronous).

An exact duplicate page request is harmless; contradictory bytes for the same
request are rejected. This is local idempotent storage, **not** an exactly-once
network guarantee. The current implementation makes zero provider requests.

## Recovery and unknown outcomes

If a process dies before commit, the previous checkpoint survives. A durable
unfinished intent remains unresolved. If it dies after commit but before
acknowledgement, the committed page and checkpoint survive together.

```powershell
.\Journal.ps1 status --db local-results/my-journal.sqlite --source demo
.\Journal.ps1 recover --db local-results/my-journal.sqlite
.\Journal.ps1 reconcile-file --db local-results/my-journal.sqlite --source demo --input examples/mixed.jsonl
.\Journal.ps1 import --db local-results/my-journal.sqlite --source demo --input examples/mixed.jsonl --page-records 2
```

Run reconciliation only when status shows an uncertain intent. It requires the
same retained, fingerprint-verified frozen file. Recovery itself issues no
request and commits no replacement page. Read-only status never changes an
active writer's intent. An OS file lock prevents a second conforming writer
or recovery process from taking ownership while the original is alive.

## Rust concepts worth explaining

- **Ownership/RAII:** `Journal` owns a connection and a locked `File`. Dropping
  the journal closes them; dropping an uncommitted transaction rolls it back.
- **Borrowing:** functions pass `&Path` and borrowed connections; page payloads
  are bounded, rather than cloning a whole history into memory.
- **Explicit errors:** `Result`, `?` and an exhaustive error enum carry busy,
  conflict, uncertain, I/O and SQLite failures to the CLI.
- **Transactions versus memory safety:** Rust prevents many memory mistakes;
  SQLite transactions and the checkpoint protocol supply storage consistency.
- **Feature gates:** production builds exclude fault injection. A separately
  compiled example pauses at specific write boundaries for the harness.
- **Streaming integrity:** a page hash catches corruption; source and prefix
  hashes bind a resume to the actual retained bytes.

### A defensible one-minute interview answer

> I built a Rust journal for the market-data replay tools in my research
> projects. An interrupted import could otherwise leave the data and its
> progress checkpoint disagreeing. I used SQLite transactions to commit the
> page and checkpoint together, plus a durable intent record to distinguish
> an unfinished operation from a commit whose acknowledgement was lost.
> Recovery refuses to silently retry an unknown outcome. I tested it by
> killing only synthetic writers at three transaction boundaries, including
> after dirty WAL frames were flushed, and by forcing SQLite's database-full
> error. After restart I checked checkpoints, duplicates and byte-for-byte
> exports on Windows and Linux. I reused the existing parser and kept the
> implementation bounded and separate from live collectors.

Use the Linux sentence only with the completed receipt in RESULTS_V3.md.
Do not claim profitable trading, power-failure certification, distributed
exactly-once delivery or production-collector migration.

## Reproduce the checks

```powershell
cargo test --locked --no-default-features --features fault-injection -- --test-threads=2
cargo clippy --all-targets --locked --no-default-features --features fault-injection -- -D warnings
cargo build --release --locked --no-default-features --features journal --bin market-journal
cargo build --release --locked --no-default-features --features fault-injection --example journal_fault_writer
python scripts/journal_faults.py --output-dir local-results/my-new-fault-check
```

The harness tracks its own child handles, verifies their phase/PID handshakes
and kills only those children. It never discovers a collector by process name.
Fault writers require an adjacent synthetic-test sentinel. Database-full is
simulated using SQLite's page limit; no drive is filled. Test output directories
must be new. Existing result receipts are retained.

For Linux from this Windows PC, `python scripts/check_journal_linux.py` uses
the already installed Rust musl target and checksum-pinned Zig 0.17.1 under
`%LOCALAPPDATA%/Programs/MarketReplayCrossTools`. Zig compiles bundled SQLite;
Rust's installed linker links the executable. No global PATH or WSL package
changes are made. The free official Windows Zig archive has SHA-256
`b03f477a1943673e02aca0f570e8030dffd536ce1f45cbc4d3326ec31159562e`.
The helper refuses to overwrite its successful Linux receipt. Linux tests
use native `/tmp` databases, never a shared Windows/Linux live WAL database.

## Deliberate limits and safe use

Frozen input: 1 byte to 256 MiB per source; 1..1024 records per page; page
payload at most 1 MiB. Shard larger exports into independently identified
sources. Full preflight and committed-prefix verification happen on resume;
this is bounded-memory recovery, not constant-time resume. Database page
limit is 262144 (approximately 1 GiB at the default 4096-byte page size);
the WAL and export also require free space. This is not a machine-wide disk
quota. Single writer per database; use separate databases if measured
throughput requires independent writers.

Keep live databases on a local filesystem. Do not put an open WAL database on
Drive/network storage or copy its `.sqlite` file alone while it is running.
Close all connections cleanly or use SQLite's backup API for a consistent
backup, then verify the restored copy. This task does not replace the fleet's
Drive restore procedure. Export refuses an existing destination and publishes
only a complete, hash-verified file using a same-directory hard link.

Tests establish process-crash recovery and simulated SQLite-full behavior.
They do not establish physical power-loss durability, damaged hardware
recovery, filesystem honesty or availability under a genuinely full disk.
Hashes detect inconsistency, not malicious modification of all stored hashes.
Validation warnings remain warnings; storing bytes does not qualify them for
a financial experiment. No source grants, sealed records, live services or
collector configurations are changed.
