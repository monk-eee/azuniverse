// Opt-in Chromium proof with the real loopback host and Azuifer.
const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const { once } = require("node:events");
const fs = require("node:fs");
const path = require("node:path");
const { setTimeout: delay } = require("node:timers/promises");
const { chromium } = require("playwright-core");
const { start, stop } = require("./azforge-browser/proof.cjs");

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
    console.log("Launching Chromium");
    browser = await chromium.launch({ executablePath: process.env.BROWSER_EXE, timeout: 30000 });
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
      console.log("Testing", endpoint);
      await page.locator(`[data-tab="${endpoint === "blob" ? "blobs" : endpoint}"]`).click();
      const base = `test${endpoint}`;
      await page.getByPlaceholder(`new-${resource}`).fill(base);
      await button("Create").click();
      await page.locator(".item-row").getByText(base, { exact: true }).click();
      await page.locator(".item-row.selected").getByText(base, { exact: true }).waitFor();
      const input = page.getByPlaceholder(name);
      const target = `${api}/${base}/sample.txt?__endpoint=${endpoint}`;
      async function upload(value, reject = false) {
        await input.fill("sample.txt");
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
        assert.match(await result.innerText(), reject ? /slice rejected/ : /Uploaded/);
      }
      await upload("");
      await page.getByText("sample.txt", { exact: true }).click();
      await page.getByText("Empty file", { exact: true }).waitFor();
      await upload("original");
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
      count = 0;
      await upload(source);
      const response = await fetch(target, { headers: { Range: `bytes=${size - 3}-${size - 1}` } });
      assert.equal(await response.text(), "end");
      assert.equal((await page.locator("tbody").innerText()).includes(".upload-"), false);
      if (endpoint === "blob") assert.equal(count, 33);
      console.log(endpoint, "empty preview, failed overwrite and", mib, "MiB replacement passed");
    }
    assert(!failure);
  } finally {
    await browser?.close();
    await Promise.allSettled([stop(product), stop(host)]);
    fs.rmSync(cwd, { recursive: true, force: true });
  }
}

run().catch(error => { console.error(error); process.exitCode = 1; });
