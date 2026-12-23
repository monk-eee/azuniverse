import hashlib, io, json, os, pathlib, subprocess, tarfile, time, urllib.request

def get(url):
    with urllib.request.urlopen(url, timeout=90) as stream:
        return stream.read()

root = pathlib.Path('releases').resolve()
root.mkdir()
for name, version in [('azuifer','0.5.3'),('azforge','0.1.0'),('azcrate','0.1.2'),('azcipher','0.2.2'),('azbus','0.1.3')]:
    release = json.loads(get(f'https://api.github.com/repos/monk-eee/{name}/releases/tags/v{version}'))
    asset, = [a for a in release['assets'] if a['name'].endswith('-x86_64-unknown-linux-gnu.tar.gz')]
    data = get(asset['browser_download_url'])
    assert 'sha256:' + hashlib.sha256(data).hexdigest() == asset['digest']
    binary = root / name
    with tarfile.open(fileobj=io.BytesIO(data)) as tar:
        member, = [m for m in tar if m.isfile() and m.name.split('/')[-1] == name]
        binary.write_bytes(tar.extractfile(member).read())
    binary.chmod(0o755)
    print(asset['name'],asset['digest'],flush=True)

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
reject('azuifer,azcipher,azcrate',[],['azcipher','--insecure-http','azcrate','--registry'])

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
