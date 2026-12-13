"""Compare one-pass batch against identical independent CLI replays. Synthetic only."""
import argparse
import hashlib
import json
from pathlib import Path
import statistics

from benchmark import measure
from research_bridge import BINARY,ROOT


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--input',type=Path,default=ROOT/'local-results/synthetic-400000.jsonl')
    parser.add_argument('--output-dir',type=Path,default=ROOT/'local-results/v0.2/batch-benchmark')
    parser.add_argument('--repeats',type=int,default=3)
    args=parser.parse_args()
    if not 1<=args.repeats<=5:raise ValueError('repeats must be1..5')
    args.output_dir.mkdir(parents=True,exist_ok=False)
    requests=[{'venue':'coinbase','stream':'benchmark','instrument':'BTC-USD','action':'buy','quantity':quantity,
               'decision_ts_ms':decision,'latency_ms':delay,'max_age_ms':500}
               for decision in (1100,50000) for quantity in ('0.25','1') for delay in (0,5,25,100)]
    batch_path=args.output_dir/'requests.json'
    batch_path.write_text(json.dumps(requests),encoding='utf-8')
    paths=[]
    for i,request in enumerate(requests):
        path=args.output_dir/f'request-{i:02}.json';path.write_text(json.dumps(request),encoding='utf-8');paths.append(path)
    batch_command=[str(BINARY),'batch','--input',str(args.input),'--requests',str(batch_path)]
    batches=[measure(batch_command) for _ in range(args.repeats)]
    references=[]
    for repeat in range(args.repeats):
        runs=[measure([str(BINARY),'replay','--input',str(args.input),'--request',str(path)]) for path in paths]
        reference=[r['output']['replay'] for r in runs]
        for batch in batches:
            actual=batch['output']
            assert actual['validation']['errors']==0 and actual['input_passes']==1
            assert [r['result'] for r in actual['scenarios']]==reference
            assert all(r['output']['input_sha256']==actual['validation']['input_sha256'] for r in runs)
        row={'serial_seconds':sum(r['seconds'] for r in runs),'peak_single_process_bytes':max(r['peak_working_set_bytes'] or 0 for r in runs)}
        references.append(row);print(json.dumps({'repeat':repeat+1,**row}),flush=True)
    batch_seconds=statistics.median(r['seconds'] for r in batches)
    serial_seconds=statistics.median(r['serial_seconds'] for r in references)
    record={'scope':'One-pass batch vs same binary serial replay; fixed synthetic one-book tape; startup included',
        'binary_sha256':hashlib.sha256(BINARY.read_bytes()).hexdigest(),'input_sha256':batches[0]['output']['validation']['input_sha256'],
        'records':batches[0]['output']['validation']['records'],'scenario_count':len(requests),'repeats':args.repeats,'all_results_identical':True,
        'batch_median_seconds':batch_seconds,'serial_median_seconds':serial_seconds,'speedup':serial_seconds/batch_seconds,
        'batch_peak_process_bytes':max(r['peak_working_set_bytes'] or 0 for r in batches),
        'batch_runs':[{k:v for k,v in r.items() if k!='output'} for r in batches],'serial_runs':references,
        'financial_result':False,'market_source_calls':0}
    with (args.output_dir/'RESULT.json').open('x',encoding='utf-8') as f:json.dump(record,f,indent=2)
    print(json.dumps(record))


if __name__=='__main__':main()
