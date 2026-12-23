import hashlib, io, json, os, pathlib, subprocess, tarfile, time, urllib.request

def get(url):
    with urllib.request.urlopen(url, timeout=90) as stream:
        return stream.read()

root = pathlib.Path('releases').resolve()
root.mkdir()
for name, version, digest in [
    ('azuifer','0.5.3','647961ecb2dc7198169b1c5ed17455bc26c6df56ed39e68334e8ce16da3f7b28'),
    ('azforge','0.1.0','6a1002a56d5658f9c013da969d0f6b2a94c7f02f94b33a3dc951c55e9ae0f839'),
    ('azcrate','0.1.2','5ca76cd1ca142bed182edf5c284a503f8c22ea819b6dfde99eba11f7daa5dbe6'),
    ('azcipher','0.2.2','c4e6235494401f4047b54181236d1cf157d5ff57f63cf7bcee0417cc9e3d2a68'),
    ('azbus','0.1.3','9a34f83c48add4f033f52a2b9e6253d279172f5164533c72a838c5bdae153f0f')]:
    asset = f'{name}-{version}-x86_64-unknown-linux-gnu.tar.gz'
    data = get(f'https://github.com/monk-eee/{name}/releases/download/v{version}/{asset}')
    assert hashlib.sha256(data).hexdigest() == digest
    binary = root / name
    with tarfile.open(fileobj=io.BytesIO(data)) as tar:
        member, = [m for m in tar if m.isfile() and m.name.split('/')[-1] == name]
        binary.write_bytes(tar.extractfile(member).read())
    binary.chmod(0o755)
    print(asset,digest,flush=True)

os.environ['PATH'] = str(root)+os.pathsep+os.environ['PATH']
host = str(pathlib.Path('target/debug/azuniverse').resolve())
clock='--test-clock'
fault='--fault-injection'
instant=clock+'=2026-01-01T00:00:00'
mixed='azuifer,azforge'
def reject(names, flags, expected):
    location=root/'not-created'
    result=subprocess.run([host,'up','--with',names,'--location',location,*flags],stdin=subprocess.DEVNULL,capture_output=True,text=True,timeout=20)
    assert result.returncode and not location.exists() and 'started' not in result.stdout
    for item in expected:
        assert item in result.stderr, (item,result.stderr)
    print('refused before startup',names, flags, result.stderr.strip(),flush=True)
for ending in ('Z','.000Z'):
    reject(mixed,[fault,instant+ending],['azuifer','azforge',instant+'.000Z',fault])
    reject('azuifer',[instant+ending],['azuifer',instant+'.000Z'])
for flag in (clock,fault):
    reject(mixed,[flag],['azforge',flag])
for name, required in [('azcipher','--insecure-http'),('azcrate','--registry')]:
    child=subprocess.Popen([host,'up','--with',name,'--in-memory','--shutdown-on-stdin-eof'], stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
    status=child.wait(timeout=30)
    out,err=child.communicate()
    assert status and f'product {name}: started' in out and required in err and 'check whether it needs' in err, (out,err)
    print('startup hint after launch',name,required,flush=True)

def accept(names,flags):
    child=subprocess.Popen([host,'up','--with',names,'--in-memory','--shutdown-on-stdin-eof',*flags],stdin=subprocess.PIPE,stdout=subprocess.DEVNULL,stderr=subprocess.PIPE)
    try:
        deadline=time.monotonic()+30
        while time.monotonic()<deadline and child.poll() is None:
            try:
                services=json.loads(get('http://127.0.0.1:10010/discovery/services'))['services']
                if set(names.split(',')) <= {s['name'] for s in services}: break
            except OSError: pass
            time.sleep(.1)
        else: raise AssertionError('registration failed')
        if flags:
            candidates=[p for f in pathlib.Path(f'/proc/{child.pid}/task').glob('*/children') for p in f.read_text().split()]
            assert len(candidates)==1
            argv=pathlib.Path(f'/proc/{candidates[0]}/cmdline').read_bytes().decode().split('\x00')
            for flag in flags: assert flag in argv
        print('registered',names,flags,flush=True)
    finally:
        _,err=child.communicate(timeout=30)
        assert child.returncode==0,err[:200]
accept(mixed,[])
accept('azuifer',[clock,fault])
accept('azbus',[instant+'.000Z',fault])
