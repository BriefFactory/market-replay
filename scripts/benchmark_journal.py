"""Measure normal journal imports; synthetic input only, fresh databases, no source calls."""
import hashlib
import json
import statistics
import subprocess
from pathlib import Path

from benchmark import ROOT, measure


def main():
    output = ROOT / 'local-results/v0.3/benchmark'
    output.mkdir(exist_ok=False)
    binary = ROOT / 'target/release/market-journal.exe'
    source = ROOT / 'local-results/synthetic-100000.jsonl'
    expected = hashlib.sha256(source.read_bytes()).hexdigest()
    runs = []
    version = json.loads(subprocess.check_output([str(binary), '--version']))
    assert version['fault_injection'] is False
    for index in range(3):
        db = output / f'run-{index}.sqlite'
        measure([str(binary), 'init', '--db', str(db)])
        command = [str(binary), 'import', '--db', str(db), '--source', 'synthetic-benchmark',
                   '--input', str(source), '--page-records', '256']
        result = measure(command)
        status = result.pop('output')['result']
        assert status['complete'] and status['checkpoint_record'] == 100000
        assert status['source_sha256'] == expected
        again = measure(command)
        assert again['output']['result'] == status
        export = output / f'run-{index}.jsonl'
        measure([str(binary), 'export', '--db', str(db), '--source', 'synthetic-benchmark', '--output', str(export)])
        assert hashlib.sha256(export.read_bytes()).hexdigest() == expected
        runs.append({**result, 'pages': status['pages'], 'database_bytes': db.stat().st_size,
                     'duplicate_import_seconds': again['seconds'], 'export_sha256': expected})
    assert hashlib.sha256(source.read_bytes()).hexdigest() == expected
    report = {'status': 'PASS', 'records': 100000, 'input_bytes': source.stat().st_size,
              'normal_binary_sha256': hashlib.sha256(binary.read_bytes()).hexdigest(),
              'median_seconds': statistics.median(r['seconds'] for r in runs),
              'peak_working_set_bytes': max(r['peak_working_set_bytes'] for r in runs), 'runs': runs,
              'scope': 'Startup, full validator preflight, durable intents and commits, final stored hash; synthetic one-book tape',
              'memory_scope': 'Native process peak working set; excludes OS cache and other processes',
              'market_source_calls': 0, 'existing_collectors_changed': False}
    (output / 'RESULT.json').write_text(json.dumps(report, indent=2), encoding='utf-8')
    print(json.dumps(report))


if __name__ == '__main__':
    main()
