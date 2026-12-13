"""Synthetic exact-account benchmark. No strategy returns, providers or live accounts."""
import hashlib
import argparse
import json
from pathlib import Path
import statistics
from benchmark import ROOT, measure


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output',type=Path,default=ROOT/'local-results/v0.4/account-benchmark')
    output=parser.parse_args().output
    output.mkdir(parents=True,exist_ok=False)
    events=[]
    for i in range(2000):
        ts=1704067200000+i*10
        events.append({'id':f'b{i}','ts_ms':ts,'event':{'kind':'buy','instrument':'SYNTHETIC','quantity':'1','price':'100','fee':'0.01'}})
        events.append({'id':f's{i}','ts_ms':ts+1,'event':{'kind':'sell','instrument':'SYNTHETIC','quantity':'1','price':'100.1','fee':'0.01','settle_ts_ms':ts+1}})
        if (i+1) in (625,1250,1875):
            events.append({'id':f'w{i}','ts_ms':ts+2,'event':{'kind':'withdraw','amount':'50'}})
    scenario={'config':{'starting_cash':'5000','deployment_cap':'4500','cash_floor':'500'},'events':events}
    path=output/'synthetic.json'
    path.write_text(json.dumps(scenario))
    binary=ROOT/'target/release/market-lab.exe'
    runs=[]
    for _ in range(3):
        result=measure([str(binary),'account','--input',str(path)])
        report=result.pop('output')['result'];account=report['account']
        assert all(e['accepted'] for e in report['events'])
        assert account['net_including_withdrawals']=='160' and account['withdrawals']=='150'
        assert account['ending_equity']=='5010' and account['payout_count']==3
        runs.append(result)
    report={'status':'PASS','synthetic_only':True,'events':len(events),'round_trips':2000,'fee_included_net':'160','withdrawals':'150','ending_equity':'5010','payout_count':3,'paying_month_count':1,'median_seconds':statistics.median(r['seconds'] for r in runs),'peak_native_working_set_bytes':max(r['peak_working_set_bytes'] for r in runs),'runs':runs,'memory_scope':'market-lab native process only; not OS cache or other processes','binary_sha256':hashlib.sha256(binary.read_bytes()).hexdigest(),'new_source_calls':0}
    (output/'RESULT.json').write_text(json.dumps(report,indent=2))
    print(json.dumps(report))


if __name__=='__main__':
    main()
