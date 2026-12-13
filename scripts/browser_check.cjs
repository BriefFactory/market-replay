// Real-browser check using an already-installed Playwright-compatible module.
// Set PLAYWRIGHT_MODULE to its module directory; no npm install is required by the app.
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const crypto = require('node:crypto');
const path = require('node:path');
const { spawn } = require('node:child_process');
const readline = require('node:readline');
const root = path.resolve(__dirname, '..');
const output = process.env.RUST_CHECK_DIR || path.join(root, 'local-results', 'v0.2');
fs.mkdirSync(output, {recursive:true});

async function main() {
  const receipt = path.join(output,'browser-check.json');
  assert(!fs.existsSync(receipt), 'preserve the original receipt');
  const server = spawn(process.env.MARKET_REPLAY_BIN || path.join(root,'target','release','market-replay.exe'),['serve','--port','0'],{windowsHide:true,stdio:['ignore','pipe','pipe']});
  let browser;
  try {
    const lines = readline.createInterface({input:server.stdout});
    const startup = await new Promise((resolve,reject)=>{lines.once('line',line=>resolve(JSON.parse(line)));server.once('exit',code=>reject(new Error(`server exited ${code}`)));});
    assert.equal(startup.pid,server.pid);
    browser = await chromium.launch({channel:'msedge',headless:true,args:['--disable-background-networking']});
    const page = await browser.newPage({viewport:{width:1440,height:1000}});
    const errors=[],requests=[];let dialogs=0;
    page.on('pageerror',e=>errors.push(e.message));page.on('request',r=>requests.push(r.url()));
    page.on('dialog',async dialog=>{dialogs++;await dialog.dismiss();});
    const waitRows = n=>page.waitForFunction(n=>document.querySelectorAll('#rows tr').length===n,n);
    await page.goto(startup.listening);await waitRows(6);
    assert.equal(await page.locator('#metric-records').innerText(),'6');
    assert.equal(await page.locator('#metric-complete').innerText(),'4');
    assert.equal(await page.locator('#metric-other').innerText(),'2');
    await page.getByRole('button',{name:'Inspect scenario 4',exact:true}).click();
    assert((await page.locator('#inspect').innerText()).includes('100.8'));
    assert.equal(await page.locator('#chart circle').count(),2);
    await page.locator('#quantity').fill('2');await page.locator('#delay').fill('200');
    await page.getByRole('button',{name:'Add scenario',exact:true}).click();
    assert.equal(await page.locator('#rows tr').count(),0);
    await page.locator('#run').click();await waitRows(7);
    assert((await page.locator('#rows tr').nth(6).innerText()).includes('Partial depth'));
    await page.locator('#requests').fill('{');await page.locator('#run').click();
    assert(await page.locator('#error').isVisible());assert.equal(await page.locator('#rows tr').count(),0);
    await page.locator('#load-demo').click();await waitRows(6);
    await page.locator('#recording-file').setInputFiles(path.join(root,'examples','mixed.jsonl'));
    await page.waitForFunction(()=>document.getElementById('data-kind').textContent==='User file');
    await page.locator('#run').click();await waitRows(6);
    const crlf=fs.readFileSync(path.join(root,'examples','mixed.jsonl'),'utf8').replaceAll('\n','\r\n');
    const crlfPath=path.join(output,'crlf-fixture.jsonl');fs.writeFileSync(crlfPath,crlf,{flag:'wx'});
    await page.locator('#recording-file').setInputFiles(crlfPath);
    await page.waitForFunction(()=>document.getElementById('file-name').textContent==='crlf-fixture.jsonl');
    await page.locator('#run').click();await waitRows(6);
    assert.equal(JSON.parse(await page.locator('#raw').textContent()).validation.input_sha256,crypto.createHash('sha256').update(crlf).digest('hex'));
    // A change during an in-flight calculation must not publish a stale result.
    await page.route('**/api/batch',async route=>{await new Promise(r=>setTimeout(r,300));await route.continue();});
    await page.locator('#run').click();
    const edited=JSON.parse(await page.locator('#requests').inputValue());edited[0].quantity='11';
    await page.locator('#requests').fill(JSON.stringify(edited));
    await page.waitForFunction(()=>document.getElementById('message').textContent.includes('Inputs changed during'));
    assert.equal(await page.locator('#rows tr').count(),0);
    await page.unroute('**/api/batch');
    await page.locator('#load-demo').click();await waitRows(6);
    const marker='<svg/onload=alert(1)>';
    const attackRequests=JSON.parse(await page.locator('#requests').inputValue());
    attackRequests.forEach(r=>{if(r.instrument==='DEMO-YES')r.instrument=marker;});
    const tape=(await page.locator('#tape').inputValue()).replaceAll('DEMO-YES',marker);
    if(!await page.locator('#tape').isVisible())await page.getByText('Inspect or edit recording',{exact:true}).click();
    await page.locator('#tape').fill(tape);await page.locator('#requests').fill(JSON.stringify(attackRequests));
    await page.locator('#run').click();await waitRows(6);
    assert((await page.locator('#rows').innerText()).includes(marker));
    assert.equal(await page.locator('#rows svg').count(),0);assert.equal(dialogs,0);
    await page.locator('#load-demo').click();await waitRows(6);
    if(await page.locator('#tape').isVisible())await page.getByText('Inspect or edit recording',{exact:true}).click();
    await page.getByRole('button',{name:'Inspect scenario 4',exact:true}).click();
    const downloadEvent=page.waitForEvent('download');await page.locator('#download').click();
    const download=await downloadEvent;const downloadPath=path.join(output,'browser-export.json');
    await download.saveAs(downloadPath);const exported=JSON.parse(fs.readFileSync(downloadPath,'utf8'));
    assert.equal(exported.scenarios.length,6);assert.equal(exported.scenarios[3].result.gross_notional,'100.8');
    await page.screenshot({path:path.join(output,'workbench-desktop.png'),fullPage:true});
    await page.setViewportSize({width:390,height:844});
    assert(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth+1));
    await page.screenshot({path:path.join(output,'workbench-mobile.png'),fullPage:true});
    assert.equal(errors.length,0);assert(requests.every(url=>url.startsWith(startup.listening+'/')));
    const record={status:'PASS',browser:'installed Microsoft Edge, isolated headless profile',
      checks:['automatic synthetic demo','table/metrics','selection and comparable chart','add independent scenario','invalid JSON clears results',
        'local file import/CRLF byte hash preserved','in-flight stale result suppressed','untrusted labels rendered as text','exact JSON export','desktop/mobile layout','no page errors or external page requests'],
      screenshots:['workbench-desktop.png','workbench-mobile.png'],new_market_source_calls:0};
    fs.writeFileSync(receipt,JSON.stringify(record,null,2),{flag:'wx'});console.log(JSON.stringify(record));
  } finally {
    if(browser)await browser.close();server.kill();
  }
}
main().catch(e=>{console.error(e);process.exitCode=1;});
