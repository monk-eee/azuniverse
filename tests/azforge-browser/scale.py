"""Extend the proof's isolated GitHub checkout with a large synthetic snapshot."""

from pathlib import Path
import sys

from scripts.proof import credentials, git_client, isolated_env


root = Path.cwd()
env = isolated_env(root)
base = f"http://127.0.0.1:{int(sys.argv[1])}"
remote, token = credentials(env, base, "github", app="azforge-app")
git = git_client(env, token, root / "github")
parent = git("rev-parse", "HEAD").decode().strip()
stream = bytearray()
for index in range(201):
    stream.extend((
        f"commit refs/heads/main\nmark :{index + 1}\n"
        f"committer Demo <demo@example.invalid> {1700200000 + index} +0000\n"
        f"data 5\n{index:05}\nfrom {parent}\n"
    ).encode())
    parent = f":{index + 1}"
    if index == 199:
        files = {f"a/b/c/d/{i:03}.txt": b"text" for i in range(300)}
        files["a/b/c/d/" + "z" * 120] = b"last file"
        files["binary.bin"] = b"a\0b"
        files["oversize.txt"] = b"x" * 262145
    elif index == 200:
        files = {"large.txt": b"abcdefghij\n" * 7000 + b"end\n"}
    else:
        files = {}
    for name, data in files.items():
        stream.extend(f"M 100644 inline {name}\ndata {len(data)}\n".encode() + data + b"\n")
    stream.extend(b"\n")
git("fast-import", "--quiet", data=stream)
# Sort the default branch off the first page.
refs = [f"HEAD:refs/heads/a-{i}" for i in range(110)]
refs.extend(f"HEAD:refs/tags/test-{i}" for i in range(50, 60))
git("push", remote, "main", "HEAD:refs/heads/" + "x" * 120, *refs)
