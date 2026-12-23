const {chromium} = require('playwright-core');
const {spawn,execFile} = require('node:child_process');
const {once} = require('node:events');
const {promisify} = require('node:util');
const {setTimeout:sleep} = require('node:timers/promises');
const fs = require('node:fs'), path = require('node:path'), assert = require('node:assert/strict');
const {createHash,randomBytes} = require('node:crypto');
const win = process.platform==='win32', exe=win?'.exe':'';
const duration=Number(process.argv[2])*60000;
let origin, bind;
const bin=path.resolve('bin'), config=path.resolve('catalog.toml');
fs.writeFileSync(config, `[[github]]
owner="fern"
installation=17
repositories=[${Array.from({length:101},(_,i)=>`{name="guide-${i}"}`).join(",")}]
[[azure]]
organization="garden"
project="web"
repositories=[{name="guide-0"}]
`);
const counts={uploads:0,cancels:0,pages:0,traces:0,restarts:0,heartbeats:0,events:0};
let active=false,host,exit,browser,storage,git,trace,failure,start,generation=0,latency=0,stage='start';
function record(data) {
  const row=JSON.stringify({s:Math.round((Date.now()-start)/1000),generation,origin,...counts,...data});
  fs.appendFileSync('measurements.jsonl',row+'\n');
  console.log(row);
}
async function metrics() {
  const cmd = promisify(execFile);
  if(win) {
    const code=`$p=Get-Process azuniverse,azuifer,azforge,chrome -ErrorAction Stop;$net=netstat -ano -p tcp;foreach($i in $p){$n=@($net | Where-Object {$_ -match ('ESTABLISHED\\s+'+$i.Id+'\\s*$')}).Count; Write-Output "$($i.Name) $($i.WorkingSet64) $($i.HandleCount) $n"}`;
    return (await cmd('powershell.exe',['-NoProfile','-Command',code],{timeout:15000})).stdout.trim().split(/\r?\n/);
  }
  const rows=[];
  for(const id of fs.readdirSync('/proc').filter(n=>/^\d+$/.test(n))){
    try {
      const dir=`/proc/${id}`, name=fs.readFileSync(dir+'/comm','utf8').trim();
      if(!['azuniverse','azuifer','azforge','chrome'].includes(name))continue;
      const memory=fs.readFileSync(dir+'/status','utf8').match(/VmRSS:\s+(\d+)/);
      if(!memory && name==='chrome')continue;
      const rss=Number(memory[1])*1024;
      if(name==='chrome'){
        try{fs.accessSync(dir+'/fd',fs.constants.R_OK)}catch{rows.push(`chrome ${rss} NA NA`);continue}
      }
      const fds=fs.readdirSync(dir+'/fd'), sockets=new Set();
      for(const fd of fds){try{sockets.add(fs.readlinkSync(dir+'/fd/'+fd))}catch{}}
      const connections=['tcp','tcp6'].flatMap(file=>fs.readFileSync('/proc/net/'+file,'utf8').trim().split('\n')).map(r=>r.trim().split(/\s+/)).filter(a=>a[3]==='01'&&sockets.has(`socket:[${a[9]}]`)).length;
      rows.push(`${name} ${rss} ${fds.length} ${connections}`);
    } catch(e){if(e.code!=='ENOENT'&&fs.existsSync(`/proc/${id}`))throw e}
  }
  return rows;
}
async function sample(){
  const logs=await (await fetch(origin+'/requests?limit=1000',{signal:AbortSignal.timeout(5000)})).json();
  assert.equal(logs.capacity,1000);
  assert.equal(logs.returned,Math.min(logs.recorded,1000));
  assert.equal(logs.evicted,logs.recorded-logs.returned);
  const all=await metrics(), processes=all.filter(r=>!r.startsWith('chrome '));
  const chrome=all.filter(r=>r.startsWith('chrome ')).map(r=>r.split(' ').slice(1).map(Number));
  assert.equal(processes.length,3);
  record({processes,chrome:chrome.reduce((a,b)=>a.map((n,i)=>n+b[i]),[0,0,0]),chromeCount:chrome.length,retained:logs.returned,evicted:logs.evicted,recorded:logs.recorded,latency,heap:await storage.evaluate(()=>performance.memory.usedJSHeapSize)});
  latency=0;
}
function button(page,name){return page.getByRole('button',{name,exact:true})}
async function events(){
  await Promise.all(Array.from({length:12},async(_,i)=>{
    const route=i%2?'/jwks':'/.well-known/openid-configuration';
    const response=await fetch(origin.replace(':10010',':10011')+route,{signal:AbortSignal.timeout(5000)});
    assert(response.ok);
    await response.arrayBuffer();
    counts.events++;
  }));
}
async function launch(){
  stage='launch';
  generation++;
  bind=generation%3===0?'::1':'127.0.0.1';
  origin='http://'+['127.0.0.1','localhost','[::1]'][(generation-1)%3]+':10010';
  const env={...process.env,AZFORGE_CONFIG:config,AZUIFER_MEMORY_LIMIT:'1073741824',AZUIFER_HNS_ACCOUNTS:'devstoreaccount1'};
  const key=Object.keys(env).find(k=>k.toUpperCase()==='PATH');
  env[key]=bin+path.delimiter+env[key];
  host=spawn(path.join(bin,'azuniverse'+exe),['up','--bind',bind,'--with','azuifer,azforge','--in-memory','--shutdown-on-stdin-eof','--shutdown-timeout-secs','30'],{env,stdio:['pipe','pipe','pipe']});
  let diagnostic='';
  for(const stream of [host.stdout,host.stderr])stream.on('data',b=>diagnostic=(diagnostic+b).slice(-1500));
  exit=once(host,'close');
  const deadline=Date.now()+120000;
  for(;;){
    if(host.exitCode!==null||Date.now()>deadline)throw Error('Registration failed: '+diagnostic.replace(/(token|key|secret|authorization)[^\n]*/ig,'[redacted]'));
    let services;
    try {services=(await (await fetch(origin+'/discovery/services',{signal:AbortSignal.timeout(3000)})).json()).services;}catch{}
    if(['azuifer','azforge'].every(name=>services?.some(s=>s.name===name)))break;
    await sleep(250);
  }
  stage='initialize views';
  for(const [page,tab] of [[storage,'storage'],[git,'azforge'],[trace,'traces']]){
    await page.goto(origin+'/ui/#'+tab);
    if(generation>1)await page.reload();
  }
  await events();
  await trace.getByRole('checkbox',{name:/Live/}).check();
  await trace.locator('tbody tr.clickable').first().waitFor();
  await storage.locator('[data-tab="files"]').click();
  await storage.getByPlaceholder('new-share').fill('soak');
  await button(storage,'Create').click();
  await storage.locator('.item-row').getByText('soak',{exact:true}).click();
  await storage.getByPlaceholder('file.txt').waitFor();
  active=true;
}
async function stop(){
  active=false;
  if(!host||host.exitCode!==null)return;
  host.stdin.end();
  const [code]=await Promise.race([exit,sleep(40000,null,{ref:false}).then(()=>{throw Error('shutdown timeout')})]);
  assert.equal(code,0);
  host=null;
}
const hash=data=>createHash('sha256').update(data).digest('hex');
async function upload(name,size,cancel=false){
  stage=`upload ${name}`;
  const data=randomBytes(size), digest=hash(data);
  fs.writeFileSync(name,data);
  await storage.evaluate(cancel=>{
    document.getElementById('toast-region').replaceChildren();
    if(!cancel)return;
    const send=window.fetch;
    let slices=0;
    window.fetch=(url,options)=>{
      const request=send(url,options);
      if(String(url).includes('comp=range') && ++slices===2){
        window.fetch=send;
        [...document.querySelectorAll('button')].find(b=>b.textContent.startsWith('Cancel upload:')).click();
      }
      return request;
    };
  },cancel);
  await storage.locator('input[type=file]').setInputFiles(path.resolve(name));
  await button(storage,'Upload File').click();
  const toast=await storage.locator('.toast').last().innerText({timeout:60000});
  assert.match(toast,cancel?/Upload cancelled\./:/Uploaded/);
  if(cancel){
    const api=origin+'/ui/api/explore/azuifer/devstoreaccount1/soak';
    const listing=await fetch(api+'?restype=directory&comp=list&__endpoint=files');
    assert(listing.ok);
    assert.doesNotMatch(await listing.text(),/\.upload-|cancel\.bin/);
    assert.equal((await fetch(api+'/cancel.bin?__endpoint=files',{method:'HEAD'})).status,404);
    counts.cancels++;
    return;
  }
  stage=`download ${name}`;
  const row=storage.locator('tbody tr').filter({hasText:name});
  const [download]=await Promise.all([storage.waitForEvent('download'),button(row,'Download').click()]);
  const actual=hash(fs.readFileSync(await download.path()));
  await download.delete();
  assert.equal(actual,digest);
  counts.uploads++;
}
async function loop(){
  stage='paging';
  await button(git,'Next repositories').click();
  await button(git,'Previous repositories').click();
  await button(git,'Next repositories').waitFor();
  counts.pages+=2;
  await upload('small.bin',4097);
  await upload('large.bin',16*1024*1024+13);
  await upload('cancel.bin',12*1024*1024,true);
  await sleep(3000);
  if(failure)throw failure;
}
async function main(){
  browser=await chromium.launch({channel:'chrome'});
  const session=await browser.newContext();
  session.setDefaultTimeout(20000);
  [storage,git,trace]=await Promise.all([session.newPage(),session.newPage(),session.newPage()]);
  for(const page of [storage,git,trace])page.on('pageerror',e=>{failure=e});
  trace.on('response',r=>{if(r.url().includes('/ui/api/traces?')&&r.ok())counts.traces++});
  await launch();
  start=Date.now();
  await sample();
  let measuring,checking;
  const sampler=setInterval(()=>{
    if(active&&!measuring)measuring=sample().catch(e=>{failure=e}).finally(()=>{measuring=null});
  },30000);
  const beat=setInterval(()=>{
    if(active&&!checking){
      const before=Date.now();
      const pages=[storage,git,trace].map(p=>p.evaluate(async()=> (await fetch('/healthz',{signal:AbortSignal.timeout(5000)})).ok));
      checking=Promise.all([...pages,events().then(()=>true)])
        .then(results=>{assert(results.every(Boolean));latency=Math.max(latency,Date.now()-before);assert(latency<5000);counts.heartbeats++})
        .catch(e=>{failure=e}).finally(()=>{checking=null});
    }
  },2000);
  try{
    let restart=start+1200000;
    do{
      if(Date.now()>=restart&&generation<6){
        stage='restart';active=false;await Promise.all([measuring,checking]);await sample();
        await stop();counts.restarts++;await launch();await sample();restart+=1200000;
      }
      await loop();
    }while(Date.now()<start+duration);
    active=false;
    await Promise.all([measuring,checking]);
    if(failure)throw failure;
    assert(counts.traces>duration/5000);
    assert.equal(generation,6);
    await sample();
  }finally{clearInterval(sampler);clearInterval(beat)}
}
main().finally(async()=>{await browser?.close();await stop()}).catch(e=>{console.error(stage,e);process.exitCode=1});
