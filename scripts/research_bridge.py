"""Subprocess boundary for existing Python research. No networking or broker imports."""
import json
import os
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]
BINARY = ROOT / "target" / "release" / ("market-replay.exe" if os.name == "nt" else "market-replay")


def evaluate(input_path, request_path=None, *, binary=BINARY):
    command = [str(binary), "replay" if request_path else "validate", "--input", str(input_path)]
    if request_path:
        command += ["--request", str(request_path)]
    return _execute(command)


def evaluate_batch(input_path, requests_path, *, binary=BINARY):
    command = [
        str(binary),
        "batch",
        "--input",
        str(input_path),
        "--requests",
        str(requests_path),
    ]
    return _execute(command)


def _execute(command):
    result = subprocess.run(
        command, capture_output=True, encoding="utf-8", timeout=60, check=False
    )
    if result.returncode not in (0, 2):
        raise RuntimeError(result.stderr.strip() or f"validator exited {result.returncode}")
    return {"exit_code": result.returncode, "report": json.loads(result.stdout)}


if __name__ == "__main__":
    import argparse
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("input", type=Path)
    parser.add_argument("--request", type=Path)
    args = parser.parse_args()
    print(json.dumps(evaluate(args.input, args.request), indent=2))

