'use strict';
const $ = id => document.getElementById(id);
let report = null;
let reportText = '';
let selected = 0;
let running = false;
let draftRevision = 0;
let fileRevision = 0;
let tapeText = '';
const decimal = value => value == null ? '—' : String(value);

function error(message) { $('error').textContent = message; $('error').hidden = false; }
function clearError() { $('error').textContent = ''; $('error').hidden = true; }
function invalidate() {
  draftRevision += 1;
  report = null; reportText = ''; $('download').disabled = true;
  $('rows').replaceChildren(); $('empty').hidden = false;
  ['records','scenarios','complete','other'].forEach(x => $(`metric-${x}`).textContent = '—');
  $('chart').replaceChildren(); $('inspect').replaceChildren(); $('legs').replaceChildren();
  $('raw').textContent = 'Inputs changed. Run the batch to create a new report.';
  $('selected-label').textContent = '—';
  $('quality').className = 'quality';
  $('quality').textContent = 'Source availability, fees and actual fills are not certified by this tool.';
  $('message').textContent = 'Inputs changed. Results will be calculated from the next frozen request.';
}

function readRequests() {
  const requests = JSON.parse($('requests').value);
  if (!Array.isArray(requests) || !requests.length || requests.length > 32) throw new Error('Use between 1 and 32 scenarios.');
  for (const request of requests) {
    for (const field of ['decision_ts_ms','latency_ms','max_age_ms']) {
      if (!Number.isSafeInteger(request[field]) || request[field] < 0) throw new Error(`${field} must be a nonnegative safe integer.`);
    }
    if (typeof request.quantity !== 'string') throw new Error('Quantities must be exact decimal strings, such as "0.25".');
  }
  return requests;
}

async function run() {
  if (running) return;
  clearError();
  let body;
  try {
    body = JSON.stringify({tape:tapeText,requests:readRequests()});
    if (new TextEncoder().encode(body).length > 8 * 1024 * 1024) throw new Error('The browser payload exceeds 8 MiB. Use the streaming CLI for larger recordings.');
  } catch (e) { invalidate(); error(e.message); return; }
  running = true; $('run').disabled = true; $('load-demo').disabled = true; $('add-scenario').disabled = true;
  const frozenRevision = draftRevision;
  $('message').textContent = 'Running the frozen scenario batch locally…';
  const start = performance.now();
  try {
    const response = await fetch('/api/batch',{method:'POST',headers:{'Content-Type':'application/json'},body});
    const text = await response.text();
    if (draftRevision !== frozenRevision) { $('message').textContent = 'Inputs changed during the calculation. Run again to create a report for the current inputs.'; return; }
    const data = JSON.parse(text);
    if (!response.ok) throw new Error(data.error || `Request rejected (${response.status}).`);
    report = data; reportText = text; selected = 0;
    render();
    $('message').textContent = `Checked ${data.validation.records.toLocaleString()} records in one input pass. Local request completed in ${(performance.now()-start).toFixed(0)} ms. No fees or profits calculated.`;
  } catch (e) { invalidate(); error(e.message); }
  finally { running = false; $('run').disabled = false; $('load-demo').disabled = false; $('add-scenario').disabled = false; }
}

function status(result) {
  if (result.status === 'complete_visible_depth_scenario') return ['Complete depth','complete'];
  if (result.status === 'partial_visible_depth_scenario') return ['Partial depth','partial'];
  if (result.status === 'empty_visible_depth') return ['Empty depth','partial'];
  return ['Unknown','unknown'];
}

function cell(row,text,className='') {
  const td = document.createElement('td'); td.textContent = text; td.className = className; row.append(td); return td;
}

function render() {
  const rows = $('rows'); rows.replaceChildren();
  const complete = report.scenarios.filter(s => s.result.status === 'complete_visible_depth_scenario').length;
  $('metric-records').textContent = report.validation.records.toLocaleString();
  $('metric-scenarios').textContent = report.scenarios.length;
  $('metric-complete').textContent = complete;
  $('metric-other').textContent = report.scenarios.length - complete;
  $('empty').hidden = true; $('download').disabled = false;
  $('quality').className = `quality${report.validation.errors ? ' has-errors' : ''}`;
  $('quality').textContent = `${report.validation.errors} validation errors · ${report.validation.warnings} warnings. ${report.validation.errors ? 'Input has errors; inspect the report before using any result.' : 'Zero errors is not capture or trading clearance.'}`;
  report.scenarios.forEach((scenario,i) => {
    const r = scenario.result, request = r.request;
    const row = document.createElement('tr'); row.dataset.index = i; row.classList.toggle('selected',i === selected);
    const first = cell(row,''); const button = document.createElement('button');
    button.className = 'scenario-select'; button.textContent = `#${i+1}`; button.setAttribute('aria-label',`Inspect scenario ${i+1}`); button.setAttribute('aria-pressed',String(i === selected)); first.append(button);
    const market = cell(row,request.instrument,'market-cell'); const small = document.createElement('small'); small.textContent = `${request.venue} · ${request.action.replaceAll('_',' ')}`; market.append(small);
    cell(row,request.quantity); cell(row,`${request.latency_ms} ms`); cell(row,decimal(r.vwap?.decimal_floor_8dp)); cell(row,decimal(r.filled));
    const resultCell = cell(row,''); const badge = document.createElement('span'); const [label,kind] = status(r); badge.className = `pill ${kind}`; badge.textContent = label; resultCell.append(badge);
    row.addEventListener('click',() => {selected = i; render();}); rows.append(row);
  });
  $('raw').textContent = reportText;
  inspect(); drawChart();
}

function inspect() {
  const r = report.scenarios[selected].result;
  $('selected-label').textContent = `#${selected+1}`;
  $('quantity').value = r.request.quantity; $('delay').value = r.request.latency_ms;
  const pairs = [['Gross notional',decimal(r.gross_notional)],['Filled / requested',`${decimal(r.filled)} / ${r.request.quantity}`],['Unfilled',decimal(r.unfilled)],['Fees','Unknown'],['Net profit','Not calculated'],['Execution time',`${r.execution_ts_ms} ms`]];
  if (r.reason) pairs.push(['Unavailable because',r.reason.replaceAll('_',' ')]);
  const list = $('inspect'); list.replaceChildren();
  for (const [name,value] of pairs) { const dt=document.createElement('dt'),dd=document.createElement('dd'); dt.textContent=name;dd.textContent=value;list.append(dt,dd); }
  const legs = $('legs'); legs.replaceChildren();
  const title = document.createElement('strong'); title.textContent = 'Visible depth consumed'; legs.append(title);
  if (!r.legs?.length) { legs.append(document.createTextNode('No calculable depth projection.')); return; }
  for (const leg of r.legs.slice(0,12)) {const line=document.createElement('div');line.textContent=`${leg.quantity} units × $${leg.price}`;legs.append(line);}
  if (r.legs.length>12) {const line=document.createElement('div');line.textContent=`${r.legs.length-12} further levels in exported report.`;legs.append(line);}
}

function drawChart() {
  const selectedRequest=report.scenarios[selected].result.request;
  const fields=['venue','stream','instrument','action','quantity','decision_ts_ms','max_age_ms'];
  const points=report.scenarios.map(s=>s.result).filter(r=>fields.every(k=>r.request[k]===selectedRequest[k]) && r.status==='complete_visible_depth_scenario' && r.vwap)
    .map(r=>({x:r.request.latency_ms,y:Number(r.vwap.decimal_floor_8dp)})).filter(p=>Number.isFinite(p.y)).sort((a,b)=>a.x-b.x);
  const container=$('chart');container.replaceChildren();
  if (!points.length) {const p=document.createElement('p');p.className='empty';p.textContent='No complete, comparable depth scenarios to plot.';container.append(p);return;}
  const ns='http://www.w3.org/2000/svg';
  const make=(tag,attrs,text)=>{const el=document.createElementNS(ns,tag);Object.entries(attrs).forEach(([k,v])=>el.setAttribute(k,String(v)));if(text!==undefined)el.textContent=text;return el;};
  const svg=make('svg',{viewBox:'0 0 440 210',role:'img','aria-label':`Delay versus average price for ${selectedRequest.instrument}, quantity ${selectedRequest.quantity}`});
  const min=Math.min(...points.map(p=>p.y)),max=Math.max(...points.map(p=>p.y));
  const pad=Math.max((max-min)*.35,Math.abs(min)*.0001,.000001);const low=min-pad,high=max+pad,maxX=Math.max(...points.map(p=>p.x),1);
  const x=v=>78+v/maxX*330,y=v=>158-(v-low)/(high-low)*128;
  for(let i=0;i<3;i++){const value=low+(high-low)*i/2,py=y(value);svg.append(make('line',{x1:78,x2:412,y1:py,y2:py,stroke:'#e5e9e8'}));svg.append(make('text',{x:68,y:py+3,'text-anchor':'end',fill:'#6c7980','font-size':10},value.toFixed(Math.abs(value)<1?4:2)));}
  svg.append(make('polyline',{points:points.map(p=>`${x(p.x)},${y(p.y)}`).join(' '),fill:'none',stroke:'#315e79','stroke-width':2}));
  for(const p of points){const dot=make('circle',{cx:x(p.x),cy:y(p.y),r:4,fill:'#315e79'});dot.append(make('title',{},`${p.x} ms: $${p.y}`));svg.append(dot);}
  svg.append(make('text',{x:78,y:183,fill:'#6c7980','font-size':10},'0 ms'));svg.append(make('text',{x:412,y:183,'text-anchor':'end',fill:'#6c7980','font-size':10},`${maxX} ms`));
  svg.append(make('text',{x:78,y:15,fill:'#6c7980','font-size':10},'Average price · USD per unit'));container.append(svg);
}

async function loadDemo() {
  const revision = ++fileRevision;
  clearError();
  try { const response=await fetch('/api/demo');if(!response.ok)throw new Error('Cannot load the local demo.');const data=await response.json();
    if(revision!==fileRevision)return;
    tapeText=data.tape;$('tape').value=tapeText;$('requests').value=JSON.stringify(data.requests,null,2);$('data-kind').textContent='Synthetic';$('file-name').textContent='Embedded mixed-market demo';$('recording-file').value='';invalidate();await run();
  } catch(e){error(e.message);}
}

$('run').addEventListener('click',run);$('load-demo').addEventListener('click',loadDemo);
$('tape').addEventListener('input',()=>{++fileRevision;tapeText=$('tape').value;$('data-kind').textContent='Edited';invalidate();});$('requests').addEventListener('input',invalidate);
$('recording-file').addEventListener('change',async event=>{
  clearError();const revision=++fileRevision;const file=event.target.files[0];if(!file)return;
  if(file.size>4*1024*1024){error('Browser recordings are limited to 4 MiB. Use the streaming CLI for larger files.');event.target.value='';return;}
  try{const text=new TextDecoder('utf-8',{fatal:true,ignoreBOM:true}).decode(await file.arrayBuffer());if(revision!==fileRevision)return;
    // Preserve original UTF-8/CRLF bytes for hashing; textarea.value can normalize line endings.
    tapeText=text;$('tape').value=text;$('file-name').textContent=file.name;$('data-kind').textContent='User file';invalidate();}catch(e){if(revision===fileRevision)error(e.message);}
});
$('add-scenario').addEventListener('click',()=>{clearError();try{const requests=readRequests();if(requests.length>=32)throw new Error('The local API supports at most 32 scenarios.');const base=report?.scenarios[selected].result.request || requests[0];
  const delay=Number($('delay').value);if(!Number.isSafeInteger(delay)||delay<0)throw new Error('Delay must be a nonnegative integer.');const quantity=$('quantity').value.trim();if(!/^\d+(\.\d{1,8})?$/.test(quantity)||!/[1-9]/.test(quantity))throw new Error('Use a positive exact quantity with at most eight decimal places.');
  requests.push({...base,quantity,latency_ms:delay});$('requests').value=JSON.stringify(requests,null,2);invalidate();
}catch(e){error(e.message);}});
$('download').addEventListener('click',()=>{if(!reportText)return;const url=URL.createObjectURL(new Blob([reportText],{type:'application/json'}));const a=document.createElement('a');a.href=url;a.download='market-replay-batch.json';a.click();setTimeout(()=>URL.revokeObjectURL(url),1000);});
function reviewMode() {
  ++fileRevision; ++draftRevision;
  $('saved-review').hidden=false;
  document.querySelector('.workspace').style.display='none';
  document.querySelector('.metrics').style.display='none';
  for(const id of ['run','review-mode','load-demo','message']) $(id).style.display='none';
  document.querySelector('h1').textContent='Saved research report';
  document.querySelector('.subtitle').textContent='Inspect the original result locally. Opening a report reads the file without running a replay.';
  document.querySelector('.brand').setAttribute('href',location.protocol==='file:'?'index.html':'/');
  document.querySelector('footer').hidden=true;
  clearError();
}
$('review-mode').addEventListener('click',reviewMode);
function cashReview(saved,name) {
  const labels={ending_equity:'Ending balance',net_including_withdrawals:'Net gain including withdrawals',
    withdrawals:'Withdrawals',fees_paid:'Fees',payout_count:'Payouts',paying_month_count:'Paying months',
    buy_fills:'Modeled buy fills',sell_fills:'Modeled sell fills'};
  const lines=[];
  for(const [key,label] of Object.entries(labels)) {
    const value=saved.reference?.[key];
    const a=saved.supported_metric_differences?.account?.[key],o=saved.supported_metric_differences?.orders?.[key];
    if(![value,a,o].every(n=>(typeof n==='string'||Number.isSafeInteger(n)) && /^-?\d+(\.\d+)?$/.test(String(n))))
      throw new Error('Incomplete cash comparison. Expected ledger values and both Rust differences.');
    lines.push(`${label}: ${value}   |   account difference ${a}   |   order difference ${o}`);
  }
  if(typeof saved.drawdown?.coverage!=='string')throw new Error('Cash comparison is missing drawdown coverage.');
  lines.push('',`Source strategy drawdown: ${decimal(saved.drawdown.reference_strategy)}`,
    `Rust drawdown coverage: ${saved.drawdown.coverage}`,
    `Full marked drawdown comparison: ${saved.drawdown.full_marked_drawdown_parity==null?'unverified':String(saved.drawdown.full_marked_drawdown_parity)}`);
  const summary=document.createElement('p'),detail=document.createElement('pre');
  summary.textContent=`${name} · Saved simulated cash ledger · ${saved.status}`;
  detail.textContent=lines.join('\n');
  $('review-summary').replaceChildren(summary,detail);
}
$('saved-file').addEventListener('change',async event=>{
  const revision=++fileRevision, file=event.target.files[0];
  clearError();$('review-summary').replaceChildren();$('review-details').textContent='';
  if(!file)return;
  try{
    if(file.size>8*1024*1024)throw new Error('Report exceeds 8 MiB.');
    const text=new TextDecoder('utf-8',{fatal:true}).decode(await file.arrayBuffer());
    if(revision!==fileRevision)return;
    const saved=JSON.parse(text);
    if(saved?.entrypoint==='python -m research_tools.market_lab_postrun') {
      cashReview(saved,file.name);$('review-details').textContent=text;return;
    }
    const batch=saved.schema==='market-replay.batch.v1';
    const v=batch?saved.validation:saved;
    if(v?.schema!=='market-replay.report.v1'||!Array.isArray(v.books)||
      ![v.records,v.errors,v.warnings].every(n=>Number.isSafeInteger(n)&&n>=0)||
      !/^[a-f0-9]{64}$/.test(v.input_sha256)|| (batch&&!Array.isArray(saved.scenarios)))
      throw new Error('Expected a saved Rust validation, batch or cash reconciliation report.');
    const summary=document.createElement('p');
    summary.textContent=`${file.name} · ${v.records} records · ${v.errors} errors · ${v.warnings} warnings`+
      (batch?` · ${saved.scenarios.length} scenarios`:'');
    const bookLines=v.books.map(b=>`${b.venue} ${b.instrument} · ${b.valid?'valid book':'unknown book'} · bid ${decimal(b.best_bid?.price)} · ask ${decimal(b.best_ask?.price)} · source clock ${decimal(b.source_ts_ms)}`);
    const issues=Object.entries(v.issue_counts||{}).map(([name,count])=>`${name}: ${count}`);
    const scenarios=batch?saved.scenarios.map(({scenario_index,result})=>
      `Scenario ${scenario_index+1} · ${result.request.instrument} · ${result.status}${result.reason?' · '+result.reason:''}`):[];
    const detail=document.createElement('pre');detail.textContent=[...bookLines,...issues,...scenarios].join('\n');
    $('review-summary').replaceChildren(summary,detail);$('review-details').textContent=text;
  }catch(e){if(revision===fileRevision)error(e.message);}
});
if(location.protocol==='file:' || location.hash==='#review')reviewMode();
else {
  fetch('/api/health').then(r=>r.json()).then(data=>$('version').textContent=data.version).catch(()=>{});
  loadDemo();
}
