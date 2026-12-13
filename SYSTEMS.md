# Three Rust systems projects

[Open the interactive replay](examples/flight-demo.html). At noon plus two seconds, read both bids. Step forward until the sequence gap, then once more to the recovery snapshot. The page runs locally and embeds answers produced by the Rust binary.

## Run the demos

From the source directory, `python scripts/systems_demo.py` uses Cargo to build just the three binaries and runs the examples on fresh synthetic inputs. Use `python3` on Linux. The profiler requires Linux with procfs; Windows runs the other two. The build uses the locked crates, a Rust toolchain with edition 2024 and stable file locks (tested with Rust 1.100.1), and a C compiler for bundled SQLite. Python 3.10+ is used by the demo. The binaries themselves run independently of Python.

From an extracted native package, run `python scripts/systems_demo.py --bin-dir bin`. On Linux add `--full` for the 100,000 and one million event benchmarks, `--rclone /path/to/rclone` for the actual process-kill and range transport test, and `--output result.json` to keep a new receipt. The full build benchmark uses GNU time. The Linux synchronous-write demo uses a scratch directory in /var/tmp. The Windows corpus and checkpoint checks use temporary files. Add `--html replay.html` to generate a fresh interactive demo.

## 1. What price had actually reached the trader?

Run `flight-recorder build examples/mixed.jsonl demo.sqlite`, then `flight-recorder at demo.sqlite kalshi demo-session/sid2 DEMO-YES 1095`. The first command creates a new index. The second opens it read-only. Each side reports the last observed bid and ask, quantities, and the event's two timestamps. Kalshi prices use the YES book. The bundled mixed capture also contains a Coinbase instrument.

**Walk through the code.** Start with [flight.rs](src/flight.rs). Each envelope goes through the same venue decoder, exact-price arithmetic, and sequence-aware book engine as the existing depth replay. The recorder persists top-of-book state and writes separate SQLite indexes for exchange time and receipt time. A lookup selects the last event at or before the requested millisecond. Input order breaks ties. The trader view answers what the recorder had received by that instant. The exchange view retrospectively places recorded events at their source times. A missing or regressing source clock disables the exchange timeline for the affected subscription. A detected sequence gap invalidates sibling instruments on that stream until each receives a recovery snapshot. A malformed message or regressing receipt clock rejects the index build.

**What the answer covers.** Each query returns the last recorded top of book; inspect its age. Exact-time inclusion is intentional for this viewer. The existing strategy simulator uses its own stricter decision boundary. Missing events can precede detection of a gap. Exchange history describes captured events, and neither timeline establishes an executable fill.

**Performance measured on Ubuntu under WSL, synthetic single-market captures.** Each size had 42 queries across both clocks, alternating which query plan ran first. Both plans used the same stored states and database connection. Every materialized row was checked independently against the generated raw event, and the four-event demo was compared with an independent chronological replay at 44 clock boundaries.

| Events | Index build | Index size | Build peak RSS | Indexed p50 / p95 | Table scan p50 / p95 |
|---:|---:|---:|---:|---:|---:|
| 100,000 | 0.61 s | 5.95 MiB | 6.07 MiB | 0.085 / 0.118 ms | 13.68 / 22.27 ms |
| 1,000,000 | 5.95 s | 60.40 MiB | 5.98 MiB | 0.153 / 0.173 ms | 137.64 / 220.83 ms |

A one-off lookup near the start of the ordered million-event raw file took **0.39 ms** with a forward scan. Building a six-second index makes sense when repeated historical queries justify the cost. The fixture and SQLite file were on Linux temporary storage. The peak figure measures the builder process and excludes OS file cache. Query timings cover the Rust lookup, including the shared market lookup; process startup is outside the measurement.

**Interview answer:** “I could replay an entire file, but someone reviewing a decision needs two clocks. I indexed the validated book under both, then checked the answers at the boundaries where late data could change the decision.”

## 2. How much data must a damaged restore download again?

For an already downloaded private backup, use `./Run.ps1 verify-backup-file TRUSTED-KEEPER DOWNLOADED-COPY NEW-OUTPUT --sha256 RECORDED-SHA256`. This pins both originals, creates a Rust chunk manifest from the independent keeper, restores from the downloaded bytes and verifies the published copy. Record the acquisition transport separately. It does not establish application-level restore correctness or authorize retention/deletion.

```text
restore-verify manifest original-tree backup-manifest.json
restore-verify restore backup-manifest.json rclone=mydrive:backup-prefix new-restore
restore-verify verify backup-manifest.json new-restore/data
restore-verify recover backup-manifest.json rclone=mydrive:backup-prefix damaged-tree new-recovery
```

Use an existing named rclone remote or a local directory as the source. Rclone must be on PATH or specified via RCLONE_EXE. Back up the trusted manifest separately. Create it from a stable snapshot, outside the source tree. It describes regular file paths and contents. Empty directories, ACLs, link semantics and application-consistent database snapshots are outside its format. The destination must be private and support same-volume hard links.

**Walk through the code.** [restore-verify.rs](src/bin/restore-verify.rs) hashes each 1 MiB range and the whole file. A manifest fingerprint and exclusive OS lock bind a work directory to a single restore. Restart checks the bytes already on disk. `recover` can also use an existing damaged tree as a read-only donor. Each good chunk is reused, each missing or wrong chunk is fetched and checked, and the assembled file is checked again before publication. A same-volume hard link publishes without clobbering a different file. A broken published file can be recovered into a fresh directory, preserving the damaged original. Path traversal, reparse points, and symlinks in the managed tree are rejected. Operate on directories under your control.

**Measured recovery:** The Linux harness killed a restore after at least 2 MiB had landed. Restart reused 2 MiB and finished. In a second test it corrupted one byte in a 24 MiB + 3 byte file. Whole-file verification detected it; recovery fetched exactly **1,048,576 bytes**, reused **24,117,251 bytes**, and verified both manifest files. The transport was the actual rclone executable reading byte ranges through an isolated local alias. Windows also passed checkpoint, corruption, recovery and verification. Production Google Drive transfer, cloud bandwidth accounting, and physical power loss remain unmeasured.

**Interview answer:** “I deliberately killed the restore and damaged a file. The restart trusted only bytes it could hash. Then I counted how many source bytes the repair needed.”

## 3. Which stage is holding up a collector?

```text
collector-profiler PID INTERVAL_MS SAMPLES
collector-profiler PID INTERVAL_MS SAMPLES /path/to/atomic-stage-counters.json
```

**Walk through the code.** [collector-profiler.rs](src/bin/collector-profiler.rs) samples Linux procfs for the target's start identity, CPU ticks, resident memory and process I/O. It checks the identity on each sample so PID reuse cannot silently join two processes. It keeps running totals and peaks. Optional stage counters add backlog and cumulative wall time in the storage and consumer stages. The producer atomically replaces the JSON file with integer fields `pid, start_ticks, produced, consumed, sink_ns, consumer_ns`. Use disjoint timing scopes for those two stages. Counters must be monotone. A measured backlog and a greater than 2:1 time ratio identify the dominant measured stage. Ambiguous samples and OS-only observations give an undetermined cause. This sampler reports a specific process and excludes its children.

**Measured diagnosis:** Three disk-heavy runs performed repeated synchronous writes on ext4; three consumer-heavy runs delayed the consumer while doing ordinary buffered writes. All six correctly identified the deliberately slower stage. Each run collected 50 samples at a requested 10 ms interval, and both cases reached a backlog of eight. Against three unprofiled runs for each case, median workload wall time changed by **−0.77%** for storage and **+0.18%** for the consumer. The sampler spent roughly **7–9 ms** collecting around half a second of observations. These short paired measurements bound what we observed on this host. A busy production collector needs its own overhead measurement. Storage-stage time can include filesystem and scheduler delay.

**Interview answer:** “Both collectors had a full queue. I measured the time spent in each stage and checked the diagnosis against controlled workloads. I also timed the same workload without my sampler.”

Run the [synthetic system checks](scripts/systems_demo.py) to reproduce the local measurements.
