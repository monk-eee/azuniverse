const pw=require('playwright-core'), {spawn}=require('node:child_process'), fs=require('node:fs'), assert=require('node:assert/strict');
const net=require('node:net'), {once}=require('node:events'), sleep=require('node:timers/promises').setTimeout;
const forwarded=process.env.MODE==='forwarded';
const products=['azuifer','azforge'];
function observe(page){
  page.on('response',r=>{
    if(r.status()===403){console.log('403',page.url(),r.request().method(),r.url().split('?')[0]);process.exitCode=1}
  });
}
async function storagePages(browser,alias){
  const base=`http://${alias}:10005`;
  const host=spawn('./azuifer',['serve','--in-memory','--bind',alias==='[::1]'?'::1':'127.0.0.1','--shutdown-on-stdin-eof'],{stdio:['pipe','ignore','ignore']});
  const page=await browser.newPage();observe(page);
  try{
    await until(()=>fetch(base+'/readyz').then(r=>r.ok).catch(()=>false));
    for(const path of ['/healthz','/readyz','/status']){
      const response=await page.goto(base+path);
      assert.equal(response.status(),200);
      if(path==='/status')assert((await response.json()).services.some(s=>s.name==='blob'));
      else assert.equal((await response.text()).trim(),path==='/readyz'?'ready':'ok');
    }
    console.log('PASS Azuifer status health ready',base);
    if(alias==='127.0.0.1')await corsPage(page);
  }catch(e){console.log('FAIL storage pages',base,e.name,e.statusCode,e.code,e.stack?.match(/browser.cjs:\d+/)?.[0]);process.exitCode=1}
  finally{
    await page.close();
    if(host.exitCode===null){const done=once(host,'close');host.stdin.end();await done}
  }
}
async function corsPage(page){
  const {BlobServiceClient}=require('@azure/storage-blob');
  const service=BlobServiceClient.fromConnectionString('UseDevelopmentStorage=true');
  const site=require('node:http').createServer((req,res)=>{
    res.writeHead(200,{'Content-Type':'text/html'});res.end('<title>Storage viewer</title><output></output>');
  });
  site.listen(0,'127.0.0.1');await once(site,'listening');
  const origin=`http://127.0.0.1:${site.address().port}`;
  try{
    await service.setProperties({cors:[{allowedOrigins:origin,allowedMethods:'GET',allowedHeaders:'x-ms-version',exposedHeaders:'x-ms-version',maxAgeInSeconds:60}]});
    const container=service.getContainerClient('viewer');
    await container.create({access:'blob'});
    const blob=container.getBlockBlobClient('welcome.txt');
    await blob.uploadData(Buffer.from('Hello from Azuifer'));
    await page.goto(origin);
    const [response]=await Promise.all([page.waitForResponse(r=>r.url()===blob.url&&r.request().method()==='GET',{timeout:6000}),
      page.evaluate(async url=>{
        const data=await fetch(url,{headers:{'x-ms-version':'2023-11-03'}});
        document.querySelector('output').textContent=await data.text();
      },blob.url)]);
    assert.equal(response.status(),200);
    assert.equal(await response.headerValue('access-control-allow-origin'),origin);
    assert.equal(await page.locator('output').textContent(),'Hello from Azuifer');
    console.log('PASS permitted CORS viewer',origin);
  }finally{site.closeAllConnections();site.close()}
}
async function until(fn){
  for(let n=0;n<80;n++){if(await fn())return;await sleep(150)}
  throw Error('startup');
}
async function exercise(browser,alias,i,controls){
  const local=alias==='[::1]'?'::1':'127.0.0.1';
  const admin=`http://${local==='::1'?'[::1]':local}:${12010+i}`;
  const base=`http://${alias}:${forwarded?13010:12010+i}`;
  const args=[...(controls?['serve','--fault-injection','--test-clock=2026-01-01T00:00:00Z']:['up','--with',products.join(',')]),
    '--in-memory','--bind',local,'--admin-port',String(12010+i),'--shutdown-on-stdin-eof',
    ...(forwarded?['--no-identity','--workbench-listen','127.0.0.1:13011']:['--identity-port','0']),
    ...(alias==='workbench.test'?['--allow-admin-host',alias,'--ui-allow-remote']:[])];
  let host,stage='startup';
  async function start(){
    host=spawn('./azuniverse',args,{stdio:['pipe','ignore','ignore']});
    await until(async()=>{
      if(host.exitCode!==null)throw Error('host exited');
      const text=await fetch(admin+'/discovery/services').then(r=>r.ok?r.text():'').catch(()=>'');
      return text&&(controls||products.every(p=>text.includes(p)));
    });
  }
  async function stop(){
    if(!host||host.exitCode!==null)return;
    const done=once(host,'close');host.stdin.end();
    const timer=setTimeout(()=>host.kill(),15000);
    try{assert.equal((await done)[0],0)}finally{clearTimeout(timer)}
  }
  const page=await browser.newPage();page.setDefaultTimeout(9000);
  observe(page);
  const btn=name=>page.getByRole('button',{name,exact:true});
  const view=id=>page.goto(base+'/ui/#'+id);
  try{
    await start();
    stage='fleet';await view('fleet');
    if(controls){
      stage='clock-render';await page.locator('#workspace h1').waitFor();
      const state=async()=>await (await page.request.get(admin+'/clock')).json();
      const back=async frozen=>{
        stage=frozen?'back frozen':'back running';
        const before=await state();
        const [response]=await Promise.all([page.waitForResponse(r=>r.request().method()==='POST'&&r.url().includes('/clock/set')),btn('-1h').click()]);
        assert.equal(response.status(),200);
        const after=await state();
        assert.equal(after.frozen,frozen);
        const delta=before.unix_ms-after.unix_ms;
        if(frozen){
          assert.equal(delta,3600000);
          await page.getByText(after.time.replace('.000Z','Z'),{exact:true}).waitFor();
        }else assert(Math.abs(delta-3600000)<5000);
        console.log('PASS -1h',base,frozen?'frozen':'running',delta);
      };
      await back(true);
      stage='clock-resume';await Promise.all([page.waitForResponse(r=>r.url().includes('/clock/resume')&&r.ok()),btn('Resume').click()]);
      await btn('Freeze').waitFor();
      await back(false);
      stage='clock-freeze';await Promise.all([page.waitForResponse(r=>r.url().includes('/clock/freeze')&&r.ok()),btn('Freeze').click()]);
      stage='clock-advance';await btn('Resume').waitFor();
      await Promise.all([page.waitForResponse(r=>r.url().includes('/clock/advance')&&r.ok()),page.locator('[data-clock-step]').nth(1).click()]);
      stage='faults';await view('faults');await btn('Activate Rule').click();await btn('Turn off').click();
      await page.getByText('No active fault rules.').waitFor();
      console.log('PASS clock faults',base);return;
    }
    for(const n of products)await page.locator('main').getByText(n,{exact:true}).first().waitFor();
    stage='discover';
    const before=await (await fetch(admin+'/discovery/services')).json();
    assert(!before.services.some(s=>s.name==='azbus'));
    const [discovery]=await Promise.all([
      page.waitForResponse(r=>r.url().endsWith('/ui/api/fleet/discover')&&r.request().method()==='POST'),
      btn('Discover Local').click()
    ]);
    assert.equal(discovery.status(),200);
    assert((await discovery.json()).discovered.includes('azbus'));
    await page.locator('.card-grid h3').filter({hasText:/^azbus$/}).waitFor();
    await view('servicebus');
    await page.locator('.item-row').filter({hasText:'orders'}).first().waitFor();
    console.log('PASS Discover Local Azbus orders',base);
    stage='git';await view('azforge');await btn('README.md').click();await page.locator('main pre').first().waitFor();
    stage='status';const status=await page.goto('http://127.0.0.1:10071/status');
    assert.equal(status.status(),200);assert.equal((await status.json()).product,'azforge');
    console.log('PASS fleet Git status',base);
    stage='storage';await view('storage');
    await page.getByText('No containers yet.').waitFor();
    await page.getByPlaceholder('new-container').fill('browserproof'+i);await btn('Create').click();
    await page.getByText('No blobs in this container.').waitFor();
    const buffer=Buffer.from([255,0,13,10,65]);
    stage='upload';await page.locator('input[type=file]').setInputFiles({name:'roundtrip.bin',mimeType:'application/octet-stream',buffer});
    await Promise.all([page.waitForResponse(r=>r.url().includes('roundtrip.bin')&&r.request().method()==='PUT'&&r.ok()),btn('Upload File').click()]);
    stage='download';await btn('Download').first().waitFor();
    const [d]=await Promise.all([page.waitForEvent('download'),btn('Download').first().click()]);
    assert.deepEqual(fs.readFileSync(await d.path()),buffer);
    stage='delete';page.once('dialog',dialog=>dialog.accept());
    await Promise.all([page.waitForResponse(r=>r.url().includes('roundtrip.bin')&&r.request().method()==='DELETE'&&r.ok()),btn('Delete').first().click()]);
    await page.getByText('No blobs in this container.').waitFor();
    console.log('PASS browse upload download delete',base);
    stage='live';await view('traces');const live=page.getByLabel(/Live/);await live.check();
    const trace=()=>page.waitForResponse(r=>r.url().includes('/ui/api/traces')&&r.ok());
    await trace();stage='stop';
    const lost=page.waitForEvent('requestfailed',{predicate:r=>r.url().includes('/ui/api/traces')});
    await Promise.all([stop(),lost]);stage='restart';await start();await trace();assert(await live.isChecked());
    console.log('PASS live restart',base);
  }catch(e){console.log('FAIL',stage,base,e.name,e.stack?.match(/browser.cjs:\d+/)?.[0]);process.exitCode=1}
  finally{await page.close();await stop()}
}
(async()=>{
  const browser=await pw[process.argv[2]].launch();
  console.log(process.argv[2],browser.version());
  const proxy=net.createServer(socket=>{
    const target=net.connect(13011,'127.0.0.1');
    socket.on('error',()=>target.destroy());target.on('error',()=>socket.destroy());
    socket.pipe(target).pipe(socket);
  });
  const bus=spawn('./azbus',['serve','--in-memory','--queue','orders','--shutdown-on-stdin-eof'],{stdio:['pipe','ignore','ignore']});
  try{
    await until(()=>fetch('http://127.0.0.1:10042/readyz').then(r=>r.ok).catch(()=>false));
    if(process.env.MODE==='storage')for(const alias of ['127.0.0.1','localhost','[::1]'])await storagePages(browser,alias);
    if(forwarded){proxy.listen(13010,'127.0.0.1');await once(proxy,'listening')}
    const aliases=forwarded?['127.0.0.1']:['127.0.0.1','localhost','[::1]','workbench.test'];
    for(const [i,a] of aliases.entries())for(const controls of [false,true])await exercise(browser,a,i,controls);
  }finally{
    if(bus.exitCode===null){const done=once(bus,'close');bus.stdin.end();await done}
    await browser.close();if(proxy.listening)proxy.close()
  }
})()
