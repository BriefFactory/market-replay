"""Cross-build pure Rust for Linux/musl and run tests in existing Ubuntu WSL.

No WSL installation, package manager, network data source or VPS is touched.
Prerequisite: rustup target add x86_64-unknown-linux-musl.
"""
import hashlib
import argparse
import json
import os
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]
TOOLS = Path.home() / ".cargo" / "bin"


def command(args, **kwargs):
    result = subprocess.run([str(a) for a in args], cwd=ROOT, capture_output=True, timeout=120, **kwargs)
    if result.returncode:
        raise RuntimeError(result.stderr.decode("utf-8", errors="replace"))
    return result


def mounted(path):
    path = Path(path).resolve()
    return f"/mnt/{path.drive[0].lower()}/{path.as_posix()[3:]}"


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output',type=Path,default=ROOT/'local-results/v0.2/linux-verification.json')
    output=parser.parse_args().output
    output.parent.mkdir(parents=True,exist_ok=True)
    if output.exists():
        raise FileExistsError(output)
    env = os.environ.copy()
    sysroot = command([TOOLS / "rustc.exe", "--print", "sysroot"]).stdout.decode().strip()
    env["CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER"] = str(Path(sysroot) / "lib/rustlib/x86_64-pc-windows-msvc/bin/rust-lld.exe")
    env["CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS"] = "-C linker-flavor=ld.lld -C link-self-contained=yes"
    target = "x86_64-unknown-linux-musl"
    command([TOOLS / "cargo.exe", "build", "--release", "--locked", "--target", target], env=env)
    artifacts = command([TOOLS / "cargo.exe", "test", "--locked", "--target", target, "--no-run", "--message-format=json"], env=env)
    tests = []
    for line in artifacts.stdout.splitlines():
        value = json.loads(line)
        if value.get("reason") == "compiler-artifact" and value.get("profile", {}).get("test") and value.get("executable"):
            result = command(["wsl.exe", "-d", "Ubuntu", "--exec", mounted(value["executable"])])
            text = result.stdout.decode("utf-8", errors="replace")
            assert "test result: ok" in text
            tests.append({"target": value["target"]["name"], "exit_code": result.returncode, "stdout": text})
    binary = ROOT / "target" / target / "release" / "market-replay"
    assert binary.read_bytes()[:4] == b"\x7fELF"
    scenarios = []
    for name, cost in (("kalshi", "4.94"), ("crypto", "100.8")):
        result = command(["wsl.exe", "-d", "Ubuntu", "--exec", mounted(binary), "replay", "--input", mounted(ROOT / "examples/mixed.jsonl"),
                          "--request", mounted(ROOT / "examples" / f"{name}-request.json")])
        report = json.loads(result.stdout)
        assert report["replay"]["gross_notional"] == cost and report["errors"] == 0
        scenarios.append({"name": name, "gross_notional": cost, "exit_code": 0})
    report = {"platform": "Existing Ubuntu WSL; Linux x86_64 musl ELF", "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
              "tests": tests, "scenarios": scenarios, "new_source_calls": 0, "VPS_changes": False}
    with output.open("x", encoding="utf-8") as target_file:
        json.dump(report, target_file, indent=2)
    print(json.dumps({"status": "PASS", "test_targets": [t["target"] for t in tests], "scenarios": scenarios, "report": str(output)}))


if __name__ == "__main__":
    main()
