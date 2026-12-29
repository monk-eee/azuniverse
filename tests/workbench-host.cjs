// Opt-in: workbench.test must resolve to 127.0.0.1 on the test machine.
const assert = require("node:assert/strict");
const { resolve } = require("node:path");
const { lookup } = require("node:dns/promises");
const { chromium, firefox, webkit } = require("playwright-core");
const { start, stop, unlock } = require("./azforge-browser/proof.cjs");

const name = "workbench.test";

async function check(browser, remote) {
  const args = ["--in-memory", "--no-identity", "--allow-admin-host", name];
  if (remote) args.push("--ui-allow-remote");
  const host = await start(resolve(process.argv[2]), args, process.env, process.cwd());
  try {
    const page = await browser.newPage();
    const origin = `http://${name}:${new URL(host.admin).port}`;
    const refused = await page.goto(`${origin}/status`);
    assert.equal(refused.status(), 401);
    assert.match(refused.headers()["www-authenticate"], /^Bearer /);
    assert.equal((await page.goto(`${origin}/readyz`)).status(), 200);
    const response = await page.goto(`${origin}/ui`);
    if (remote) {
      assert.equal(response.status(), 200);
      await unlock(page, host);
      await page.getByRole("heading", { name: "Fleet Overview" }).waitFor();
      await page.locator("#workspace .kpi-val").first().waitFor();
    } else {
      assert.equal(response.status(), 403);
      const message = await page.locator("body").innerText();
      assert(message.includes(`azuniverse serve --allow-admin-host ${name} --ui-allow-remote`));
    }
    await page.close();
  } finally {
    await stop(host);
  }
}

async function run() {
  const addresses = await lookup(name, { all: true });
  assert(addresses.length && addresses.every(({ address }) => address === "127.0.0.1"));
  for (const engine of [chromium, firefox, webkit]) {
    const browser = await engine.launch();
    try {
      await check(browser, false);
      await check(browser, true);
      console.log(engine.name(), browser.version(), "passed");
    } finally {
      await browser.close();
    }
  }
}

run().catch(error => {
  console.error(error.name, error.stack?.match(/workbench-host\.cjs:\d+/)?.[0]);
  process.exitCode = 1;
});
