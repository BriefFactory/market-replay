use market_replay::flight::{self, Result};
use serde_json::{Value, json};
use std::{env, path::Path, time::Instant};
fn run(a: &[String]) -> Result<Value> {
    match a {
        [cmd,input,out] if cmd=="build"=>flight::build(Path::new(input),Path::new(out)),
        [cmd,db,v,s,m,time] if cmd=="at"=>{
            let db=flight::open(Path::new(db))?;
            let time=time.parse()?;
            Ok(json!({"at_ms":time,"venue":v,"stream":s,"market":m,
                "exchange":flight::at(&db,v,s,m,time,true,false)?,
                "trader":flight::at(&db,v,s,m,time,false,false)?}))
        }
        [cmd,db,v,s,m,times] if cmd=="benchmark"=>{
            let db=flight::open(Path::new(db))?;
            let times:Vec<i64>=times.split(',').map(str::parse).collect::<std::result::Result<_,_>>()?;
            let mut indexed=Vec::new();
            let mut scanned=Vec::new();
            for (i,&t) in times.iter().enumerate(){
                for exchange in [true,false] {
                    let mut outputs=Vec::new();
                    for scan in [i%2==0,i%2!=0] {
                        let start=Instant::now();
                        outputs.push(flight::at(&db,v,s,m,t,exchange,scan)?);
                        let ns=start.elapsed().as_nanos();
                        if scan {scanned.push(ns)}else{indexed.push(ns)}
                    }
                    if outputs[0]!=outputs[1]{return Err("reference scan disagrees".into());}
                }
            }
            let stats=|mut ns:Vec<u128>|{ns.sort();json!({"p50_ns":ns[(ns.len()-1)/2],"p95_ns":ns[(ns.len()*95).div_ceil(100)-1]})};
            Ok(json!({"queries":indexed.len(),"indexed":stats(indexed),"table_scan":stats(scanned)}))
        }
        _=>Err("usage: flight-recorder build INPUT.jsonl NEW.sqlite | at DB VENUE STREAM MARKET TIME_MS | benchmark DB VENUE STREAM MARKET T1,T2,...".into())
    }
}
fn main() {
    match run(&env::args().skip(1).collect::<Vec<_>>()) {
        Ok(v) => println!("{v}"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}
