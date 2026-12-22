// Opt-in Chromium proof with the real loopback host and Azuifer.
const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const { once } = require("node:events");
const fs = require("node:fs");
const path = require("node:path");
const { setTimeout: delay } = require("node:timers/promises");
const { chromium } = require("playwright-core");
const { start, stop } = require("./azforge-browser/proof.cjs");

async function checkErrors(host, browser) {
  const server = require("node:http").createServer((req, res) => {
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
    const register = await fetch(`${host.admin}/discovery/register`, {
      method: "POST", headers: { "content-type": "application/json", "x-azuniverse-ui": "1" },
      body: JSON.stringify({ name: "azuifer", admin_url: url, endpoints: [{ name: "blob", port, url }] }),
    });
    assert(register.ok);
    await page.goto(`${host.admin}/ui/`);
    const submit = () => page.evaluate(async () => {
      const { exploreCall } = await import("/ui/views/api.js");
      try {
        await exploreCall("azuifer", "devstoreaccount1/files/example", {
          method: "PUT", endpoint: "blob", body: new Blob([new Uint8Array(8 * 1024 * 1024)]),
        });
      } catch (err) { return err.message; }
    });
    const reason = await submit();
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

async function checkLake(api, upload) {
  const path = `${api}/testdfs/sample.txt`;
  const call = async (endpoint, query, method, headers) => {
    const response = await fetch(`${path}?__endpoint=${endpoint}&${query}`, {
      method, headers: { "x-azuniverse-ui": "1", ...headers },
    });
    assert(response.ok, `${query}: ${response.status} ${await response.text()}`);
    return Object.fromEntries(response.headers);
  };
  // Exercise a file created through DFS, not just a blob seen through DFS.
  await call("dfs", "resource=file", "PUT");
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
  assert.equal(original[5], "application/octet-stream");
  await upload("updated");
  assert.deepEqual(await properties(), original);
  await upload("original");
  await upload("invalid", false, "missing/file.txt", /404|not found|does not exist/i);
  assert.equal((await fetch(`${api}/testdfs/missing/file.txt?__endpoint=dfs`)).status, 404);
  assert((await fetch(`${api}/testdfs/sub?resource=directory&__endpoint=dfs`, {
    method: "PUT", headers: { "x-azuniverse-ui": "1" },
  })).ok);
  await upload("nested", false, "sub/new.txt");
  const nested = await fetch(`${api}/testdfs/sub/new.txt?__endpoint=dfs`);
  assert.equal(await nested.text(), "nested");
  assert.equal(nested.headers.get("content-type"), "text/plain; charset=utf-8");
  return async () => assert.deepEqual(await properties(), original);
}

async function checkFiles(browser, page, api) {
  const base = `${api}/testfiles`;
  const original = `${base}/.upload-${"a".repeat(32)}?__endpoint=files`;
  assert((await fetch(original, { method: "PUT", headers: {
    "x-azuniverse-ui": "1", "x-ms-type": "file", "x-ms-content-length": "0",
  } })).ok);
  assert.equal((await fetch(original, { method: "PUT", headers: {
    "x-azuniverse-ui": "1", "x-azuniverse-stage": "create", "x-ms-content-length": "0",
  } })).status, 409);
  async function pause(tab) {
    if (tab !== page) {
      await tab.goto(page.url());
      await tab.locator('[data-tab="files"]').click();
    }
    await tab.getByPlaceholder("file.txt").fill("sample.txt");
    await tab.locator("textarea").fill("unfinished");
    const paused = Promise.withResolvers();
    await tab.route("**/*comp=range*", route => paused.resolve(route.request().url()), { times: 1 });
    await tab.getByRole("button", { name: "Upload Text/JSON" }).click();
    const url = await Promise.race([paused.promise, delay(15000, null, { ref: false })]);
    assert(url);
    return url.replace("comp=range&", "");
  }
  const live = await pause(page);
  const exists = async url => (await fetch(url, { method: "HEAD" })).status;
  async function removed(orphan) {
    const deadline = Date.now() + 10000;
    while (await exists(orphan) === 200 && Date.now() < deadline) await delay(100);
    assert.equal(await exists(orphan), 404, "abandoned upload");
    assert.equal(await exists(original), 200);
  }
  const tab = await browser.newPage();
  const closed = await pause(tab);
  await tab.close({ runBeforeUnload: false });
  await removed(closed);
  const processHost = await chromium.launchServer({ executablePath: process.env.BROWSER_EXE });
  let killed;
  try {
    const other = await chromium.connect(processHost.wsEndpoint());
    killed = await pause(await other.newPage());
  } finally {
    await processHost.kill();
  }
  await removed(killed);
  assert.equal(await exists(live), 200);
  await page.reload();
  await removed(live);
  console.log("Tab close, browser kill and concurrent owner isolation passed");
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
    browser = await chromium.launch({ executablePath: process.env.BROWSER_EXE, timeout: 30000 });
    if (process.argv[4] === "wire") return await checkErrors(host, browser);
    const child = spawn(storage, ["serve", "--in-memory", "--memory-limit", "1073741824", "--shutdown-on-stdin-eof",
      "--port", "0", "--admin-port", "0", "--dfs-port", "0", "--file-port", "0",
      "--services", "blob,dfs,file", "--hns-accounts", "devstoreaccount1"],
    { cwd, env: { ...env, AZUNIVERSE_ADMIN_URL: host.admin }, stdio: ["pipe", "ignore", "ignore"] });
    product = { child, exited: once(child, "close") };
    const until = Date.now() + 30000;
    while (!(await (await fetch(`${host.admin}/discovery/services`)).json()).services.some(s => s.name === "azuifer")) {
      assert(Date.now() < until && child.exitCode === null, "Azuifer did not register");
      await delay(100);
    }
    console.log("Opening storage");
    const page = await browser.newPage();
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
      if (r.status() >= 400 && r.url().startsWith(api)) console.log(r.request().method(), r.status(), new URL(r.url()).pathname);
    });
    await page.goto(`${host.admin}/ui/#storage`, { waitUntil: "domcontentloaded" });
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
      const verify = endpoint === "dfs" && await checkLake(api, upload);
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
      if (endpoint === "files") await checkFiles(browser, page, api);
    }
    assert(!failure);
  } finally {
    await browser?.close();
    await Promise.allSettled([stop(product), stop(host)]);
    fs.rmSync(cwd, { recursive: true, force: true });
  }
}

run().catch(error => { console.error(error); process.exitCode = 1; });
