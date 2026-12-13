"""Restore and verify one materialized backup against an independently pinned keeper."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
from archive_release import rust

def digest(path):
    with path.open('rb') as f:return hashlib.file_digest(f,'sha256').hexdigest()

def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('trusted',type=Path)
    p.add_argument('downloaded',type=Path)
    p.add_argument('output',type=Path)
    p.add_argument('--sha256',required=True)
    binary_name = 'restore-verify.exe' if os.name == 'nt' else 'restore-verify'
    p.add_argument('--binary',type=Path,default=Path(__file__).resolve().parents[1]/'target/release'/binary_name)
    a=p.parse_args()
    if digest(a.trusted) != a.sha256 or digest(a.downloaded) != a.sha256:
        raise ValueError('KEEPER_OR_DOWNLOADED_HASH_MISMATCH')
    a.output.mkdir(exist_ok=False)
    trusted=a.output/'trusted';source=a.output/'downloaded'
    trusted.mkdir();source.mkdir()
    # One filename binds both immutable copies to the same Rust manifest entry.
    shutil.copyfile(a.trusted,trusted/'backup.bin')
    shutil.copyfile(a.downloaded,source/'backup.bin')
    manifest=a.output/'chunks.json'
    created=rust(a.binary,'manifest',trusted,manifest)
    restored=rust(a.binary,'restore',manifest,source,a.output/'restored')
    verified=rust(a.binary,'verify',manifest,a.output/'restored/data')
    if digest(a.output/'restored/data/backup.bin') != a.sha256:
        raise ValueError('RESTORED_HASH_MISMATCH')
    if digest(a.trusted) != a.sha256 or digest(a.downloaded) != a.sha256:
        raise ValueError('ORIGINAL_HASH_CHANGED')
    result=dict(status='MATERIALIZED_BACKUP_RESTORE_VERIFIED',trusted=str(a.trusted),downloaded=str(a.downloaded),sha256=a.sha256,bytes=a.downloaded.stat().st_size,binary_sha256=digest(a.binary),manifest=created,restore=restored,verify=verified,transport='Materialized file to Rust local restore; acquisition transport must be recorded separately',originals_unchanged=True)
    with (a.output/'RESULT.json').open('x') as f:json.dump(result,f,indent=2)
    print(json.dumps(result))

if __name__=='__main__':main()
