"""Synthetic Coinbase benchmark, not a production-engine comparison.

Times include startup, parsing and SHA256. Windows memory is native-process
peak working set, not total machine RAM. Both paths check matching final quotes.
"""
import argparse
import ctypes
from ctypes import wintypes
from decimal import Decimal
import hashlib
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]


def reference(path):
    sha = hashlib.sha256()
    bids, asks = {}, {}
    count, last = 0, -1
    with open(path, "rb") as source:
        for line in source:
            sha.update(line)
            event = json.loads(line)
            assert event["received_ts_ms"] >= last
            last = event["received_ts_ms"]
            assert 0 <= event["source_ts_ms"] <= last
            message = event["message"]
            if message["type"] == "snapshot":
                bids = {Decimal(p): Decimal(q) for p, q in message["bids"]}
                asks = {Decimal(p): Decimal(q) for p, q in message["asks"]}
            else:
                for side, price, size in message["changes"]:
                    target = bids if side == "buy" else asks
                    price, size = Decimal(price), Decimal(size)
                    assert price > 0 and size >= 0
                    if size:
                        target[price] = size
                    else:
                        target.pop(price, None)
            assert max(bids) < min(asks)
            count += 1
    best = min(asks)
    return {"records": count, "input_sha256": sha.hexdigest(),
            "price": str(best), "quantity": str(asks[best])}


class MemoryCounters(ctypes.Structure):
    _fields_ = [("cb", wintypes.DWORD), ("PageFaultCount", wintypes.DWORD)] + [
        (name, ctypes.c_size_t) for name in (
            "PeakWorkingSetSize", "WorkingSetSize", "QuotaPeakPagedPoolUsage", "QuotaPagedPoolUsage",
            "QuotaPeakNonPagedPoolUsage", "QuotaNonPagedPoolUsage", "PagefileUsage", "PeakPagefileUsage")]


def measure(command):
    start = time.perf_counter()
    child = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        out, err = child.communicate(timeout=120)
    except subprocess.TimeoutExpired:
        child.kill()
        child.communicate()
        raise
    elapsed = time.perf_counter() - start
    if child.returncode:
        raise RuntimeError(err.decode(errors="replace"))
    peak = None
    if os.name == "nt":
        counters = MemoryCounters()
        counters.cb = ctypes.sizeof(counters)
        get_memory = ctypes.windll.psapi.GetProcessMemoryInfo
        get_memory.argtypes = [wintypes.HANDLE, ctypes.POINTER(MemoryCounters), wintypes.DWORD]
        get_memory.restype = wintypes.BOOL
        if not get_memory(wintypes.HANDLE(int(child._handle)), ctypes.byref(counters), counters.cb):
            raise ctypes.WinError()
        peak = counters.PeakWorkingSetSize
    return {"seconds": elapsed, "peak_working_set_bytes": peak, "output": json.loads(out)}


def generate(path, count):
    with path.open("x", encoding="utf-8", newline="\n") as target:
        for i in range(count):
            message = {"type": "snapshot", "product_id": "BTC-USD", "bids": [["99", "1"]],
                       "asks": [["100", "0.5"], ["101", "1.5"]]} if i == 0 else {
                       "type": "l2update", "product_id": "BTC-USD", "changes": [["sell", "100", "0.25" if i % 2 else "0.5"]]}
            target.write(json.dumps({"venue": "coinbase", "stream": "benchmark", "instrument": "BTC-USD",
                                    "received_ts_ms": i + 1000, "source_ts_ms": i + 999,
                                    "message": message}, separators=(",", ":")) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reference", type=Path)
    parser.add_argument("--counts", type=int, nargs="+", default=[100_000, 400_000])
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--reuse-inputs", action="store_true")
    args = parser.parse_args()
    if args.reference:
        print(json.dumps(reference(args.reference)))
        return
    output = args.output or ROOT / "local-results" / "benchmark.json"
    output.parent.mkdir(parents=True, exist_ok=True)
    if output.exists():
        raise FileExistsError(output)
    binary = ROOT / "target" / "release" / ("market-replay.exe" if os.name == "nt" else "market-replay")
    rows = []
    for count in args.counts:
        if count < 2 or args.repeats < 1:
            raise ValueError("counts >=2 and repeats >=1 required")
        path = output.parent / f"synthetic-{count}.jsonl"
        if not (args.reuse_inputs and path.exists()):
            generate(path, count)
        commands = {"rust": [str(binary), "validate", "--input", str(path)],
                    "python_focused_reference": [sys.executable, __file__, "--reference", str(path)]}
        measurements = {name: [measure(cmd) for _ in range(args.repeats)] for name, cmd in commands.items()}
        expected = measurements["python_focused_reference"][0]["output"]
        assert expected["records"] == count
        for measurement in measurements["rust"]:
            actual = measurement["output"]
            assert actual["records"] == expected["records"] and actual["input_sha256"] == expected["input_sha256"]
            assert actual["errors"] == 0
            assert actual["books"][0]["best_ask"] == {k: expected[k] for k in ("price", "quantity")}
        row = {"records": count, "bytes": path.stat().st_size, "input_sha256": expected["input_sha256"],
               "repeats": args.repeats, "matched_checks": True}
        for name, values in measurements.items():
            row[name] = {"median_seconds": statistics.median(v["seconds"] for v in values),
                         "max_peak_working_set_bytes": max(v["peak_working_set_bytes"] or 0 for v in values),
                         "runs": [{k: v for k, v in result.items() if k != "output"} for result in values]}
        rows.append(row)
        print(json.dumps(row), flush=True)
    report = {"binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(), "python": sys.version,
              "platform": sys.platform, "workload": "synthetic Coinbase snapshot plus absolute-size deltas, one book/two asks",
              "comparison": "Focused Python Decimal/hash reference; not parity with complete production engine",
              "memory_scope": "Native process peak working set; not kernel, other processes or fleet RAM", "rows": rows}
    with output.open("x", encoding="utf-8") as target:
        json.dump(report, target, indent=2)


if __name__ == "__main__":
    main()
