// Opt-in Chromium proof with the real loopback host and Azuifer.
const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const { randomBytes } = require("node:crypto");
const { once } = require("node:events");
const fs = require("node:fs");
const path = require("node:path");
const { setTimeout: delay } = require("node:timers/promises");
const { chromium } = require("playwright-core");
const { start, stop, hostFetch, unlock } = require("./azforge-browser/proof.cjs");

async function checkErrors(host, browser) {
  const server = require("node:http").createServer((req, res) => {
    if (req.method === "GET") {
      assert(!req.headers.authorization, "the host bearer reached a data endpoint");
      res.end("download fixture");
      return;
    }
    req.once("data", () => {
      res.writeHead(413, { "Content-Length": "12", Connection: "close" });
      res.flushHeaders();
      // Deliver the rejection headers while the proxy is still uploading,
      // and its explanation in a separate packet after the first read.
      req.pause();
      setTimeout(() => res.end("out of space"), 300);
    });
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const port = server.address().port;
  const url = `http://127.0.0.1:${port}`;
  const page = await browser.newPage();
  try {
    const register = await hostFetch(host, "/discovery/register", {
      method: "POST", headers: { "content-type": "application/json", "x-azuniverse-ui": "1" },
      body: JSON.stringify({ name: "azuifer", admin_url: url, endpoints: [{ name: "blob", port, url }] }),
    });
    assert(register.ok);
    await page.goto(`${host.admin}/ui/`);
    await unlock(page, host);
    const submit = () => page.evaluate(async () => {
      const { exploreCall } = await import("/ui/views/api.js");
      try {
        await exploreCall("azuifer", "devstoreaccount1/files/example", {
          method: "PUT", endpoint: "blob", body: new Blob([new Uint8Array(8 * 1024 * 1024)]),
        });
      } catch (err) { return err.message; }
    });
    const reason = await submit();
    const receipt = page.waitForEvent("download");
    await page.evaluate(async () => {
      const { download } = await import("/ui/views/api.js");
      await download("azuifer", "devstoreaccount1/files/example", "fixture.txt", "blob");
    });
    const file = await receipt;
    assert.equal(file.suggestedFilename(), "fixture.txt");
    assert.equal(fs.readFileSync(await file.path(), "utf8"), "download fixture");
    server.close();
    const down = await submit();
    console.log({ reason, down });
    assert.match(reason, /413.*out of space/);
    assert.match(down, /azuifer.*check.*fleet/i);
  } finally {
    server.closeAllConnections();
    server.close();
  }
}

async function checkLake(api, upload, page, fetch) {
  const path = `${api}/testdfs/sample.txt`;
  const call = async (endpoint, query, method, headers) => {
    const response = await fetch(`${path}?__endpoint=${endpoint}&${query}`, {
      method, headers: { "x-azuniverse-ui": "1", ...headers },
    });
    assert(response.ok, `${query}: ${response.status} ${await response.text()}`);
    return Object.fromEntries(response.headers);
  };
  // Exercise a file created through DFS, not just a blob seen through DFS.
  const type = { "x-ms-content-type": "text/markdown" };
  await call("dfs", "resource=file", "PUT", type);
  await call("dfs", "action=setAccessControl", "PATCH", {
    "x-ms-owner": "alice", "x-ms-group": "editors", "x-ms-acl": "user::rw-,group::---,other::---",
  });
  await call("blob", "comp=metadata", "PUT", { "x-ms-meta-review": "keep" });
  const properties = async () => {
    const acl = await call("dfs", "action=getAccessControl", "HEAD");
    const blob = await call("blob", "", "HEAD");
    return ["owner", "group", "acl", "permissions"].map(k => acl[`x-ms-${k}`])
      .concat(blob["x-ms-meta-review"], blob["content-type"]);
  };
  const original = await properties();
  assert.deepEqual(original.slice(0, 2), ["alice", "editors"]);
  assert.equal(original[3], "rw-------");
  assert.equal(original[4], "keep");
  assert.equal(original[5], "text/markdown");
  await upload("updated");
  assert.deepEqual(await properties(), original);
  await upload("original");
  await upload("created", false, "missing/parent/file.txt");
  assert.equal(await (await fetch(`${api}/testdfs/missing/parent/file.txt?__endpoint=dfs`)).text(), "created");
  assert((await fetch(`${api}/testdfs/sub?resource=directory&__endpoint=dfs`, {
    method: "PUT", headers: { "x-azuniverse-ui": "1" },
  })).ok);
  const folder = `${api}/testdfs/sub`;
  const acl = "user::rwx,user:reader:r--,group::---,mask::r--,other::---";
  const defaults = acl.split(",").map(entry => `default:${entry}`).join(",");
  assert((await fetch(`${folder}?action=setAccessControl&__endpoint=dfs`, {
    method: "PATCH", headers: { "x-azuniverse-ui": "1", "x-ms-acl": `${acl},${defaults}` },
  })).ok);
  await upload("nested", false, "sub/new.txt");
  const nested = await fetch(`${api}/testdfs/sub/new.txt?__endpoint=dfs`);
  assert.equal(await nested.text(), "nested");
  assert.equal(nested.headers.get("content-type"), "text/plain; charset=utf-8");
  const inherited = await fetch(`${folder}/new.txt?action=getAccessControl&__endpoint=dfs`, { method: "HEAD" });
  assert.match(inherited.headers.get("x-ms-acl"), /user:reader:r--,group::---/);
  for (const tighten of [true, false]) {
    // Pause in the page, not Playwright routing: CDP would otherwise
    // buffer the subsequent 100 MiB append.
    await page.evaluate(tighten => {
      const send = window.fetch;
      window.fetch = async (url, options) => {
        if (url.includes(tighten ? "action=append" : "mode=posix")) {
          window.fetch = send;
          window.pending = { ...Promise.withResolvers(), url, headers: options.headers };
          await window.pending.promise;
        }
        return send(url, options);
      };
    }, tighten);
    const stale = upload("stale", false, "sample.txt", /Someone else changed this file while you were uploading\. Refresh and try again\./);
    await page.waitForFunction(() => window.pending);
    const { url, headers } = await page.evaluate(() => ({ url: new URL(window.pending.url, location.href).href, headers: window.pending.headers }));
    if (tighten) {
      const staged = await fetch(url.replace(/action=append&position=\d+/, "action=getAccessControl"), { method: "HEAD" });
      assert.equal(staged.headers.get("x-ms-acl"), original[2]);
      await call("dfs", "action=setAccessControl", "PATCH", { "x-ms-permissions": "0400" });
    } else {
      assert(headers["if-match"]);
      await call("dfs", "resource=file", "PUT", type);
    }
    await page.evaluate(() => { window.pending.resolve(); delete window.pending; });
    await stale;
    assert.equal(await (await fetch(`${path}?__endpoint=dfs`)).text(), tighten ? "original" : "");
    if (tighten) assert.equal((await properties())[3], "r--------");
    await call("dfs", "action=setAccessControl", "PATCH", {
      "x-ms-owner": "alice", "x-ms-group": "editors", "x-ms-acl": original[2],
    });
    await call("blob", "comp=metadata", "PUT", { "x-ms-meta-review": "keep" });
    await upload("original");
  }
  return async () => assert.deepEqual(await properties(), original);
}

async function checkFiles(page, api, host, fetch) {
  const base = `${api}/testfiles`;
  const original = `${base}/.upload-${"a".repeat(32)}?__endpoint=files`;
  assert((await fetch(original, { method: "PUT", headers: {
    "x-azuniverse-ui": "1", "x-ms-type": "file", "x-ms-content-length": "0",
  } })).ok);
  async function open() {
    const tab = await page.context().newPage();
    await tab.goto(page.url());
    await unlock(tab, host);
    await tab.locator('[data-tab="files"]').click();
    await tab.getByPlaceholder("file.txt").waitFor();
    return tab;
  }
  const tabs = [page, ...await Promise.all(Array.from({ length: 6 }, open))];
  await Promise.all(tabs.map(tab => tab.evaluate(() => {
    const send = window.fetch;
    window.fetch = async (url, options) => {
      if (window.batch && url.includes("comp=range")) {
        window.batch.remaining--;
        await window.batch.promise;
      }
      return send(url, options);
    };
  })));
  for (const width of [1, 7]) for (const count of [6, 7, 12]) {
    const names = Array.from({ length: count }, (_, i) => `batch-${width}-${count}-${i}`);
    const active = tabs.slice(0, width);
    await Promise.all(active.map((tab, index) => tab.evaluate(names => {
      window.batch = { ...Promise.withResolvers(), remaining: names.length };
      const button = [...document.querySelectorAll("button")].find(b => b.textContent === "Upload Text/JSON");
      for (const name of names) {
        document.querySelector('[placeholder="file.txt"]').value = name;
        document.querySelector("textarea").value = name;
        button.click();
      }
    }, names.filter((_, i) => i % width === index))));
    await Promise.all(active.map(tab => tab.waitForFunction(() => !window.batch.remaining)));
    await Promise.all(active.map(tab => tab.evaluate(() => window.batch.resolve())));
    await page.getByPlaceholder("new-share").fill("responsive", { timeout: 3000 });
    assert(await page.evaluate(async () => (await fetch("/healthz", { signal: AbortSignal.timeout(5000) })).ok));
    await Promise.all(active.map(tab => tab.waitForFunction(() =>
      ![...document.querySelectorAll("button")].some(b => b.textContent.startsWith("Cancel upload:")))));
    for (const name of names) {
      assert.equal(await (await fetch(`${base}/${name}?__endpoint=files`)).text(), name);
    }
    await Promise.all(active.map(tab => tab.evaluate(() => { delete window.batch; })));
    console.log(count, "uploads across", width, "tabs passed");
  }
  await Promise.all(tabs.slice(1).map(tab => tab.close()));
  async function pause(tab, phase) {
    await tab.getByPlaceholder("file.txt").fill("sample.txt");
    await tab.evaluate(phase => {
      const send = window.fetch;
      window.fetch = async (url, options) => {
        if (options?.method !== "PUT" || !url.includes("/.upload-") ||
            (phase !== "create" && !url.includes("comp=range"))) return send(url, options);
        // Keep the page's native fetch path for the pagehide DELETE.
        const transfer = send(url, options);
        if (phase === "slice") void transfer.catch(() => {});
        else if (!(await transfer).ok) throw new Error(`Failed upload during ${phase}`);
        window.paused = new URL(url, location.href).href;
        return new Promise((_, reject) => options.signal?.addEventListener("abort", () => reject(options.signal.reason)));
      };
    }, phase);
    await tab.locator("input[type=file]").setInputFiles({ name: "sample.txt", mimeType: "text/plain", buffer: Buffer.alloc(4194305) });
    await tab.getByRole("button", { name: "Upload File", exact: true }).click();
    const url = await (await tab.waitForFunction(() => window.paused)).jsonValue();
    return url.replace("comp=range&", "");
  }
  const live = await pause(page, "slice");
  const exists = async url => (await fetch(url, { method: "HEAD" })).status;
  async function removed(orphan) {
    const deadline = Date.now() + 10000;
    while (await exists(orphan) === 200 && Date.now() < deadline) await delay(100);
    assert.equal(await exists(orphan), 404, "abandoned upload");
    assert.equal(await exists(original), 200);
  }
  for (const phase of ["create", "between", "slice"]) {
    const tab = await open();
    const closed = await pause(tab, phase);
    await tab.close({ runBeforeUnload: false });
    await removed(closed);
  }
  assert.equal(await exists(live), 200);
  await page.getByRole("button", { name: /Cancel upload/ }).click();
  await removed(live);
  console.log("Tab close, cancel and concurrent owner isolation passed");
}

async function run() {
  const [binary, storage] = process.argv.slice(2).map(p => path.resolve(p));
  const cwd = fs.mkdtempSync(path.resolve("storage-proof-"));
  const env = Object.fromEntries(Object.entries(process.env)
    .filter(([key]) => /^(path|systemroot|windir|comspec|pathext|localappdata)$/i.test(key)));
  Object.assign(env, { HOME: cwd, USERPROFILE: cwd, TMP: cwd, TEMP: cwd, TMPDIR: cwd });
  Object.assign(process.env, { TMP: cwd, TEMP: cwd, TMPDIR: cwd });
  let host, product, browser;
  try {
    host = await start(binary, ["--in-memory", "--no-identity"], env, cwd);
    const fetch = (url, options) => hostFetch(host, url, options);
    browser = await chromium.launch({ executablePath: process.env.BROWSER_EXE, timeout: 30000 });
    if (process.argv[4] === "wire") return await checkErrors(host, browser);
    const child = spawn(storage, ["serve", "--in-memory", "--memory-limit", "1073741824", "--shutdown-on-stdin-eof",
      "--port", "0", "--admin-port", "0", "--dfs-port", "0", "--file-port", "0",
      "--services", "blob,dfs,file", "--hns-accounts", "devstoreaccount1"],
    { cwd, env: { ...env, AZUNIVERSE_ADMIN_URL: host.admin, AZUNIVERSE_ADMIN_TOKEN_FILE: host.tokenFile,
      AZUIFER_ADMIN_TOKEN: randomBytes(32).toString("hex") }, stdio: ["pipe", "ignore", "ignore"] });
    product = { child, exited: once(child, "close") };
    const until = Date.now() + 30000;
    while (!(await (await fetch(`${host.admin}/discovery/services`)).json()).services.some(s => s.name === "azuifer")) {
      assert(Date.now() < until && child.exitCode === null, "Azuifer did not register");
      await delay(100);
    }
    console.log("Opening storage");
    const page = await (await browser.newContext()).newPage();
    const api = `${host.admin}/ui/api/explore/azuifer/devstoreaccount1`;
    let failure = false, count;
    await page.addInitScript(() => {
      // Reject one slice after a successful write. Do not intercept the
      // other uploads with Playwright (it buffers request bodies).
      const send = window.fetch;
      window.fetch = async (url, options) => {
        if (window.failSlice && /[?&](comp=(block|range)|action=append)&/.test(url)
            && --window.failSlice === 0) return new Response("slice rejected", { status: 400 });
        return send(url, options);
      };
    });
    page.on("request", r => { if (!r.url().startsWith(host.admin + "/")) failure = true; });
    page.on("response", r => {
      if (r.url().includes("comp=block&")) count++;
      if (r.status() >= 400 && r.request().method() !== "HEAD" && r.url().startsWith(api)) {
        console.log(r.request().method(), r.status(), new URL(r.url()).pathname);
      }
    });
    await page.goto(`${host.admin}/ui/#storage`, { waitUntil: "domcontentloaded" });
    await unlock(page, host);
    const button = name => page.getByRole("button", { name, exact: true });
    for (const [endpoint, resource, name, mib] of [
      ["files", "share", "file.txt", 5], ["dfs", "filesystem", "dir/file.json", 101],
      ["blob", "container", "blob-name.json", 257],
    ]) {
      if (process.argv[4] && endpoint !== process.argv[4]) continue;
      console.log("Testing", endpoint);
      await page.locator(`[data-tab="${endpoint === "blob" ? "blobs" : endpoint}"]`).click();
      const base = `test${endpoint}`;
      await page.getByPlaceholder(`new-${resource}`).fill(base);
      await button("Create").click();
      await page.locator(".item-row").getByText(base, { exact: true }).click();
      await page.locator(".item-row.selected").getByText(base, { exact: true }).waitFor();
      const input = page.getByPlaceholder(name);
      const target = `${api}/${base}/sample.txt?__endpoint=${endpoint}`;
      async function upload(value, reject = false, targetName = "sample.txt", expected = /Uploaded/) {
        await input.fill(targetName);
        await page.evaluate(reject => {
          document.getElementById("toast-region").replaceChildren();
          window.failSlice = reject ? 2 : 0;
        }, reject);
        if (typeof value === "string") {
          await page.locator("textarea").fill(value);
          await button("Upload Text/JSON").click();
        } else {
          await page.locator("input[type=file]").setInputFiles(value);
          await button("Upload File").click();
        }
        const result = page.locator(".toast").last();
        await result.waitFor({ timeout: 180000 });
        assert.match(await result.innerText(), reject ? /slice rejected/ : expected);
      }
      await upload("");
      await page.getByText("sample.txt", { exact: true }).click();
      await page.getByText("Empty file", { exact: true }).waitFor();
      await upload("original");
      const verify = endpoint === "dfs" && await checkLake(api, upload, page, fetch);
      const file = path.join(cwd, "sample.txt");
      const size = mib * 1024 * 1024;
      const fd = fs.openSync(file, "w");
      fs.writeSync(fd, Buffer.from("end"), 0, 3, size - 3);
      fs.closeSync(fd);
      const source = [file];
      if (endpoint === "blob") {
        await page.locator("input[type=file]").setInputFiles(source);
        const rejection = await page.evaluate(async () => {
          const { exploreCall } = await import("/ui/views/api.js");
          try {
            await exploreCall("azuifer", "devstoreaccount1/testblob/sample.txt", {
              endpoint: "blob", method: "PUT", headers: { "x-ms-blob-type": "BlockBlob" },
              body: document.querySelector("input[type=file]").files[0],
            });
          } catch (err) { return err.message; }
        });
        assert.match(rejection, /RequestBodyTooLarge|RequestEntityTooLarge/);
      }
      await upload(source, true);
      assert.equal(await (await fetch(target)).text(), "original");
      if (verify) await verify();
      count = 0;
      await upload(source);
      if (verify) await verify();
      const response = await fetch(target, { headers: { Range: `bytes=${size - 3}-${size - 1}` } });
      assert.equal(await response.text(), "end");
      assert.equal((await page.locator("tbody").innerText()).includes(".upload-"), false);
      if (endpoint === "blob") assert.equal(count, 33);
      console.log(endpoint, "empty preview, failed overwrite and", mib, "MiB replacement passed");
      if (endpoint === "files") await checkFiles(page, api, host, fetch);
    }
    assert(!failure);
  } finally {
    await browser?.close();
    await Promise.allSettled([stop(product), stop(host)]);
    fs.rmSync(cwd, { recursive: true, force: true });
  }
}

run().catch(error => { console.error(error); process.exitCode = 1; });
