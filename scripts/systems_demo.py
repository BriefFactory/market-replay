"""Reproduce the systems portfolio from synthetic data. Stdlib only. Uses fresh temp trees."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import queue
import shutil
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import threading
import time

ROOT = Path(__file__).resolve().parents[1]
MIB = 1024 * 1024
NOON = 12 * 60 * 60 * 1000


def run(*args, env=None):
    result = subprocess.run(list(map(str, args)), capture_output=True, env=env)
    if result.returncode:
        raise RuntimeError(f"{args[0]} exited {result.returncode}: {result.stderr.decode(errors='replace')}")
    return json.loads(result.stdout)


def event(seq, source, received, *, snapshot, price, gap_delta="1"):
    body = {"market_ticker": "DEMO"}
    if snapshot:
        body.update(yes_dollars_fp=[[price, "1"]], no_dollars_fp=[["0.40", "1"]])
    else:
        body.update(side="yes", price_dollars=price, delta_fp=gap_delta)
    return dict(venue="kalshi", stream="demo", instrument="DEMO", received_ts_ms=received,
                source_ts_ms=source, sequence_policy="contiguous",
                message=dict(type="orderbook_snapshot" if snapshot else "orderbook_delta",
                             sid=1, seq=seq, msg=body))


def independent(rows, cutoff, clock):
    # Small linear reference for this one-market public fixture, independent of Rust and SQL.
    yes, no = {}, {}
    last, valid, current = None, False, None
    for row in rows:
        if row[clock] > cutoff:
            break
        message = row["message"]
        seq, msg = message["seq"], message["msg"]
        if last is not None and seq != last + 1:
            valid = False
        last = seq
        if message["type"] == "orderbook_snapshot":
            yes = {round(float(p)*100): int(q) for p, q in msg["yes_dollars_fp"]}
            no = {round(float(p)*100): int(q) for p, q in msg["no_dollars_fp"]}
            valid = True
        elif valid:
            p = round(float(msg["price_dollars"])*100)
            yes[p] = yes.get(p, 0) + int(msg["delta_fp"])
        def level(book, complement):
            keys = [p for p, q in book.items() if q]
            if not valid or not keys:
                return None
            p = max(keys)
            return [str((100-p if complement else p) / 100).rstrip("0").rstrip("."), str(book[p])]
        current = dict(state="observed" if valid else "unknown_book", receipt_ms=row["received_ts_ms"],
                       exchange_ms=row["source_ts_ms"], bid=level(yes, False), ask=level(no, True))
    return current or {"state": "before_first_record"}


def flight_demo(binary, root, full):
    rows = [event(1, NOON, NOON, snapshot=True, price="0.41"),
            event(2, NOON+1000, NOON+4000, snapshot=False, price="0.44"),
            event(4, NOON+5000, NOON+5500, snapshot=False, price="0.45"),
            event(5, NOON+6000, NOON+6500, snapshot=True, price="0.43")]
    raw, db = root/"demo.jsonl", root/"demo.sqlite"
    raw.write_text("".join(json.dumps(row)+"\n" for row in rows))
    build = run(binary, "build", raw, db)
    assert build["validation_errors"] == 1
    moments = sorted({NOON-1, NOON+2000, *(row[k]+d for row in rows for k in ("source_ts_ms","received_ts_ms") for d in (-1,0,1))})
    timeline = []
    for t in moments:
        r = run(binary, "at", db, "kalshi", "demo", "DEMO", t)
        for key, clock in [("exchange","source_ts_ms"),("trader","received_ts_ms")]:
            assert r[key] == independent(rows, t, clock), (t, key, r)
        if t in (NOON+2000,NOON+4000,NOON+5500,NOON+6500):
            timeline.append(r)
    out = dict(timeline=timeline, independent_answers_checked=len(moments)*2)
    def build_variant(name, rows):
        path=root/f"{name}.jsonl"
        path.write_text("".join(json.dumps(row)+"\n" for row in rows))
        index=root/f"{name}.sqlite"
        run(binary,"build",path,index)
        return index
    missing=build_variant("missing",[event(1,None,NOON,snapshot=True,price="0.41")])
    point=run(binary,"at",missing,"kalshi","demo","DEMO",NOON)
    assert point["exchange"]["state"]=="unknown_exchange_clock" and point["trader"]["bid"]==["0.41","1"]
    other=event(2,NOON+1,NOON+1,snapshot=True,price="0.42")
    other["instrument"]=other["message"]["msg"]["market_ticker"]="OTHER"
    multiplex=build_variant("multiplex",[rows[0],other,rows[2],rows[3]])
    assert run(binary,"at",multiplex,"kalshi","demo","OTHER",NOON+7000)["trader"]["state"]=="unknown_book"
    assert run(binary,"at",multiplex,"kalshi","demo","DEMO",NOON+7000)["trader"]["state"]=="observed"
    if not full:
        return out
    sizes = []
    for n in (100_000, 1_000_000):
        raw, db = root/f"{n}.jsonl", root/f"{n}.sqlite"
        template = b'{"venue":"coinbase","stream":"bench","instrument":"DEMO","received_ts_ms":%d,"source_ts_ms":%d,"message":{"type":"snapshot","product_id":"DEMO","bids":[["1","%d"]],"asks":[["2","1"]]}}\n'
        with raw.open("wb") as f:
            for i in range(n):
                f.write(template % (2*i+1, 2*i, i%7+1))
        # A one-off early receipt lookup on an already ordered capture can stop at its next event.
        start = time.perf_counter()
        with raw.open("rb") as f:
            for line in f:
                record = json.loads(line)
                if record["received_ts_ms"] > 199:
                    break
                once = record["message"]["bids"][0]
        assert once == ["1", "2"]
        prefix_ms = 1000*(time.perf_counter()-start)
        peak = root/"peak.txt"
        command = [binary,"build",raw,db]
        if sys.platform == "linux":
            command = ["/usr/bin/time","-f","%M","-o",peak,*command]
        t0 = time.perf_counter()
        result = run(*command)
        seconds = time.perf_counter()-t0
        result.update(build_s=seconds, one_off_prefix_scan_ms=prefix_ms, input_bytes=raw.stat().st_size,
                      build_peak_rss_kib=int(peak.read_text()) if peak.exists() else None)
        with sqlite3.connect(f"{db.as_uri()}?mode=ro",uri=True) as con:
            seen=0
            for i, row in enumerate(con.execute("SELECT r,s,valid,bp,bq,ap,aq FROM ticks ORDER BY rowid")):
                assert row==(2*i+1,2*i,1,100000000,100000000*(i%7+1),200000000,100000000)
                seen+=1
            assert seen==n
        times = [int((2*n-1)*i/20) for i in range(21)]
        b = run(binary,"benchmark",db,"coinbase","bench","DEMO",",".join(map(str,times)))
        for t in times:
            q=run(binary,"at",db,"coinbase","bench","DEMO",t)
            for k,lag in [("trader",1),("exchange",0)]:
                i=(t-lag)//2
                if i<0:
                    assert q[k]["state"]=="before_first_record"
                else:
                    assert q[k]["bid"]==["1",str(i%7+1)] and q[k]["receipt_ms"]==2*i+1
        result.update(reference_rows=seen, **b)
        sizes.append(result)
        raw.unlink()
        db.unlink()
    out["benchmarks"] = sizes
    return out


def restore_demo(binary,root,rclone):
    src=root/"original"
    src.mkdir()
    (src/"empty").touch()
    (src/"nested").mkdir()
    data=src/"nested"/"quotes.bin"
    with data.open("wb") as f:
        for i in range(24):
            f.write(bytes([i+1])*MIB)
        f.write(b"end")
    mf=root/"manifest.json"
    run(binary,"manifest",src,mf)
    env=os.environ.copy()
    source=str(src)
    if rclone:
        config=root/"rclone.conf"
        config.write_text(f"[fixture]\ntype = alias\nremote = {src}\n")
        env.update(RCLONE_CONFIG=str(config),RCLONE_EXE=str(rclone))
        source="rclone=fixture:"
    out=root/"restore"
    # Kill only this test child after an actual chunk write. Local mode uses a deterministic stop.
    if rclone:
        p=subprocess.Popen([binary,"restore",mf,source,out],env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE)
        try:
            deadline=time.monotonic()+30
            while time.monotonic()<deadline and p.poll() is None:
                part=out/"work"/"1.part"
                if part.exists() and part.stat().st_size>=2*MIB:
                    break
                time.sleep(.003)
            assert p.poll() is None and part.stat().st_size>=2*MIB
            p.kill()
            p.communicate(timeout=10)
        finally:
            if p.poll() is None:
                p.kill()
                p.wait()
        interrupted="process_killed"
    else:
        check=run(binary,"restore",mf,source,out,2)
        assert check["state"]=="checkpoint"
        interrupted="two_chunk_checkpoint"
    resumed=run(binary,"restore",mf,source,out,env=env)
    assert resumed["state"]=="verified" and resumed["reused_bytes"]>=2*MIB
    run(binary,"verify",mf,out/"data")
    damaged=out/"data"/"nested"/"quotes.bin"
    with damaged.open("r+b") as f:
        f.seek(6*MIB+11)
        f.write(b"x")
    bad=subprocess.run([binary,"verify",mf,out/"data"],capture_output=True)
    assert bad.returncode and b"quotes.bin" in bad.stderr
    malicious=json.loads(mf.read_text())
    malicious["files"][0]["path"]="../escape"
    unsafe=root/"unsafe.json"
    unsafe.write_text(json.dumps(malicious))
    denied=subprocess.run([binary,"restore",unsafe,source,root/"unsafe-out"],capture_output=True,env=env)
    assert denied.returncode and not (root/"unsafe-out").exists()
    fresh=root/"recovered"
    recovery=run(binary,"recover",mf,source,out/"data",fresh,env=env)
    assert recovery["source_bytes"]==MIB and recovery["fetched_chunks"]==1
    assert run(binary,"verify",mf,fresh/"data")["files"]==2
    assert hashlib.sha256(data.read_bytes()).digest()==hashlib.sha256((fresh/"data"/"nested"/"quotes.bin").read_bytes()).digest()
    return dict(transport="real rclone local alias" if rclone else "local filesystem",
                interrupted=interrupted, file_bytes=data.stat().st_size, resumed=resumed, one_corrupt_chunk=recovery)


def workload(directory, kind):
    root=Path(directory)
    ready=root/"stages"
    pid=os.getpid()
    birth=int(Path("/proc/self/stat").read_text().rsplit(") ",1)[1].split()[19])
    q=queue.Queue(maxsize=8)
    state=dict(pid=pid,start_ticks=birth,produced=0,consumed=0,sink_ns=0,consumer_ns=0)
    guard=threading.Lock()
    def publish():
        tmp=root/"stages.new"
        tmp.write_text(json.dumps(state))
        tmp.replace(ready)
    publish()
    # Both runs use the same startup rendezvous and file work.
    while not (root/"go").exists():
        time.sleep(.001)
    def produce():
        for i in range(120):
            q.put(i)
            with guard:
                state["produced"]+=1
    start=time.perf_counter()
    producer=threading.Thread(target=produce)
    producer.start()
    with (root/"writes.bin").open("wb",buffering=0) as f:
        for _ in range(120):
            q.get()
            t=time.perf_counter_ns()
            if kind=="consumer":
                time.sleep(.005)
            consumer=time.perf_counter_ns()-t
            t=time.perf_counter_ns()
            # Exercise synchronous writes for a fixed interval in the storage case.
            # Sample on a disk-backed filesystem. Each write goes to a new block.
            while True:
                f.write(b"x"*4096)
                if kind!="storage":
                    break
                os.fdatasync(f.fileno())
                if time.perf_counter_ns()-t>=5_000_000:
                    break
            sink=time.perf_counter_ns()-t
            with guard:
                state["sink_ns"]+=sink
                state["consumer_ns"]+=consumer
                state["consumed"]+=1
                publish()
    producer.join()
    print(json.dumps({"wall_s":time.perf_counter()-start}))


def profile_demo(binary,root):
    results={}
    for mode in ("storage","consumer"):
        baseline, observed, profiles=[],[],[]
        for i, enabled in enumerate((False,True,True,False,False,True)):
            work=root/f"{mode}-{i}"
            work.mkdir()
            with subprocess.Popen([sys.executable,__file__,"--workload",work,mode],stdout=subprocess.PIPE) as child:
                deadline=time.monotonic()+10
                while not (work/"stages").exists():
                    if time.monotonic()>deadline or child.poll() is not None:
                        raise RuntimeError("workload failed to start")
                    time.sleep(.002)
                proc=None
                try:
                    if enabled:
                        proc=subprocess.Popen([binary,str(child.pid),"10","50",work/"stages"],stdout=subprocess.PIPE)
                        time.sleep(.03)
                    (work/"go").touch()
                    if proc:
                        stdout,_=proc.communicate(timeout=10)
                        assert proc.returncode==0
                        profile=json.loads(stdout)
                        assert profile["dominant_measured_stage"]==mode+"_stage" and profile["samples"]==50, (mode,profile)
                        profiles.append(profile)
                    output,_=child.communicate(timeout=10)
                    assert child.returncode==0
                    (observed if enabled else baseline).append(json.loads(output)["wall_s"])
                finally:
                    if proc and proc.poll() is None:
                        proc.kill()
                        proc.wait()
                    if child.poll() is None:
                        child.kill()
        results[mode]=dict(baseline_s=baseline,profiled_s=observed,median_wall_change_percent=100*(statistics.median(observed)/statistics.median(baseline)-1),samples=profiles)
    return results


def main():
    if sys.argv[1:2]==["--workload"]:
        workload(*sys.argv[2:])
        return
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir",type=Path)
    parser.add_argument("--full",action="store_true",help="also benchmark 100k and 1M messages")
    parser.add_argument("--rclone",type=Path,help="exercise real range reads on an isolated local alias")
    parser.add_argument("--output",type=Path,help="new JSON receipt file")
    parser.add_argument("--html",type=Path,help="new interactive HTML replay of the verified example")
    args=parser.parse_args()
    bins=args.bin_dir or ROOT/"target"/"release"
    if not args.bin_dir:
        cargo=shutil.which("cargo") or str(Path.home()/".cargo/bin"/("cargo.exe" if os.name=="nt" else "cargo"))
        subprocess.run([cargo,"build","--locked","--release","--no-default-features","--features","journal","--bin","flight-recorder","--bin","restore-verify","--bin","collector-profiler"],cwd=ROOT,check=True)
    suffix=".exe" if os.name=="nt" else ""
    with tempfile.TemporaryDirectory(prefix="market-systems-") as d:
        root=Path(d)
        result={"flight":flight_demo(bins/("flight-recorder"+suffix),root,args.full),
                "restore":restore_demo(bins/("restore-verify"+suffix),root,args.rclone)}
        if sys.platform=="linux":
            with tempfile.TemporaryDirectory(prefix="market-profiler-", dir="/var/tmp") as disk:
                result["profiler"]=profile_demo(bins/"collector-profiler",Path(disk))
        result["platform"]=sys.platform
    text=json.dumps(result,indent=2)
    if args.output:
        with args.output.open("x") as f:
            f.write(text+"\n")
    if args.html:
        template=(ROOT/"web"/"flight.html").read_text(encoding="utf-8")
        frames=json.dumps(result["flight"]["timeline"]).replace("<","\\u003c")
        with args.html.open("x",encoding="utf-8") as f:
            f.write(template.replace("__FRAMES__",frames))
    print("Recorded best bid     Exchange     Trader")
    for row in result["flight"]["timeline"]:
        clock = time.strftime("%H:%M:%S", time.gmtime(row["at_ms"]/1000))
        def quote(book):
            return book["bid"][0] if book["bid"] else book["state"]
        print(f'{clock}.{row["at_ms"]%1000:03}          {quote(row["exchange"]):12} {quote(row["trader"])}')
    print("Restored and SHA-256 verified. Bytes fetched for one damaged chunk:",
          result["restore"]["one_corrupt_chunk"]["source_bytes"])
    for b in result["flight"].get("benchmarks",[]):
        print(f'{b["events"]:,} events: indexed median {b["indexed"]["p50_ns"]/1e6:.3f} ms; scan {b["table_scan"]["p50_ns"]/1e6:.3f} ms')
    for case,v in result.get("profiler",{}).items():
        print(f'{case}: {len(v["samples"])} runs identified {v["samples"][0]["dominant_measured_stage"]}')
    if args.output:
        print("Full measurements:",args.output)


if __name__=="__main__":
    main()
