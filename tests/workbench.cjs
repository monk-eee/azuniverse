// Opt-in Chromium proof: node tests/workbench.cjs <host> [baseline host]
const assert = require("node:assert/strict");
const path = require("node:path");
const { cpus } = require("node:os");
const { setTimeout: delay } = require("node:timers/promises");
const { chromium } = require("playwright-core");
const { start, stop } = require("./azforge-browser/proof.cjs");

async function screen(browser, origin, mode, exercise) {
  const page = await browser.newPage({ serviceWorkers: "block" });
  try {
    let invalid = false;
    page.on("pageerror", () => { invalid = true; });
    await page.route("**/*", route => {
      if (new URL(route.request().url()).origin === origin) return route.continue();
      invalid = true;
      return route.abort();
    });
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Network.enable");
    await cdp.send("Network.setCacheDisabled", { cacheDisabled: true });
    if (mode === "cpu") await cdp.send("Emulation.setCPUThrottlingRate", { rate: 4 });
    if (mode === "link") await cdp.send("Network.emulateNetworkConditions", {
      offline: false, latency: 150, downloadThroughput: 125000, uploadThroughput: 62500,
    });

    // Use the browser's navigation clock, not the time taken by the test driver.
    await page.addInitScript(() => {
      function check() {
        const refresh = document.querySelector("#workspace .view-actions button:last-child");
        if (refresh?.textContent === "Refresh" && !refresh.disabled && refresh.offsetWidth
            && document.querySelector("#workspace .kpi-val") && document.querySelector(".card-grid")) {
          requestAnimationFrame(() => { window.firstFleet = performance.now(); });
        } else requestAnimationFrame(check);
      }
      requestAnimationFrame(check);
    });
    await page.goto(`${origin}/ui/`);
    await page.waitForFunction(() => window.firstFleet);
    const time = await page.evaluate(() => Math.round(window.firstFleet));
    if (exercise) await exercise(page, origin);
    else {
      await page.locator('[data-view="traces"]').press("Enter");
      await page.getByPlaceholder(/^Product/).waitFor();
    }
    assert(!invalid, "unexpected page error or cross-origin request");
    return time;
  } finally {
    await page.close();
  }
}

async function focus(page, origin) {
  const button = name => page.getByRole("button", { name, exact: true });
  const local = pathname => url => url.origin === origin && url.pathname === pathname;
  const held = async route => {
    const request = await Promise.race([route.promise, delay(20000, null, { ref: false })]);
    assert(request, "expected request did not arrive");
    return request;
  };
  const settle = () => page.evaluate(() => new Promise(resolve =>
    requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  const refresh = Promise.withResolvers();
  await page.route(local("/ui/api/fleet"), route => refresh.resolve(route), { times: 1 });
  await button("Refresh").press("Enter");
  const fleet = await held(refresh);
  const traces = local("/ui/api/traces");
  const rows = { entries: [{ method: "GET", path: "/sample", status: 200 }] };
  await page.route(traces, route => route.fulfill({ json: rows }));
  await page.locator('[data-view="traces"]').press("Enter");
  const input = page.getByPlaceholder(/^Product/);
  await input.focus();
  const clock = page.waitForResponse(response => local("/clock")(new URL(response.url())));
  await fleet.continue();
  await (await clock).finished();
  await settle();
  assert(await page.evaluate(() => document.activeElement.placeholder?.startsWith("Product")),
    "late Fleet refresh replaced the Trace filter");

  const delayed = Promise.withResolvers();
  await page.route(traces, route => delayed.resolve(route), { times: 1 });
  await button("Refresh").press("Enter");
  const request = await held(delayed);
  const row = page.getByRole("row").filter({ hasText: "/sample" });
  await row.focus();
  const response = page.waitForResponse(response => traces(new URL(response.url())));
  await request.fulfill({ json: { entries: [] } });
  await (await response).finished();
  await settle();
  assert(await page.evaluate(() => document.activeElement.tagName === "TR"),
    "late trace refresh discarded the focused row");
  await page.keyboard.press("Enter");
  await button("Copy redacted curl").waitFor();
}

async function refs(page, origin) {
  const sha = "a".repeat(40), old = "b".repeat(40);
  const local = url => url.origin === origin;
  const service = { name: "azforge", ready: true, admin_url: origin, endpoints: [] };
  await page.route(url => local(url) && url.pathname === "/ui/api/fleet",
    route => route.fulfill({ json: { services: [service] } }));
  const branches = Array.from({ length: 100 }, (_, i) => ({ name: `a${i}`, sha }));
  let expired = false, deleted = false, lookups = 0;
  await page.route(url => local(url) && url.pathname.startsWith("/ui/api/explore/azforge/"), route => {
    const { pathname, searchParams: params } = new URL(route.request().url());
    const respond = json => route.fulfill({ json });
    if (pathname.endsWith("/repos")) return respond({ repos: [{
      id: "one", provider: "github", owner: "test", name: "one", defaultBranch: "main", permissions: [],
    }] });
    if (pathname.endsWith("/refs")) {
      if (params.has("branch")) return respond({ branches: params.get("branch") === "gone" && deleted
        ? [] : [{ name: params.get("branch"), sha }], tags: [] });
      if (params.has("tag")) {
        lookups++;
        return respond({ branches: [], tags: [{ name: params.get("tag"), sha }] });
      }
      if (!params.has("cursor")) return respond({ branches, tags: [], nextCursor: "more" });
      if (expired) return route.fulfill({ status: 409, json: {} });
      return respond({ branches: [{ name: "main", sha }, { name: "gone", sha }], tags: [{ name: "release", sha }] });
    }
    if (pathname.endsWith("/commits")) return respond({ commits: [{ sha, subject: "new" }, { sha: old, subject: "older" }] });
    return respond({ entries: [] });
  });
  await page.locator('[data-view="azforge"]').press("Enter");
  const ref = page.getByRole("combobox", { name: "Branch or tag" });
  assert.equal(await ref.inputValue(), "Branch · main");
  const next = page.getByRole("button", { name: "Load more branches and tags" });
  await next.click();
  await ref.selectOption("Tag · release");
  assert.equal(await ref.locator("option", { hasText: "Branch · main" }).count(), 1);
  await page.locator('[title="older"]').click();
  await page.getByText(old, { exact: true }).waitFor();
  expired = true;
  const search = page.getByRole("searchbox");
  for (const action of [page.getByRole("button", { name: "Refresh", exact: true }), next]) {
    const request = page.waitForResponse(r => new URL(r.url()).searchParams.get("tag") === "release");
    if (action === next) await search.fill("partial");
    await action.click();
    await request;
    await page.getByText(old, { exact: true }).waitFor();
    assert.equal(await ref.inputValue(), "Tag · release");
    if (action === next) assert.equal(await search.inputValue(), "partial");
  }
  assert.equal(lookups, 2);
  expired = false;
  await next.click();
  await ref.selectOption("Branch · gone");
  deleted = true;
  const lookup = page.waitForResponse(r => new URL(r.url()).searchParams.get("branch") === "gone");
  await page.getByRole("button", { name: "Refresh", exact: true }).click();
  await lookup;
  assert.equal(await ref.inputValue(), "Branch · main");
}

function cpu() {
  const ticks = cpus().map(core => core.times);
  return [ticks.reduce((sum, t) => sum + t.idle, 0),
    ticks.reduce((sum, t) => sum + Object.values(t).reduce((a, b) => a + b), 0)];
}

async function run() {
  const hosts = [];
  const browser = await chromium.launch({ executablePath: process.env.BROWSER_EXE });
  try {
    console.log("Chromium", browser.version());
    for (const binary of process.argv.slice(2, 4)) {
      hosts.push(await start(path.resolve(binary), ["--in-memory", "--no-identity"], process.env, process.cwd()));
    }
    assert(hosts.length, "specify the host binary");
    await screen(browser, hosts[0].admin, "cold", focus);
    await screen(browser, hosts[0].admin, "cold", refs);
    console.log("Delayed Fleet and Trace focus checks passed");
    for (const mode of ["cold", "cpu", "link"]) {
      const samples = hosts.map(() => []);
      const [idle, ticks] = cpu();
      for (let i = 0; i < 7; i++) {
        const order = hosts.map((_, index) => index);
        for (const index of i % 2 ? order.reverse() : order) {
          samples[index].push(await screen(browser, hosts[index].admin, mode));
        }
      }
      const [endIdle, endTicks] = cpu();
      console.log(mode, "system CPU %", Math.round(100 * (1 - (endIdle - idle) / (endTicks - ticks))));
      samples.forEach((times, i) => console.log(i ? "baseline" : "candidate",
        "ms", times.join(", "), "median", times.toSorted((a, b) => a - b)[3]));
    }
  } finally {
    await browser.close();
    await Promise.all(hosts.map(stop));
  }
}

run().catch(error => {
  console.error(error.name, error.code === "ERR_ASSERTION" ? error.message : "Workbench proof failed",
    error.stack?.match(/workbench\.cjs:\d+/)?.[0]);
  process.exitCode = 1;
});
