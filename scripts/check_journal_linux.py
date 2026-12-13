"""Windows-to-Linux journal build and checks, using installed Zig solely for bundled SQLite C.

No changes to WSL packages or collectors. Linux fault databases live in a new
native /tmp test directory; Windows and Linux never share a live database.
"""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import time

ROOT=Path(__file__).resolve().parents[1]
TOOLS=Path.home()/'.cargo/bin'


def command(args,**kwargs):
    result=subprocess.run(list(map(str,args)),cwd=ROOT,capture_output=True,timeout=240,**kwargs)
    if result.returncode:raise RuntimeError(result.stderr.decode('utf-8',errors='replace'))
    return result


def mounted(path):
    path=Path(path).resolve()
    return f'/mnt/{path.drive[0].lower()}/{path.as_posix()[3:]}'


def main():
    result_dir=ROOT/'local-results/v0.3'
    result_dir.mkdir(parents=True,exist_ok=True)
    receipt=result_dir/'linux-journal-check.json'
    if receipt.exists():raise FileExistsError(receipt)
    zig=Path.home()/'AppData/Local/Programs/MarketReplayCrossTools/zig-x86_64-windows-0.17.1/zig.exe'
    if not zig.is_file():raise FileNotFoundError('Install the checksum-pinned cross compiler from JOURNAL.md')
    wrappers=result_dir/'cross-tools';wrappers.mkdir(exist_ok=True)
    for name,mode in [('cc','cc -target x86_64-linux-musl'),('ar','ar')]:
        path=wrappers/f'zig-{name}.cmd';text=f'@echo off\n"{zig}" {mode} %*\n'
        if path.exists():assert path.read_text()==text
        else:path.write_text(text,encoding='utf-8')
    env=os.environ.copy();sysroot=command([TOOLS/'rustc.exe','--print','sysroot']).stdout.decode().strip()
    env['CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER']=str(Path(sysroot)/'lib/rustlib/x86_64-pc-windows-msvc/bin/rust-lld.exe')
    env['CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS']='-C linker-flavor=ld.lld -C link-self-contained=yes'
    env['CC_x86_64_unknown_linux_musl']=str(wrappers/'zig-cc.cmd')
    env['AR_x86_64_unknown_linux_musl']=str(wrappers/'zig-ar.cmd')
    env['CRATE_CC_NO_DEFAULTS']='1'
    env['CFLAGS_x86_64_unknown_linux_musl']='-O2 -fPIC -ffunction-sections -fdata-sections'
    target='x86_64-unknown-linux-musl'
    common=['--locked','--no-default-features','--target',target]
    command([TOOLS/'cargo.exe','build','--release',*common,'--features','journal','--bin','market-journal'],env=env)
    print('Linux journal built',flush=True)
    command([TOOLS/'cargo.exe','build','--release',*common,'--features','fault-injection','--example','journal_fault_writer'],env=env)
    artifacts=command([TOOLS/'cargo.exe','test',*common,'--features','fault-injection','--no-run','--message-format=json'],env=env)
    tests=[]
    for line in artifacts.stdout.splitlines():
        item=json.loads(line)
        if item.get('reason')=='compiler-artifact' and item.get('profile',{}).get('test') and item.get('executable'):
            ran=command(['wsl.exe','-d','Ubuntu','--exec',mounted(item['executable']),'--test-threads=2'])
            text=ran.stdout.decode('utf-8',errors='replace');assert 'test result: ok' in text
            tests.append({'target':item['target']['name'],'stdout':text,'exit_code':0})
    journal=ROOT/'target'/target/'release/market-journal'
    writer=ROOT/'target'/target/'release/examples/journal_fault_writer'
    native_temp=f'/tmp/market-journal-fault-v03-{time.time_ns()}'
    fault=command(['wsl.exe','-d','Ubuntu','--exec','python3',mounted(ROOT/'scripts/journal_faults.py'),
                  '--binary',mounted(journal),'--writer',mounted(writer),'--output-dir',native_temp])
    fault_result=json.loads(fault.stdout)
    record={'status':'PASS','platform':'Linux x86_64 musl / existing Ubuntu WSL','native_test_directory':native_temp,
            'unit_test_targets':tests,'fault_harness':fault_result,'journal_sha256':hashlib.sha256(journal.read_bytes()).hexdigest(),
            'zig_version':'0.17.1','SQLite':'bundled3.54.1','existing_collectors_changed':False,'new_source_calls':0}
    with receipt.open('x',encoding='utf-8') as file:json.dump(record,file,indent=2)
    print(json.dumps({'status':'PASS','unit_targets':[t['target'] for t in tests],'fault_cases':len(fault_result['cases']),'receipt':str(receipt)}))


if __name__=='__main__':main()
