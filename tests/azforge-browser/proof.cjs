// Opt-in ADR-0014 proof. Requires Node 22+, playwright-core (tested 1.58.2)
// on NODE_PATH, Git, curl, uv and offline Python 3.12+. Set BROWSER_EXE for
// an existing Chromium and UV_EXE if uv isn't on PATH. No downloads.
// node proof.cjs <azuniverse> <azforge> <client proof.py> <external evidence dir>
const { spawn, execFileSync } = require("node:child_process");
const { randomBytes } = require("node:crypto");
const { once } = require("node:events");
const fs = require("node:fs");
const path = require("node:path");
const { createInterface } = require("node:readline");
const { setTimeout: delay } = require("node:timers/promises");
const { chromium } = require("playwright-core");

let stage = "preflight";
function check(ok) {
  if (!ok) throw Error(stage);
}

function local(url, tls = false) {
  check(/^https?:\/\/127\.0\.0\.1:[1-9]\d*\/?$/.test(url));
  check(new URL(url).protocol === (tls ? "https:" : "http:"));
  return new URL(url).origin;
}

async function start(binary, args, env, cwd) {
  const child = spawn(binary, ["serve", "--shutdown-on-stdin-eof", "--admin-port", "0", ...args],
    { env, cwd, stdio: ["pipe", "pipe", "ignore"] });
  const exited = once(child, "close");
  const lines = createInterface({ input: child.stdout });
  const timeout = setTimeout(() => child.kill(), 120000);
  try {
    let admin, tokenFile;
    for await (const line of lines) {
      if (line.startsWith("admin: ")) admin = local(line.slice(7));
      if (line.startsWith("admin token file: ")) tokenFile = line.slice(18);
      if (line === "ready" && admin) {
        const token = tokenFile ? fs.readFileSync(tokenFile, "utf8").trim() : env.AZUNIVERSE_ADMIN_TOKEN;
        return { child, exited, admin, tokenFile, token };
      }
      if (line.startsWith("{") && env.AZUNIVERSE_ADMIN_URL) {
        const info = JSON.parse(line);
        return { child, exited, admin: local(info.admin), git: local(info.git, args.includes("--tls-generate")),
          token: env.AZFORGE_ADMIN_TOKEN };
      }
    }
    throw Error(stage);
  } catch (error) {
    child.kill();
    await exited;
    throw error;
  } finally {
    clearTimeout(timeout);
    child.stdout.resume();
  }
}

function hostFetch(host, url, options = {}) {
  if (new URL(url, host.admin).origin !== host.admin) throw Error("not the host admin origin");
  const headers = new Headers(options.headers);
  if (host.token) headers.set("authorization", `Bearer ${host.token}`);
  return fetch(new URL(url, host.admin), { ...options, headers, redirect: "error" });
}

async function unlock(page, host) {
  if (!host.token) return;
  await page.getByLabel("Admin token").fill(host.token);
  await page.getByRole("button", { name: "Unlock Workbench" }).click();
}

async function stop(service) {
  if (!service) return;
  const timeout = setTimeout(() => service.child.kill(), 15000);
  try {
    service.child.stdin.end();
    const [status] = await service.exited;
    check(status === 0);
  } finally {
    clearTimeout(timeout);
  }
}

async function registered(host, product) {
  const deadline = Date.now() + 25000;
  do {
    const response = await hostFetch(host, "/discovery/services",
      { redirect: "error", signal: AbortSignal.timeout(3000) });
    const service = (await response.json()).services.find(s => s.name === "azforge");
    if (!product && !service) return;
    if (product && service && local(service.admin_url) === product.admin &&
        service.endpoints.some(e => e.name === "git" && local(e.url, product.git.startsWith("https:")) === product.git)) return;
    await delay(200);
  } while (Date.now() < deadline);
  throw Error(stage);
}

async function run() {
  const combined = process.env.AZFORGE_COMBINED_PROOF;
  if (combined) check(["http", "https"].includes(combined));
  const files = process.argv.slice(2).map(p => path.resolve(p));
  const output = files.pop();
  check(files.length === (combined ? 2 : 3));
  const [hostPath, forgePath, clientPath] = files;
  for (const file of files) check(fs.statSync(file).isFile());
  const evidence = path.join(output, `browser-${Date.now()}`);
  const work = path.join(evidence, "work");
  fs.mkdirSync(path.join(work, "scripts"), { recursive: true, mode: 0o700 });
  const env = Object.fromEntries(Object.entries(process.env)
    .filter(([key]) => /^(path|systemroot|windir|comspec|pathext|localappdata)$/i.test(key)));
  Object.assign(env, { HOME: work, USERPROFILE: work, TMP: work, TEMP: work, TMPDIR: work,
    UV_CACHE_DIR: path.join(work, "uv"), GIT_CONFIG_NOSYSTEM: "1",
    GIT_CONFIG_GLOBAL: path.join(work, "empty.gitconfig"), GIT_TERMINAL_PROMPT: "0" });
  Object.assign(process.env, { TMP: work, TEMP: work, TMPDIR: work });
  let host, product, browser;
  try {
    // Snapshots avoid locking workers' binaries and keep the client's checkout out of Git.
    const hostBin = path.join(work, path.basename(hostPath));
    const forgeBin = path.join(work, path.basename(forgePath));
    const client = path.join(work, "scripts", "proof.py");
    fs.copyFileSync(hostPath, hostBin);
    fs.copyFileSync(forgePath, forgeBin);
    if (clientPath) fs.copyFileSync(clientPath, client);
    stage = "host startup";
    host = await start(hostBin, ["--identity-port", "0", "--in-memory"], env, work);
    const config = [];
    let imported;
    if (combined) {
      stage = "combined repository fixture";
      imported = require("./combined.cjs").prepare(work, env, combined);
      config.push(...imported.args);
    } else if (process.env.AZFORGE_IMPORT_PROOF) {
      stage = "bare repository fixture";
      imported = require("./import.cjs").prepare(work, env);
      config.push("--config", imported.catalog);
    } else if (process.env.AZFORGE_CATALOG_PROOF) {
      const file = path.join(work, "catalog.toml");
      fs.writeFileSync(file, `
[[github]]
owner="fern"
installation=17
repositories=[${Array.from({ length: 101 }, (_, i) => `{name="guide-${i}"}`).join(",")}]
[[azure]]
organization="garden"
project="web"
repositories=[{name="guide-0"}]
`);
      config.push("--config", file);
    }
    const launch = async () => {
      stage = "product startup";
      product = await start(forgeBin, ["--port", "0", "--data-dir", path.join(work, "data"), ...config],
        { ...env, AZUNIVERSE_ADMIN_URL: host.admin, AZUNIVERSE_ADMIN_TOKEN_FILE: host.tokenFile,
          AZFORGE_ADMIN_TOKEN: randomBytes(32).toString("hex") }, work);
      stage = "registration";
      await registered(host, product);
    };
    await launch();
    stage = "browser startup";
    browser = await chromium.launch({ executablePath: process.env.BROWSER_EXE, env });
    const page = await browser.newPage({ viewport: { width: 1440, height: 920 }, serviceWorkers: "block" });
    await page.context().grantPermissions(["clipboard-read", "clipboard-write"], { origin: host.admin });
    page.setDefaultTimeout(20000);
    let invalid = false;
    page.on("pageerror", () => { invalid = true; });
    await page.route("**/*", route => {
      if (new URL(route.request().url()).origin === host.admin) return route.continue();
      invalid = true;
      return route.abort();
    });
    const button = name => page.getByRole("button", { name, exact: true });
    const panel = page.locator(".forge");
    const source = panel.locator("pre");
    async function visibleSource() {
      const lines = source.locator("[data-index]");
      await lines.first().waitFor({ state: "attached" });
      return (await lines.allTextContents()).join("\n");
    }
    const repo = page.getByRole("combobox", { name: "Repository" });
    const branch = page.getByRole("combobox", { name: "Branch or tag" });
    const shot = async (name, fullPage = false) => {
      check(!invalid && !/authorization:|bearer |-----BEGIN|azforge-(app|writer|reader)|https?:\/\/[^/\s]+@/i
        .test(await page.locator("body").innerText()));
      check(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
      await page.screenshot({ path: path.join(evidence, `${name}.png`), fullPage, animations: "disabled" });
    };
    stage = "native explorer";
    await page.goto(`${host.admin}/ui/#azforge`);
    await unlock(page, host);
    await page.getByText("Git Explorer", { exact: true }).first().waitFor();
    await repo.waitFor();
    if (imported) {
      const restart = async () => {
        await stop(product);
        product = null;
        await registered(host, null);
        await page.getByText("Azforge is offline", { exact: true }).waitFor();
        await launch();
        await repo.waitFor();
        return product.git;
      };
      const results = await imported.exercise({ page, panel, branch, repo, button, visibleSource, shot,
        origin: product.git, restart,
        step: name => { stage = name; console.log(name); } });
      if (combined) {
        const report = JSON.stringify({ browser: browser.version(), protocol: combined, results, evidence });
        fs.writeFileSync(path.join(evidence, "results.json"), report);
        console.log(report);
      }
      return;
    }
    if (config.length) {
      stage = "repository search and paging";
      await page.setViewportSize({ width: 320, height: 844 });
      const search = page.getByRole("searchbox", { name: "Find repositories" });
      const find = async value => {
        await search.fill(value);
        await search.press("Enter");
      };
      await find("GUIDE-");
      const next = Promise.withResolvers();
      await page.route(url => url.origin === host.admin && url.pathname.endsWith("/explorer/repos")
        && url.searchParams.has("cursor"), route => next.resolve(route), { times: 1 });
      await button("Next repositories").press("Enter");
      await search.focus();
      const pending = await Promise.race([next.promise, delay(20000, null, { ref: false })]);
      check(pending);
      await pending.continue();
      await button("Previous repositories").waitFor();
      check(await search.evaluate(node => node === document.activeElement));
      check(await repo.locator("option").count() === 2);
      const groups = await repo.locator("optgroup").evaluateAll(nodes => nodes.map(node => node.label));
      check(groups.join("|") === "GitHub · fern|Azure Repos · garden/web");
      await repo.press("End");
      await panel.locator("strong").filter({ hasText: "Azure Repos · garden/web/guide-0" }).waitFor();
      await shot("catalog");
      await button("Previous repositories").press("Enter");
      await button("Next repositories").waitFor();
      check(await repo.locator("option").count() === 100);
      await find("garden/web");
      await repo.waitFor();
      check(await repo.locator("option").count() === 1);
      await find("no-such-repository");
      await panel.getByRole("status").filter({ hasText: "No matches." }).waitFor();
      check(await repo.count() === 0);
      console.log("Repository search and paging passed");
      return;
    }
    const results = [];
    for (const [provider, label, remote] of [
      ["github", "GitHub · octo/docs", "/octo/docs.git"],
      ["azure", "Azure Repos · acme/site/docs", "/acme/site/_git/docs"],
    ]) {
      stage = `${provider} seed`;
      await repo.selectOption({ label });
      stage = `${provider} clone URL`;
      await panel.getByText(product.git + remote, { exact: true }).waitFor();
      await button("Copy clone URL").click();
      await page.waitForFunction(async expected => await navigator.clipboard.readText() === expected,
        product.git + remote);
      stage = `${provider} preview`;
      await branch.selectOption({ label: "Branch · preview" });
      await button("README.md").press("Enter");
      check(await visibleSource() === "# Preview\n");
      await button("Back").press("Enter");
      await button("docs/").press("Enter");
      await button("index.md").press("Enter");
      check(await visibleSource() === "# Documentation");
      await shot(`${provider}-nested`);
      await branch.selectOption({ label: "Branch · main" });
      await button("README.md").press("Enter");
      check(await visibleSource() === "# Azforge\n");
      await page.keyboard.press("Tab");
      check(await button("Back").evaluate(node => node === document.activeElement));
      await page.keyboard.press("Enter");
      await button("README.md").waitFor();
      await shot(`${provider}-seed`);
      stage = `${provider} client push`;
      const python = (...args) => execFileSync(process.env.UV_EXE || "uv",
        ["run", "--offline", "--no-project", "python", ...args],
        { env, cwd: work, timeout: 90000, stdio: ["ignore", "pipe", "ignore"] });
      const receipt = JSON.parse(python(client, "push", "--port", new URL(product.git).port,
        "--provider", provider));
      const { commit, marker } = receipt;
      check(receipt.provider === provider && /^[a-f0-9]{40}$/.test(commit) &&
        new RegExp(`^Azforge ${provider} [a-f0-9]{32}$`).test(marker));
      stage = `${provider} tag push`;
      // The fixture has no tags. Use the same client's scoped Git transport to tag the seed.
      const seed = python("-c", `
from pathlib import Path
import sys
from scripts.proof import credentials, git_client, isolated_env
base, provider = sys.argv[1:]
root = Path.cwd()
env = isolated_env(root)
remote, token = credentials(env, base, provider, app="azforge-app")
checkout = root / provider
git = git_client(env, token, checkout)
git("clone", "--branch", "main", remote, str(checkout), cwd=root)
git("push", "origin", "HEAD^:refs/tags/browser-seed")
print(git("rev-parse", "HEAD^").decode().strip())
`, product.git, provider).toString().trim();
      check(/^[a-f0-9]{40}$/.test(seed) && seed !== commit);
      stage = `${provider} refresh`;
      await button("Refresh").press("Enter");
      await panel.getByText(commit, { exact: true }).waitFor();
      await button("README.md").waitFor();
      // Complete the tree load between focusing Diff and pressing Enter.
      const tree = Promise.withResolvers();
      await page.route(url => url.origin === host.admin && url.pathname.endsWith("/tree"),
        route => tree.resolve(route), { times: 1 });
      await panel.getByRole("button", { name: new RegExp(commit.slice(0, 8)) }).press("Enter");
      stage = `${provider} diff keyboard focus`;
      const diff = button("Diff");
      await diff.focus();
      const route = await Promise.race([tree.promise, delay(20000, null, { ref: false })]);
      check(route);
      await route.continue();
      await button("README.md").waitFor();
      check(await diff.evaluate(node => node === document.activeElement));
      stage = `${provider} diff`;
      await page.keyboard.press("Enter");
      const lines = (await visibleSource()).split("\n");
      check(lines.includes("-# Azforge") && lines.includes(`+# ${marker}`));
      await shot(`${provider}-diff`);
      stage = `${provider} file`;
      await button("Files").press("Enter");
      await button("README.md").press("Enter");
      check(await visibleSource() === `# ${marker}\n`);
      await shot(`${provider}-file`);
      stage = `${provider} tag selection`;
      await branch.selectOption({ label: "Tag · browser-seed" });
      await panel.getByText(seed, { exact: true }).waitFor();
      await button("README.md").press("Enter");
      check(await visibleSource() === "# Azforge\n");
      await shot(`${provider}-tag`);
      await branch.selectOption({ label: "Branch · main" });
      await panel.getByText(commit, { exact: true }).waitFor();
      results.push({ provider, label, commit, marker, seed });
    }
    stage = "deregistration and offline";
    await stop(product);
    product = null;
    await registered(host, null);
    await page.getByText("Azforge is offline", { exact: true }).waitFor();
    check(await source.count() === 0);
    await shot("offline");
    await launch();
    stage = "automatic reconnect";
    await repo.waitFor();
    await button("Toggle navigation").click();
    for (const { provider, label, commit, marker } of results) {
      stage = `${provider} restart persistence`;
      await repo.selectOption({ label });
      await panel.getByText(commit, { exact: true }).waitFor();
      await button("README.md").press("Enter");
      check(await visibleSource() === `# ${marker}\n`);
      for (const width of [390, 320]) {
        stage = `${provider} mobile ${width}`;
        await page.setViewportSize({ width, height: 844 });
        await page.evaluate(() => window.scrollTo({ top: 0, behavior: "instant" }));
        const title = page.getByText("Git Explorer", { exact: true }).first();
        check(await title.evaluate(node => {
          const { x, y, height } = node.getBoundingClientRect();
          return scrollY === 0 && node.contains(document.elementFromPoint(x + 2, y + height / 2));
        }));
        await shot(`${provider}-restart-${width}`, true);
        check(await source.evaluate(node => node.clientWidth >= innerWidth / 2));
      }
    }
    stage = "large repository push";
    execFileSync(process.env.UV_EXE || "uv", ["run", "--offline", "--no-project", "python",
      "-", new URL(product.git).port], { env, cwd: work, timeout: 90000, stdio: ["pipe", "ignore", "ignore"],
      input: fs.readFileSync(path.join(__dirname, "scale.py")) });
    stage = "large ref picker";
    const response = await hostFetch(product, "/explorer/repos/gh-docs/refs");
    stage = `Azforge first refs page (HTTP ${response.status})`;
    check(response.ok);
    const first = await response.json();
    check(first.nextCursor && first.branches.length + first.tags.length === 100);
    stage = `large ref picker (${first.branches.length} branches, ${first.tags.length} tags, cursor: ${!!first.nextCursor})`;
    await repo.selectOption({ label: results[0].label });
    await button("large.txt").waitFor();
    check(await branch.inputValue() === "Branch · main");
    await button("Load more branches and tags").press("Enter");
    await button("Load more branches and tags").waitFor({ state: "hidden" });
    await branch.selectOption({ label: "Tag · test-59" });
    await button("large.txt").waitFor();
    check(await branch.locator("option").count() === 124);
    const tagLookup = page.waitForResponse(r => new URL(r.url()).searchParams.get("tag") === "test-59");
    await button("Refresh").click();
    await tagLookup;
    await button("large.txt").waitFor();
    check(await branch.inputValue() === "Tag · test-59");
    await button("Load more branches and tags").click();
    await button("Load more branches and tags").waitFor({ state: "hidden" });
    check(await branch.locator("option").count() === 124);
    const longRef = `Branch · ${"x".repeat(120)}`;
    await branch.selectOption({ label: longRef });
    check(await panel.locator("div.small").filter({ hasText: longRef }).isVisible());
    await button("large.txt").waitFor();
    await shot("scale-history");
    stage = "paged history";
    const history = panel.locator(".forge-history");
    const tip = await panel.locator(".panel-box code").last().textContent();
    for (let i = 0; i < 4; i++) await button("Load more commits").click();
    await button("Load more commits").waitFor({ state: "hidden" });
    await history.evaluate(node => { node.scrollTop = node.scrollHeight; });
    await history.getByRole("button", { name: /^00000/ }).waitFor();
    check(await history.locator("button").count() < 50);
    check(await panel.locator(".panel-box code").last().textContent() === tip);
    stage = "large diff";
    await button("Diff").click();
    await source.locator(".added").first().waitFor();
    await source.evaluate(node => { node.scrollTop = node.scrollHeight; });
    await source.locator(".added").filter({ hasText: /^\+end$/ }).waitFor();
    check(await source.locator("[data-index]").count() < 100);
    await shot("scale-diff");
    await button("Files").click();
    stage = "deep tree";
    for (const dir of "abcd") await button(`${dir}/`).click();
    for (let i = 0; i < 3; i++) await button("Load more entries").click();
    await button("Load more entries").waitFor({ state: "hidden" });
    await button("299.txt").waitFor();
    check(await panel.locator(".forge-row.mono").count() === 301);
    await button("z".repeat(120)).click();
    check(await visibleSource() === "last file");
    await shot("scale-file");
    await button("Back").click();
    stage = "binary file";
    await button("Files").click();
    await button("binary.bin").click();
    await panel.getByRole("alert").getByText("Only UTF-8 text can be previewed.", { exact: true }).waitFor();
    await shot("binary");
    await button("Back").click();
    stage = "split text line";
    await button("oversize.txt").click();
    await button("Load more file").click();
    await button("Load more file").waitFor({ state: "hidden" });
    await page.waitForFunction(() => document.querySelector(".forge pre").textContent.length === 262145);
    check(await visibleSource() === "x".repeat(262145));
    const report = JSON.stringify({ browser: browser.version(), results, evidence });
    fs.writeFileSync(path.join(evidence, "results.json"), report);
    console.log(report);
  } finally {
    const closed = await Promise.allSettled([browser?.close(), stop(product)]);
    try {
      await stop(host);
    } finally {
      fs.rmSync(work, { recursive: true, force: true, maxRetries: 5 });
    }
    check(closed.every(item => item.status === "fulfilled"));
  }
}

module.exports = { start, stop, hostFetch, unlock };
if (require.main === module) run().catch(error => {
  // Never print process output, DOM snapshots, or Playwright diagnostics.
  const line = error.stack?.match(/(?:proof|import)\.cjs:(\d+)/)?.[1];
  console.error(`Failed: ${stage} (${error.name}, line ${line})`);
  process.exitCode = 1;
});
