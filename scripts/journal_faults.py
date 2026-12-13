"""Forced-termination recovery tests. Only new synthetic test directories are used.

No requests are made to exchanges. Child kills use the original Popen handle
after its PID/phase handshake, never a name search or an existing process.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import queue
import sqlite3
import subprocess
import tempfile
import threading

ROOT=Path(__file__).resolve().parents[1]
SUFFIX='.exe' if os.name=='nt' else ''
NORMAL=ROOT/'target/release'/('market-journal'+SUFFIX)
WRITER=ROOT/'target/release/examples'/('journal_fault_writer'+SUFFIX)
SOURCE='fault-fixture'


def call(binary,*args,expected=0):
    child=subprocess.run([str(binary),*map(str,args)],capture_output=True,text=True,timeout=30)
    if child.returncode!=expected:
        raise AssertionError((args,child.returncode,child.stdout,child.stderr))
    return json.loads(child.stdout if expected==0 else child.stderr)


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary',type=Path,default=NORMAL)
    parser.add_argument('--writer',type=Path,default=WRITER)
    parser.add_argument('--output-dir',type=Path,default=ROOT/'local-results/v0.3/fault-harness')
    args=parser.parse_args();out=args.output_dir.resolve()
    allowed=out.is_relative_to((ROOT/'local-results').resolve()) or (out.parent==Path(tempfile.gettempdir()).resolve() and out.name.startswith('market-journal-fault-'))
    if not allowed:raise ValueError('fault output must be a new local-results directory or named system test-temp directory')
    out.mkdir(parents=True,exist_ok=False)
    base=(ROOT/'examples/mixed.jsonl').read_bytes();original_hash=hashlib.sha256(base).hexdigest()
    records=[json.loads(line) for line in base.splitlines()]
    for record in records:record['message']['test_padding']='x'*65536
    fixture=out/'synthetic-fixture.jsonl'
    fixture.write_text(''.join(json.dumps(r,separators=(',',':'))+'\n' for r in records),encoding='utf-8',newline='\n')
    fixture_hash=hashlib.sha256(fixture.read_bytes()).hexdigest()
    cases=[];owned=[]

    def create(name):
        folder=out/name;folder.mkdir();(folder/'FAULT_TEST_ONLY').write_text('MARKET_REPLAY_SYNTHETIC_FAULT_TEST_V1',encoding='utf-8')
        db=folder/'journal.sqlite';call(args.binary,'init','--db',db);return db

    def status(db):return call(args.binary,'status','--db',db,'--source',SOURCE)['result']

    def pause_kill(db,point,ordinal):
        child=subprocess.Popen([str(args.writer),str(db),str(fixture),point,str(ordinal)],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        owned.append(child)
        signals=queue.Queue()
        def receive():signals.put(child.stdout.readline())
        threading.Thread(target=receive,daemon=True).start()
        try:
            text=signals.get(timeout=20)
            if not text:raise RuntimeError(child.stderr.read())
            marker=json.loads(text);assert marker['pid']==child.pid and marker['ordinal']==ordinal and marker['paused']==point
            old=status(db)
            assert call(args.binary,'recover','--db',db,expected=2)['error']=='another writer owns this journal'
            assert status(db)==old
            wal=Path(str(db)+'-wal');wal_bytes=wal.stat().st_size
            child.kill();child.communicate(timeout=10)
            assert child.returncode!=0
            return marker,old,wal_bytes
        finally:
            if child.poll() is None:child.kill();child.communicate(timeout=10)

    def finish(db):
        final=call(args.binary,'import','--db',db,'--source',SOURCE,'--input',fixture,'--page-records','2')['result']
        assert final['complete'] and final['pages']==3 and final['checkpoint_record']==6
        again=call(args.binary,'import','--db',db,'--source',SOURCE,'--input',fixture,'--page-records','2')['result'];assert again==final
        call(args.binary,'verify','--db',db,'--source',SOURCE)
        export=db.parent/'export.jsonl';call(args.binary,'export','--db',db,'--source',SOURCE,'--output',export)
        assert hashlib.sha256(export.read_bytes()).hexdigest()==fixture_hash
        return final

    try:
        baseline_wal=None
        for name,point,ordinal,expected_records in [('after-intent','after_intent',1,2),('uncommitted-write','before_commit',1,2),('ack-lost','after_commit',1,4),('final-ack-lost','after_commit',2,6)]:
            db=create(name);marker,before,wal_bytes=pause_kill(db,point,ordinal)
            observed=status(db);assert observed['checkpoint_record']==expected_records
            verified=call(args.binary,'verify','--db',db,'--source',SOURCE)['result'];assert verified['records']==expected_records and verified['integrity']=='ok'
            recovered=call(args.binary,'recover','--db',db)['result']['changed_to_uncertain']
            if point!='after_commit':
                assert recovered==1 and status(db)['uncertain']==1
                call(args.binary,'import','--db',db,'--source',SOURCE,'--input',fixture,'--page-records','2',expected=2)
                call(args.binary,'export','--db',db,'--source',SOURCE,'--output',db.parent/'blocked.jsonl',expected=2)
                assert not (db.parent/'blocked.jsonl').exists()
                held=call(args.binary,'reconcile-file','--db',db,'--source',SOURCE,'--input',fixture)['result']
                assert held['uncertain']==0
            else:assert recovered==0
            if point=='after_intent':baseline_wal=wal_bytes
            if point=='before_commit':assert baseline_wal is not None and wal_bytes>baseline_wal
            final=finish(db)
            cases.append({'case':name,'killed_pid':marker['pid'],'checkpoint_records_after_kill':expected_records,'wal_bytes_at_kill':wal_bytes,
                          'uncertain_after_recovery':recovered,'final_records':final['checkpoint_record'],'final_pages':final['pages'],'export_sha256':fixture_hash})
        # Simulate SQLITE_FULL with a page quota on a new test DB, never by filling a drive.
        db=create('database-full');pause_kill(db,'after_commit',0)
        failed=subprocess.run([str(args.writer),str(db),str(fixture),'disk_full','1'],capture_output=True,text=True,timeout=30)
        assert failed.returncode==4 and 'full' in json.loads(failed.stdout)['expected_storage_error'].lower(),failed.stderr
        assert status(db)['checkpoint_record']==2
        call(args.binary,'verify','--db',db,'--source',SOURCE)
        call(args.binary,'recover','--db',db)
        call(args.binary,'reconcile-file','--db',db,'--source',SOURCE,'--input',fixture)
        finish(db)
        cases.append({'case':'SQLite page-quota FULL','committed_prefix_preserved':True,'real_drive_filled':False})
        # Truncated inputs cannot replace a completed, fingerprint-bound source.
        broken=out/'truncated.jsonl';broken.write_bytes(fixture.read_bytes()[:-20])
        call(args.binary,'import','--db',db,'--source',SOURCE,'--input',broken,'--page-records','2',expected=1)
        assert status(db)['complete']
        foreign=out/'foreign.sqlite'
        with sqlite3.connect(foreign) as conn:conn.execute('CREATE TABLE preserve(value)');conn.execute('INSERT INTO preserve VALUES(1)')
        foreign_hash=hashlib.sha256(foreign.read_bytes()).hexdigest()
        call(args.binary,'recover','--db',foreign,expected=1)
        assert hashlib.sha256(foreign.read_bytes()).hexdigest()==foreign_hash
        assert hashlib.sha256((ROOT/'examples/mixed.jsonl').read_bytes()).hexdigest()==original_hash
        record={'status':'PASS','cases':cases,'scope':'Process termination and simulated SQLite FULL; not physical power-loss testing',
                'source_calls':0,'automatic_retries':0,'existing_collectors_touched':False,'original_fixture_unchanged':True,
                'truncation_rejected':True,'foreign_database_unchanged':True,'normal_binary_sha256':hashlib.sha256(args.binary.read_bytes()).hexdigest(),
                'fault_writer_sha256':hashlib.sha256(args.writer.read_bytes()).hexdigest()}
        (out/'RESULT.json').write_text(json.dumps(record,indent=2),encoding='utf-8')
        print(json.dumps(record))
    finally:
        for child in owned:
            if child.poll() is None:child.kill();child.communicate(timeout=10)


if __name__=='__main__':main()
