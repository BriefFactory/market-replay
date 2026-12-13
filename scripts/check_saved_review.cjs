// Verify that the analyst-facing local workbench consumes each specified saved report.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const {pathToFileURL} = require('node:url');
const {createHash} = require('node:crypto');
const {chromium} = require(process.env.PLAYWRIGHT_MODULE || 'playwright');

async function main() {
  const [receipt, ...files] = process.argv.slice(2);
  assert(files.length && !fs.existsSync(receipt), 'use NEW_RECEIPT.json and saved report path(s)');
  const browser = await chromium.launch({channel:'msedge',headless:true,args:['--disable-background-networking']});
  try {
    const page = await browser.newPage();
    const network=[], errors=[], reviewed=[];
    page.on('request', req=>{if(/^https?:/.test(req.url()))network.push(req.url());});
    page.on('pageerror', e=>errors.push(e.message));
    await page.goto(pathToFileURL(path.resolve(__dirname,'../web/index.html')).href);
    for (const file of files) {
      const bytes=fs.readFileSync(file);
      const original=bytes.toString('utf8');
      const parsed=JSON.parse(original), v=parsed.validation || parsed;
      await page.locator('#saved-file').setInputFiles(path.resolve(file));
      await page.waitForFunction(name=>document.querySelector('#review-summary').textContent.includes(name), path.basename(file));
      assert.equal(await page.locator('#review-details').textContent(),original);
      const rendered=await page.locator('#review-summary').innerText();
      if(parsed.entrypoint==='python -m research_tools.market_lab_postrun') {
        for(const key of ['ending_equity','net_including_withdrawals','withdrawals','fees_paid'])assert(rendered.includes(parsed.reference[key]));
        assert(rendered.includes(parsed.drawdown.coverage));
        if(parsed.drawdown.full_marked_drawdown_parity==null)assert(rendered.includes('Full marked drawdown comparison: unverified'));
        reviewed.push({report:path.resolve(file),sha256:createHash('sha256').update(bytes).digest('hex'),cash_reference:parsed.reference,drawdown_coverage:parsed.drawdown.coverage});
        continue;
      }
      assert(rendered.includes(`${v.errors} errors · ${v.warnings} warnings`));
      for(const b of v.books) assert(rendered.includes(b.instrument));
      for(const {result} of parsed.scenarios || []) {
        assert(rendered.includes(result.status));
        if(result.reason) assert(rendered.includes(result.reason));
      }
      reviewed.push({report:path.resolve(file),sha256:createHash('sha256').update(bytes).digest('hex'),books:v.books.length,records:v.records,errors:v.errors,warnings:v.warnings});
    }
    await page.locator('#saved-file').setInputFiles({name:'invalid.json',mimeType:'application/json',buffer:Buffer.from('{}')});
    await page.locator('#error').waitFor({state:'visible'});
    assert.equal(await page.locator('#review-details').textContent(),'');
    assert.deepEqual(network,[]);assert.deepEqual(errors,[]);
    fs.writeFileSync(receipt,JSON.stringify({reviewed,external_requests:0,replays:0,raw_text_matched:true,invalid_input_cleared:true},null,2),{flag:'wx'});
    console.log(`Verified ${reviewed.length} saved reports in the workbench.`);
  } finally { await browser.close(); }
}
main().catch(e=>{console.error(e);process.exitCode=1;});
