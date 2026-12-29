"""Compare a local HTTP endpoint with the Workbench proxy; no network services needed."""

from concurrent.futures import ThreadPoolExecutor
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import statistics
import subprocess
import sys
from threading import Thread
import time
from urllib.parse import urlsplit


MIB = 1024**2
BLOCK = b"x" * (MIB // 4)
UI = {"x-azuniverse-ui": "1"}


def receive(stream, size):
    while size:
        chunk = stream.read(min(size, len(BLOCK)))
        if not chunk or chunk != BLOCK[:len(chunk)]:
            raise ValueError("truncated or incorrect transfer")
        size -= len(chunk)


class Endpoint(BaseHTTPRequestHandler):
    def reply(self, size):
        self.send_response(200)
        self.send_header("Content-Length", str(size))
        self.end_headers()

    def do_GET(self):
        size = int(self.path[1:])
        self.reply(size)
        for _ in range(size // len(BLOCK)):
            self.wfile.write(BLOCK)

    def do_PUT(self):
        size = int(self.path[1:])
        if int(self.headers["Content-Length"]) != size:
            self.send_error(400)
            return
        receive(self.rfile, size)
        self.reply(0)

    def log_message(self, *args):
        pass


def request(port, path, token, method, size):
    connection = HTTPConnection("127.0.0.1", port, timeout=60)
    try:
        upload = method == "PUT"
        headers = {
            **UI, "Content-Length": str(size if upload else 0),
        }
        if token:
            headers["Authorization"] = f"Bearer {token}"
        connection.request(method, f"{path}/{size}", headers=headers)
        if upload:
            for _ in range(size // len(BLOCK)):
                connection.send(BLOCK)
        with connection.getresponse() as response:
            if response.status != 200 or response.length != (0 if upload else size):
                raise ValueError(f"unexpected {response.status} length {response.length}")
            receive(response, response.length)
    finally:
        connection.close()


def cpu():
    # System-wide load on the Linux runner, including the benchmark itself.
    if not sys.platform.startswith("linux"):
        return None
    values = list(map(int, Path("/proc/stat").read_text().splitlines()[0].split()[1:9]))
    return sum(values), values[3] + values[4]


def trial(pool, target, method, workers):
    before = cpu()
    start = time.perf_counter()
    jobs = [pool.submit(request, *target, method, 1024 * MIB // workers) for _ in range(workers)]
    for job in jobs:
        job.result()
    rate = 1024 / (time.perf_counter() - start)
    after = cpu()
    load = None
    if before and after and after[0] > before[0]:
        load = round(100 * (1 - (after[1] - before[1]) / (after[0] - before[0])), 1)
    return round(rate, 1), load


def measure(host, port):
    token_file = None
    for line in host.stdout:
        if line.startswith("admin: "):
            admin = urlsplit(line[7:].strip()).port
        if line.startswith("admin token file: "):
            token_file = Path(line.removeprefix("admin token file: ").strip())
        if line.strip() == "ready":
            break
    else:
        raise RuntimeError("host startup failed")
    if token_file is None:
        raise RuntimeError("host did not announce an admin token file")
    token = token_file.read_text(encoding="ascii").strip()
    url = f"http://127.0.0.1:{port}"
    connection = HTTPConnection("127.0.0.1", admin, timeout=10)
    connection.request("POST", "/discovery/register", json.dumps({
        "name": "local", "admin_url": url,
        "endpoints": [{"name": "http", "port": port, "url": url}],
    }), {**UI, "Content-Type": "application/json", "Authorization": f"Bearer {token}"})
    if not 200 <= connection.getresponse().status < 300:
        raise RuntimeError("registration failed")
    connection.close()
    targets = [("direct", (port, "", None)), ("proxy", (admin, "/ui/api/explore/local", token))]
    with ThreadPoolExecutor(max_workers=4) as pool:
        for workers in (1, 4):
            for method in ("GET", "PUT"):
                ratios = []
                for index in range(6):
                    order = targets[::-1] if index % 2 else targets
                    pair = {name: trial(pool, target, method, workers) for name, target in order}
                    direct, proxy = pair["direct"], pair["proxy"]
                    ratios.append(proxy[0] / direct[0])
                    print(method, workers, "MiB/s, CPU% direct", direct, "proxy", proxy, flush=True)
                print("proxy/direct min median max", min(ratios), statistics.median(ratios), max(ratios))
                if sys.platform.startswith("linux"):
                    status = Path(f"/proc/{host.pid}/status").read_text().splitlines()
                    print(next(line for line in status if line.startswith("VmHWM:")))


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Endpoint) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            with subprocess.Popen([
                sys.argv[1], "serve", "--admin-port", "0", "--in-memory",
                "--no-identity", "--shutdown-on-stdin-eof",
            ], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as process:
                measure(process, server.server_port)
        finally:
            server.shutdown()
