"""Reuse installed Rust+Zig cross tools; verify the lab in existing WSL with native temp data."""
import json
import argparse
import os
from pathlib import Path
import time
from check_journal_linux import ROOT, TOOLS, command, mounted


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output',type=Path,default=ROOT/'local-results/v0.4/linux-check.json')
    output = parser.parse_args().output
    if output.exists():
        raise FileExistsError(output)
    env = os.environ.copy()
    sysroot = command([TOOLS/'rustc.exe','--print','sysroot']).stdout.decode().strip()
    env['CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER'] = str(Path(sysroot)/'lib/rustlib/x86_64-pc-windows-msvc/bin/rust-lld.exe')
    env['CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS'] = '-C linker-flavor=ld.lld -C link-self-contained=yes'
    zig = Path.home()/'AppData/Local/Programs/MarketReplayCrossTools/zig-x86_64-windows-0.17.1/zig.exe'
    if not zig.is_file():
        raise FileNotFoundError('Install the checksum-pinned compiler documented in JOURNAL.md')
    wrappers = ROOT/'local-results/v0.4/cross-tools'
    wrappers.mkdir(parents=True, exist_ok=True)
    for name, mode in [('cc','cc -target x86_64-linux-musl'),('ar','ar')]:
        wrapper = wrappers/f'zig-{name}.cmd'
        text = f'@echo off\n"{zig}" {mode} %*\n'
        if wrapper.exists():
            assert wrapper.read_text() == text
        else:
            wrapper.write_text(text,encoding='utf-8')
    env['CC_x86_64_unknown_linux_musl'] = str(wrappers/'zig-cc.cmd')
    env['AR_x86_64_unknown_linux_musl'] = str(wrappers/'zig-ar.cmd')
    env['CRATE_CC_NO_DEFAULTS'] = '1'
    env['CFLAGS_x86_64_unknown_linux_musl'] = '-O2 -fPIC -ffunction-sections -fdata-sections'
    common = ['--locked','--no-default-features','--target','x86_64-unknown-linux-musl']
    command([TOOLS/'cargo.exe','build','--release',*common,'--features','lab','--bin','market-lab','--bin','market-journal'],env=env)
    artifacts = command([TOOLS/'cargo.exe','test',*common,'--features','lab,fault-injection','--no-run','--message-format=json'],env=env)
    targets = []
    for line in artifacts.stdout.splitlines():
        item = json.loads(line)
        if item.get('reason') == 'compiler-artifact' and item.get('profile',{}).get('test') and item.get('executable'):
            result = command(['wsl.exe','-d','Ubuntu','--exec',mounted(item['executable']),'--test-threads=2'])
            text = result.stdout.decode('utf-8',errors='replace')
            assert 'test result: ok' in text
            targets.append({'target':item['target']['name'],'stdout':text,'exit_code':0})
    path = f'/tmp/market-lab-check-{time.time_ns()}'
    binary = ROOT/'target/x86_64-unknown-linux-musl/release/market-lab'
    journal = binary.with_name('market-journal')
    # Reuse the already verified v0.2 replay binary; do not overwrite the Windows review server.
    replay = ROOT/'target/x86_64-unknown-linux-musl/release/market-replay'
    result = command(['wsl.exe','-d','Ubuntu','--exec','python3',mounted(ROOT/'scripts/lab_check.py'),'--binary',mounted(binary),'--journal',mounted(journal),'--replay',mounted(replay),'--output',path])
    smoke = json.loads(result.stdout)
    report = {'status':'PASS','platform':'Linux x64 musl / existing Ubuntu WSL','tests':targets,'integration':smoke,'native_results':path,'provider_calls':0,'production_changes':False}
    with output.open('x',encoding='utf-8') as target:
        json.dump(report,target,indent=2)
    print(json.dumps({'status':'PASS','platform':report['platform'],'native_results':path}))


if __name__ == '__main__':
    main()
