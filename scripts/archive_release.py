"""Archive a published Market Systems release on a second volume, then restore from that copy."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def rust(binary, *args):
    p = subprocess.run([str(binary), *map(str, args)], capture_output=True, text=True)
    if p.returncode:
        raise RuntimeError(p.stderr.strip() or f"restore-verify exited {p.returncode}")
    return json.loads(p.stdout)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path, help="release manifest containing archive names and SHA-256 hashes")
    parser.add_argument("cold_root", type=Path)
    parser.add_argument("receipt", type=Path, help="new evidence file on a different volume from cold_root")
    parser.add_argument("--binary", type=Path, required=True)
    args = parser.parse_args()
    manifest = args.manifest.resolve(strict=True)
    receipt = args.receipt.resolve()
    if receipt.exists():
        raise FileExistsError(receipt)
    cold = args.cold_root.resolve()
    cold.mkdir(parents=True, exist_ok=True)
    receipt.parent.mkdir(parents=True, exist_ok=True)
    if cold.stat().st_dev in (manifest.stat().st_dev, receipt.parent.stat().st_dev):
        raise ValueError("use separate source/verification and archive volumes")
    raw = manifest.read_bytes()
    release_id = hashlib.sha256(raw).hexdigest()
    entries = json.loads(raw)
    if not isinstance(entries, list) or not entries:
        raise ValueError("empty or incompatible release manifest")
    expected = {manifest.name: release_id}
    names = {manifest.name.casefold()}
    for item in entries:
        name, sha = item["archive"], item["sha256"]
        if (not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*\.(zip|tar\.gz)", name)
                or name.casefold() in names or not re.fullmatch(r"[a-f0-9]{64}", sha)):
            raise ValueError("invalid or duplicate package entry")
        names.add(name.casefold())
        expected[name] = sha
    with tempfile.TemporaryDirectory(prefix="release-proof-", dir=receipt.parent) as temp:
        work = Path(temp)
        inputs = work / "inputs"
        inputs.mkdir()
        (inputs / manifest.name).write_bytes(raw)
        for name in sorted(expected.keys() - {manifest.name}):
            shutil.copyfile(manifest.parent / name, inputs / name)
            if digest(inputs / name) != expected[name]:
                raise ValueError(f"published package hash differs: {name}")
        chunks = work / "chunks.json"
        rust(args.binary, "manifest", inputs, chunks)
        target = cold / release_id
        archived = rust(args.binary, "restore", chunks, inputs, target)
        restored = rust(args.binary, "restore", chunks, target / "data", work / "readback")
        readback = work / "readback" / "data"
        verified = rust(args.binary, "verify", chunks, readback)
        for name, sha in expected.items():
            if digest(readback / name) != sha:
                raise ValueError(f"independent release hash differs: {name}")
        # Keep the recovery metadata beside the published backup for standalone recovery.
        saved = target / "release-chunks.json"
        try:
            with saved.open("xb") as f:
                f.write(chunks.read_bytes())
        except FileExistsError:
            pass
        chunk_hash = digest(chunks)
        if digest(saved) != chunk_hash:
            raise ValueError("archived recovery manifest differs")
        proof = dict(state="verified", release_manifest=str(manifest), release_sha256=release_id,
                     binary_sha256=digest(args.binary), archive=str(target),
                     chunks_sha256=chunk_hash, packages=len(entries), archive_copy=archived,
                     restored_from_archive=restored, verified=verified, sha256=expected,
                     transport="local filesystem, separate volumes")
        with receipt.open("x", encoding="utf-8") as f:
            json.dump(proof, f, indent=2)
            f.write("\n")
        print(json.dumps({k:proof[k] for k in ("state","packages","archive","restored_from_archive")}))


if __name__ == "__main__":
    main()
