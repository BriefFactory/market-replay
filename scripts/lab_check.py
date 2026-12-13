"""End-to-end checks using only a synthetic loopback HTTP server. No provider calls."""
import argparse
from collections import Counter
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import threading
import time

ROOT = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    suffix = '.exe' if os.name == 'nt' else ''
    parser.add_argument('--binary', type=Path, default=ROOT / f'target/release/market-lab{suffix}')
    parser.add_argument('--journal', type=Path, default=ROOT / f'target/release/market-journal{suffix}')
    parser.add_argument('--replay', type=Path, default=ROOT / f'target/release/market-replay{suffix}')
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    out = args.output.resolve()
    allowed = out.is_relative_to((ROOT / 'local-results').resolve()) or (str(out.parent) == '/tmp' and out.name.startswith('market-lab-check-'))
    if not allowed:
        raise ValueError('Output must be a new local-results or named /tmp test directory')
    out.mkdir(parents=True, exist_ok=False)
    invocations = []

    def command(binary, *arguments, expected=0):
        began = time.perf_counter()
        result = subprocess.run([str(binary), *map(str, arguments)], capture_output=True, timeout=45)
        assert result.returncode == expected, (result.returncode, result.stderr.decode('utf-8', errors='replace'))
        invocations.append({'binary': binary.name, 'command': str(arguments[0]), 'seconds': time.perf_counter()-began, 'exit_code': result.returncode})
        return json.loads(result.stdout)

    account = command(args.binary, 'account', '--input', ROOT/'examples/account.json', expected=2)['result']
    orders = command(args.binary, 'orders', '--input', ROOT/'examples/orders.json', expected=2)['result']
    assert account['account']['net_including_withdrawals'] == '47'
    assert orders['account']['net_including_withdrawals'] == '62'
    assert orders['accepted_fill_count'] == 3
    (out/'account-result.json').write_text(json.dumps(account, indent=2))
    (out/'orders-result.json').write_text(json.dumps(orders, indent=2))
    tape = (ROOT/'examples/mixed.jsonl').read_bytes()
    lines = tape.splitlines(keepends=True)
    counts = Counter()
    guard = threading.Lock()
    current = 0
    peak = 0
    timestamps = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            nonlocal current, peak
            with guard:
                counts[self.path] += 1
                number = counts[self.path]
                current += 1
                peak = max(peak, current)
                timestamps.append((self.path, time.monotonic()))
            try:
                code, headers = 200, {}
                if self.path == '/first' and number == 1:
                    code, body, headers = 429, b'', {'Retry-After':'1'}
                elif self.path == '/first':
                    body = b''.join(lines[:3])
                elif self.path == '/last':
                    body = b''.join(lines[3:])
                elif self.path.startswith('/snapshot'):
                    if self.path.endswith('slow'):
                        time.sleep(.1)
                    body = b'{"product_id":"BTC-USD","bids":[["99","1"]],"asks":[["100","1"]]}'
                elif self.path == '/oversize':
                    body = b'x'*8192
                elif self.path.startswith('/benchmark/'):
                    index = int(self.path.rsplit('/',1)[1])
                    rows = []
                    for j in range(256):
                        at = index*256+j+1000
                        rows.append(json.dumps({'venue':'coinbase','stream':'bench','instrument':'BTC-USD','received_ts_ms':at,'source_ts_ms':at-1,'message':{'type':'snapshot','product_id':'BTC-USD','bids':[['99','1']],'asks':[['100','1']]}}, separators=(',',':')).encode()+b'\n')
                    body = b''.join(rows)
                    time.sleep(.01)
                else:
                    code, body = 403, b'not authorized'
                self.send_response(code)
                for name, value in headers.items():
                    self.send_header(name, value)
                self.send_header('Content-Length', str(len(body)))
                self.send_header('Connection', 'close')
                self.end_headers()
                try:
                    self.wfile.write(body)
                except (BrokenPipeError, ConnectionResetError):
                    pass
            finally:
                with guard:
                    current -= 1

    server = ThreadingHTTPServer(('127.0.0.1',0), Handler)
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    base = f'http://127.0.0.1:{server.server_port}'

    def collect(name, paths, *, formats=None, workers=2, limit=8192, expected=0):
        manifest = {'source':name,'pages':[{'url':base+p,'format':{'kind':'jsonl'} if formats is None else formats[i]} for i,p in enumerate(paths)],'workers':workers,'queue_capacity':1,'max_response_bytes':limit,'max_attempts':2,'allow_public_https':False}
        path = out/f'{name}-manifest.json'
        path.write_text(json.dumps(manifest))
        db = out/f'{name}.sqlite'
        command(args.journal,'init','--db',db)
        return command(args.binary,'collect','--manifest',path,'--spool',out/name,'--db',db,expected=expected)['result']

    try:
        collected = collect('pipeline',['/first','/last'])
        assert collected['complete'] and collected['journal']['complete']
        assert collected['journal']['checkpoint_record'] == 6
        assert collected['requests_started_this_run'] == 3
        first_times = [t for p,t in timestamps if p == '/first']
        assert first_times[1]-first_times[0] >= .95
        exported = out/'restored.jsonl'
        command(args.journal,'export','--db',out/'pipeline.sqlite','--source','pipeline','--output',exported)
        assert exported.read_bytes() == tape
        before = counts.copy()
        resumed = command(args.binary,'collect','--manifest',out/'pipeline-manifest.json','--spool',out/'pipeline','--db',out/'pipeline.sqlite')['result']
        assert resumed['requests_started_this_run'] == 0 and before == counts
        original = command(args.replay,'batch','--input',ROOT/'examples/mixed.jsonl','--requests',ROOT/'examples/batch-requests.json',expected=2)
        replayed = command(args.replay,'batch','--input',exported,'--requests',ROOT/'examples/batch-requests.json',expected=2)
        assert original == replayed

        # Feed exact replay legs, not rounded VWAP, into a single hypothetical order.
        request = json.loads((ROOT/'examples/crypto-request.json').read_text())
        replay = command(args.replay,'replay','--input',exported,'--request',ROOT/'examples/crypto-request.json')['replay']
        assert replay['status'] == 'complete_visible_depth_scenario'
        events = [{'id':'submit','ts_ms':request['decision_ts_ms'],'event':{'kind':'submit','order_id':'R','instrument':'BTC-USD','side':'buy','quantity':request['quantity'],'limit_price':'1000','fee_budget':'0.1','latency_ms':request['latency_ms']}}]
        for i,leg in enumerate(replay['legs']):
            events.append({'id':f'fill-{i}','ts_ms':replay['execution_ts_ms'],'event':{'kind':'fill','order_id':'R','execution_id':f'replay-leg-{i}','quantity':leg['quantity'],'price':leg['price'],'fee':'0.1' if i==0 else '0','settle_ts_ms':replay['execution_ts_ms']}})
        events.append({'id':'valuation','ts_ms':replay['execution_ts_ms'],'event':{'kind':'value','prices':{'BTC-USD':'100'}}})
        scenario = {'config':{'starting_cash':'5000','deployment_cap':'4500','cash_floor':'500'},'events':events}
        scenario_path = out/'replay-orders.json';scenario_path.write_text(json.dumps(scenario))
        linked = command(args.binary,'orders','--input',scenario_path)['result']
        assert linked['orders'][0]['state'] == 'filled'
        assert linked['account']['settled_cash'] == '4899.1'
        assert linked['account']['net_including_withdrawals'] == '-0.9'
        (out/'replay-orders-result.json').write_text(json.dumps(linked,indent=2))

        formats = [{'kind':'snapshot','venue':'coinbase','stream':'snapshots','instrument':'BTC-USD'}]*2
        snapshot = collect('snapshots',['/snapshot-slow','/snapshot-fast'],formats=formats)
        rows = [json.loads(line) for line in Path(snapshot['output']).read_text().splitlines()]
        assert [r['received_ts_ms'] for r in rows] == sorted(r['received_ts_ms'] for r in rows)
        assert all(r['source_ts_ms'] is None and 'ts_ms' not in r['message'] for r in rows)

        rejected = collect('denied',['/denied'],workers=1,expected=2)
        assert not rejected['complete'] and counts['/denied'] == 1
        capped = collect('oversize',['/oversize'],workers=1,limit=1024,expected=2)
        assert not capped['complete'] and counts['/oversize'] == 1
        again = command(args.binary,'collect','--manifest',out/'oversize-manifest.json','--spool',out/'oversize','--db',out/'oversize.sqlite',expected=2)['result']
        assert again['requests_started_this_run'] == 0 and 'UNKNOWN' in again['failures'][0]['error']
        raw = out/'pipeline/page-000-attempt-1.http'
        raw.write_bytes(raw.read_bytes()+b'x')
        tampered = command(args.binary,'collect','--manifest',out/'pipeline-manifest.json','--spool',out/'pipeline','--db',out/'pipeline.sqlite',expected=2)['result']
        assert not tampered['complete'] and 'hash mismatch' in tampered['failures'][0]['error']
        with guard:
            peak = 0
        start = time.perf_counter()
        benchmark = collect('benchmark',[f'/benchmark/{i}' for i in range(16)],workers=4,limit=65536)
        elapsed = time.perf_counter()-start
        assert benchmark['journal']['checkpoint_record'] == 4096
        assert 1 <= peak <= 4
        report = {'status':'PASS','synthetic_only':True,'provider_calls':0,'live_orders':0,'production_collectors_changed':False,'account_net':'47','account_withdrawal':'50','orders_net':'62','orders_withdrawal':'50','pipeline_exact_export':True,'pipeline_identical_replay':True,'exact_replay_legs_linked_to_order_account':True,'snapshot_receipts_ordered':True,'missing_source_clocks_preserved':True,'cached_resume_source_requests':0,'rate_limit_delay_seconds':first_times[1]-first_times[0],'denial_requests':counts['/denied'],'oversize_requests':counts['/oversize'],'tamper_rejected':True,'benchmark':{'records':4096,'pages':16,'workers':4,'queue_capacity':1,'server_peak_inflight':peak,'elapsed_seconds_including_journal_init':elapsed,'blocked_queue_sends':benchmark['blocked_queue_sends'],'collector':benchmark},'binary_sha256':hashlib.sha256(args.binary.read_bytes()).hexdigest(),'invocations':invocations}
        (out/'RESULT.json').write_text(json.dumps(report,indent=2))
        print(json.dumps({k:report[k] for k in ['status','account_net','orders_net','pipeline_exact_export','provider_calls']}))
    finally:
        server.shutdown();server.server_close();worker.join(timeout=5)


if __name__ == '__main__':
    main()
