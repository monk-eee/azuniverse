import base64
import os
from pathlib import Path
import subprocess as sp
import sys
import time

engine = sys.argv[1]
assert os.environ["GITHUB_ACTIONS"] == "true"
assert engine in ("docker", "podman")
admin = ["sudo"] if engine == "docker" else ["podman", "unshare"]
os.environ["AZUIFER_ACCOUNT_KEY"] = base64.b64encode(os.urandom(64)).decode()


def run(*args):
    return sp.check_output(args, timeout=80, text=True).strip()


def launch(phase):
    extra = ["-e", "AZUIFER_ACCOUNT_KEY"] if name == "azuifer" else []
    cid = run(engine, "run", "-d", "--network", "none", "-v", f"{folder}:/data",
              *extra, image, *args.split())
    try:
        time.sleep(2)
        active = run(engine, "inspect", "-f", "{{.State.Running}}", cid) == "true"
        logs = sp.check_output([engine, "logs", cid], text=True, stderr=sp.STDOUT, timeout=10)
        warning = "other users of this computer can add and rename files in" in logs and "chmod go-w" in logs
        print("RESULT", name, phase, "running", active, "warning", warning,
              "uid/mode", run(*admin, "stat", "-c", "%u/%a", folder))
        for line in logs.splitlines():
            if any(s in line.lower() for s in ["error", "denied", "unable", "could not", "readonly", "chmod go-w", "failed", "invalid", "required", "permission"]):
                print(name, phase, line[:450])
        return active
    finally:
        run(engine, "stop", "-t", "3", cid)
        run(engine, "rm", cid)


failed = []
for name, version, args in [
    ("azuifer", "0.6.2", "serve --location /data"),
    ("azguard", "0.3.2", "serve --location /data"),
    ("azbus", "0.2.1", "serve --location /data"),
    ("azcipher", "0.2.6", "serve --location /data --tls-generate --auth off"),
    ("azforge", "0.1.4", "serve --data-dir /data"),
    ("azcrate", "0.1.6", "serve --registry http://127.0.0.1:5000 --location /data"),
    ("azuniverse", "0.3.9", "--location /data serve --no-identity"),
]:
    try:
        image = f"ghcr.io/monk-eee/{name}:{version}"
        run(engine, "pull", image)
        uid = run(engine, "image", "inspect", "-f", "{{.Config.User}}", image).split(":")[0]
        assert uid in ("65532", "65534")
        folder = Path.cwd() / ("data-" + name)
        folder.mkdir()
        folder.chmod(0o777)
        assert launch("open")
        run("chmod", "go-w", folder)
        launch("chmod-only")
        run(*admin, "chown", uid, folder)
        print("HOST-UID", name, folder.stat().st_uid)
        assert launch("recovered")
        folder = Path.cwd() / ("fresh-" + name)
        folder.mkdir()
        folder.chmod(0o777)
        run(*admin, "chown", uid, folder)
        run(*admin, "chmod", "go-w", folder)
        assert launch("owner-first")
    except Exception as e:
        print("FAIL", name, str(e)[:240])
        failed.append(name)
assert not failed, failed
