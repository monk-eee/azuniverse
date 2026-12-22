import hashlib, io, os, pathlib, subprocess, tarfile, urllib.request, zipfile

windows = os.name == 'nt'
target, artifact, host_digest, store_digest = (
    ('x86_64-pc-windows-msvc.zip',17574633533,'2e291ef7d46797d8366206e3388cb91b485da49945e0167e9710f628ba2cd67e','635d07f945df6b47434be8fa413b3abf150f0fcc75820d8ab5ee1d8249431653')
    if windows else
    ('x86_64-unknown-linux-gnu.tar.gz',17576071020,'cd18e4c3ff191654f8603f183b8b1336d859497673811e594c02acd7d01c3a25','647961ecb2dc7198169b1c5ed17455bc26c6df56ed39e68334e8ce16da3f7b28')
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
host = subprocess.check_output(['gh','api',f'repos/monk-eee/azuniverse/actions/artifacts/{artifact}/zip'])
assert hashlib.sha256(host).hexdigest()==host_digest
extract('azuniverse',zipfile.ZipFile(io.BytesIO(host)).read('azuniverse-0.3.3-'+target))
store = urllib.request.urlopen('https://github.com/monk-eee/azuifer/releases/download/v0.5.3/azuifer-0.5.3-'+target, timeout=90).read()
assert hashlib.sha256(store).hexdigest()==store_digest
extract('azuifer',store)
