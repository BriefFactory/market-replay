"""End-to-end check of the installed CLI and Python bridge on synthetic inputs."""
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile

from research_bridge import BINARY, ROOT, evaluate


def main():
    data = ROOT / "examples" / "mixed.jsonl"
    original = data.read_bytes()
    for name, cost in (("kalshi", "4.94"), ("crypto", "100.8")):
        result = evaluate(data, ROOT / "examples" / f"{name}-request.json")
        assert result["exit_code"] == 0
        assert result["report"]["replay"]["gross_notional"] == cost
        assert result["report"]["input_sha256"] == hashlib.sha256(original).hexdigest()
    output = ROOT / "local-results"
    output.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="cli-check-", dir=output) as folder:
        folder = Path(folder).resolve()
        assert folder.is_relative_to(output.resolve())  # cleanup is restricted to this new test directory
        request = json.loads((ROOT / "examples" / "crypto-request.json").read_text())
        request["quantity"] = "2"
        request_path = folder / "partial.json"
        request_path.write_text(json.dumps(request), encoding="utf-8")
        result = evaluate(data, request_path)
        assert result["exit_code"] == 2
        assert result["report"]["replay"]["filled"] == "1.2"
        assert result["report"]["replay"]["unfilled"] == "0.8"
        request["quantity"], request["latency_ms"] = "1", 0
        request_path.write_text(json.dumps(request), encoding="utf-8")
        assert evaluate(data, request_path)["report"]["replay"]["gross_notional"] == "100.5"
        request["latency_ms"], request["max_age_ms"] = 200, 20
        request_path.write_text(json.dumps(request), encoding="utf-8")
        assert evaluate(data, request_path)["report"]["replay"]["reason"] == "stale_book"
        csv_path = folder / "report.csv"
        command = [str(BINARY), "validate", "--input", str(data), "--csv", str(csv_path)]
        first = subprocess.run(command, capture_output=True, text=True, timeout=30)
        assert first.returncode == 0
        csv_bytes = csv_path.read_bytes()
        second = subprocess.run(command, capture_output=True, text=True, timeout=30)
        assert second.returncode == 1 and csv_path.read_bytes() == csv_bytes
        assert csv_bytes.startswith(b"category,name,value")
        malformed = folder / "bad.jsonl"
        malformed.write_text('{"venue":"coinbase","venue":"kalshi"}\n', encoding="utf-8")
        bad = subprocess.run([str(BINARY), "validate", "--input", str(malformed)], capture_output=True, text=True, timeout=30)
        assert bad.returncode == 1 and "duplicate JSON" in bad.stderr
    assert data.read_bytes() == original
    print(json.dumps({"status": "PASS", "checks": ["both venue scenarios", "input hash", "partial depth/exit2",
         "latency price change", "stale unknown", "CSV output/no overwrite", "malformed JSON exit1",
         "original synthetic input unchanged"], "financial_results": False}))


if __name__ == "__main__":
    main()
