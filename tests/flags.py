import hashlib, io, json, os, pathlib, signal, subprocess, tarfile, time, urllib.request

def get(url):
    with urllib.request.urlopen(url, timeout=90) as stream:
        return stream.read()

def binaries(product):
    for release in json.loads(get(f'https://api.github.com/repos/monk-eee/{product}/releases?per_page=100')):
        for asset in release['assets']:
            if 'x86_64-unknown-linux' not in asset['name'] or not asset['name'].endswith('.tar.gz'):
                continue
            data = get(asset['browser_download_url'])
            assert 'sha256:' + hashlib.sha256(data).hexdigest() == asset['digest']
            folder = root / product / release['tag_name']
            folder.mkdir(parents=True)
            binary = folder / product
            with tarfile.open(fileobj=io.BytesIO(data)) as tar:
                member, = [m for m in tar if m.isfile() and m.name.split('/')[-1] == product]
                binary.write_bytes(tar.extractfile(member).read())
            binary.chmod(0o755)
            yield binary

def test(binary, args, flags, mixed=False):
    child = subprocess.Popen([binary,*args,*flags], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL,
                             stderr=subprocess.PIPE, cwd=binary.parent, start_new_session=True)
    if mixed:
        time.sleep(2)
    try:
        _, err = child.communicate(timeout=10)
    except subprocess.TimeoutExpired:
        os.killpg(child.pid,signal.SIGKILL)
        child.communicate()
        print('timeout')
        return
    error = err.decode(errors='replace').splitlines()
    print(' '.join(flags) or 'control', child.returncode, next((s[:160] for s in error if 'error:' in s.lower()),'') if child.returncode else '')

root = pathlib.Path('releases').resolve()
clock = '--test-clock'
fault = '--fault-injection'
instant = clock+'=2026-01-01T00:00:00'
cases = [[],[fault],[clock],[instant+'Z'],[instant+'.000Z'],[fault,instant+'Z'],[fault,instant+'.000Z']]
for product in ['azuifer','azforge','azuniverse','azbus','azcipher','azguard','azcrate']:
    for binary in binaries(product):
        print(product,binary.parent.name,flush=True)
        if product == 'azuniverse':
            for flags in cases:
                test(binary,['up','--with','azuifer,azforge','--in-memory','--shutdown-on-stdin-eof'],flags,True)
            continue
        if (product,binary.parent.name) in [('azuifer','v0.5.3'),('azforge','v0.1.0')]:
            os.environ['PATH'] = str(binary.parent)+os.pathsep+os.environ['PATH']
        helptext = subprocess.run([binary,'serve','--help'],stdout=subprocess.PIPE,stderr=subprocess.DEVNULL).stdout.decode()
        print([line.strip() for line in helptext.splitlines() if clock in line or fault in line])
        for flags in cases:
            test(binary,['serve','--shutdown-on-stdin-eof','--in-memory'],flags)
        for flags in cases[1:5]:
            test(binary,['serve'],flags+['--help'])
