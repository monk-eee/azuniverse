import hashlib, io, os, pathlib, subprocess, tarfile, urllib.request, zipfile

windows = os.name == 'nt'
target, git_digest, store_digest = (
    ('x86_64-pc-windows-msvc.zip','f729e980abc77a259993ad250d5265e7e0d9fd3464d210e51a193ec9aab13823','635d07f945df6b47434be8fa413b3abf150f0fcc75820d8ab5ee1d8249431653')
    if windows else
    ('x86_64-unknown-linux-gnu.tar.gz','6a1002a56d5658f9c013da969d0f6b2a94c7f02f94b33a3dc951c55e9ae0f839','647961ecb2dc7198169b1c5ed17455bc26c6df56ed39e68334e8ce16da3f7b28')
)
def extract(name, data):
    binary = name + ('.exe' if windows else '')
    path = pathlib.Path('bin', binary)
    archive = io.BytesIO(data)
    if windows:
        z = zipfile.ZipFile(archive)
        path.write_bytes(z.read(next(n for n in z.namelist() if n.split('/')[-1] == binary)))
    else:
        z = tarfile.open(fileobj=archive)
        path.write_bytes(z.extractfile(next(n for n in z.getmembers() if n.name.split('/')[-1] == binary)).read())
        path.chmod(0o755)
    subprocess.run([str(path),'--version'], check=True)

pathlib.Path('bin').mkdir()
version = os.environ['HOST_VERSION']
base = f'https://github.com/monk-eee/azuniverse/releases/download/v{version}/'
name = f'azuniverse-{version}-{target}'
checksums = urllib.request.urlopen(base+'SHA256SUMS', timeout=90).read().decode('ascii')
digest, = [line.split()[0] for line in checksums.splitlines() if line.split()[1] == name]
host = urllib.request.urlopen(base+name, timeout=90).read()
assert hashlib.sha256(host).hexdigest() == digest
print(name, digest)
extract('azuniverse',host)
git = urllib.request.urlopen('https://github.com/monk-eee/azforge/releases/download/v0.1.0/azforge-0.1.0-'+target, timeout=90).read()
assert hashlib.sha256(git).hexdigest()==git_digest
extract('azforge',git)
store = urllib.request.urlopen('https://github.com/monk-eee/azuifer/releases/download/v0.5.3/azuifer-0.5.3-'+target, timeout=90).read()
assert hashlib.sha256(store).hexdigest()==store_digest
extract('azuifer',store)
