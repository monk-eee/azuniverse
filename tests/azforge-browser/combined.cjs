const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");

// Request the documented installation grant directly, without a source checkout or SDK.
async function installationToken(origin, ca) {
  const transport = ca ? require("node:https") : require("node:http");
  const body = JSON.stringify({ repositories: ["guide"], permissions: { contents: "write" } });
  const token = await new Promise((resolve, reject) => {
    const req = transport.request(`${origin}/app/installations/17/access_tokens`, {
      ca, method: "POST", headers: {
        Authorization: "Bearer azforge-app", "Content-Type": "application/json",
        "Content-Length": Buffer.byteLength(body),
      },
    }, res => {
      let data = "";
      res.setEncoding("utf8").on("data", chunk => {
        data += chunk;
        if (data.length > 65536) res.destroy(new Error("oversize grant"));
      }).on("error", reject).on("end", () => {
        if (res.statusCode === 201) resolve(data);
        else reject(new Error("grant failed"));
      });
    });
    req.on("error", reject).setTimeout(10000, () => req.destroy()).end(body);
  });
  const grant = JSON.parse(token);
  assert(grant.token && grant.permissions.contents === "write");
  return grant.token;
}

function prepare(work, env, protocol) {
  const git = (cwd, args, token, input) => {
    const auth = token ? {
      GIT_ALLOW_PROTOCOL: protocol, GIT_CONFIG_COUNT: "1", GIT_CONFIG_KEY_0: "http.extraHeader",
      GIT_CONFIG_VALUE_0: `Authorization: Basic ${Buffer.from(`x-access-token:${token}`).toString("base64")}`,
      ...(protocol === "https" ? { GIT_SSL_CAINFO: trust } : {}),
    } : {};
    const tls = protocol === "https" && process.platform === "win32" ? ["-c", "http.sslBackend=openssl"] : [];
    return execFileSync("git", [...tls, "-c", "http.followRedirects=false", "-c", "core.autocrlf=false", ...args], {
      cwd, env: { ...env, ...auth }, timeout: 90000, input, stdio: ["pipe", "pipe", "pipe"],
    }).toString().trim();
  };
  const trust = path.join(work, "trust.pem");
  const catalog = path.join(work, "azforge.toml");
  const args = ["--config", catalog];
  if (protocol === "https") args.push("--tls-generate", "--tls-self-signed", "--tls-export", trust);
  fs.writeFileSync(catalog, `[[github]]
owner = "fern"
installation = 17
repositories = [{name = "guide", bare = "guide.git"}]
[[azure]]
organization = "garden"
project = "web"
repositories = [{name = "guide", folder = "pages"}]
`);
  fs.mkdirSync(path.join(work, "pages", "docs"), { recursive: true });
  const file = "docs/start.md";
  fs.writeFileSync(path.join(work, "pages", file), "Folder guide\n");
  git(work, ["init", "--bare", "--initial-branch=main", "--object-format=sha1", "guide.git"]);
  // The next push makes exactly two full history pages.
  let stream = "";
  for (let i = 1; i <= 99; i++) {
    const subject = `Revision ${i}`;
    const text = `Bare guide ${i}\n`;
    stream += `commit refs/heads/main\ncommitter Fixture <fixture@example.invalid> ${1700200000 + i} +0000\n`
      + `data ${subject.length}\n${subject}\nM 100644 inline ${file}\ndata ${text.length}\n${text}\n`;
  }
  const bare = path.join(work, "guide.git");
  git(bare, ["fast-import", "--quiet"], null, stream);
  const root = git(bare, ["rev-list", "--max-parents=0", "main"]);
  const items = [
    { name: "github", key: "Home", remote: "/fern/guide.git", seed: "Bare guide 99" },
    { name: "azure", key: "End", remote: "/garden/web/_git/guide", seed: "Folder guide" },
  ];

  async function exercise({ page, panel, branch, repo, button, visibleSource, shot, origin, restart, step }) {
    const ca = protocol === "https" ? fs.readFileSync(trust) : undefined;
    step("GitHub installation grant");
    const credentials = [await installationToken(origin, ca), "azforge-writer"];
    const press = name => button(name).press("Enter");
    const capture = async name => {
      await page.evaluate(() => window.scrollTo({ top: 0, behavior: "instant" }));
      await shot(name, true);
    };
    const openFile = async expected => {
      await press("docs/");
      await press("start.md");
      assert.equal(await visibleSource(), `${expected}\n`);
    };
    const select = async item => {
      await repo.press(item.key);
      await panel.getByText(origin + item.remote, { exact: true }).waitFor();
      await branch.waitFor();
      await page.keyboard.press("Tab");
      assert(await branch.evaluate(node => node === document.activeElement));
      await page.keyboard.press("Tab");
      assert(await button("Copy clone URL").evaluate(node => node === document.activeElement));
      await page.keyboard.press("Enter");
      await page.waitForFunction(async url => await navigator.clipboard.readText() === url, origin + item.remote);
      return page.evaluate(() => navigator.clipboard.readText());
    };
    for (const [index, item] of items.entries()) {
      step(`${item.name}: import and clone`);
      const remote = await select(item);
      await openFile(item.seed);
      const token = credentials[index];
      const cwd = path.join(work, item.name);
      git(work, ["clone", remote, item.name], token);
      assert.equal(fs.readFileSync(path.join(cwd, file), "utf8"), `${item.seed}\n`);
      item.before = git(cwd, ["rev-parse", "HEAD"]);
      step(`${item.name}: push main and preview`);
      item.text = `Updated ${item.name} guide`;
      fs.writeFileSync(path.join(cwd, file), `${item.text}\n`);
      git(cwd, ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
        "commit", "-m", item.text, "--", file]);
      item.tip = git(cwd, ["rev-parse", "HEAD"]);
      git(cwd, ["push", "origin", "HEAD:refs/heads/main", "HEAD^:refs/heads/preview"], token);
      await press("Refresh");
      await panel.getByText(item.tip, { exact: true }).waitFor();
      await openFile(item.text);
      await shot(`${item.name}-push`);
    }
    step("restart using the same data directory");
    for (const name of ["pages", "guide.git"]) {
      fs.renameSync(path.join(work, name), path.join(work, `${name}-offline`));
    }
    origin = await restart();
    if (ca) assert(ca.equals(fs.readFileSync(trust)));
    await press("Toggle navigation");
    await page.setViewportSize({ width: 320, height: 844 });
    for (const [index, item] of items.entries()) {
      step(`${item.name}: persisted clone with original credential`);
      const remote = await select(item);
      const cwd = path.join(work, `${item.name}-fresh`);
      git(work, ["clone", remote, cwd], credentials[index]);
      assert.equal(git(cwd, ["rev-parse", "HEAD"]), item.tip);
      assert.equal(git(cwd, ["rev-parse", "origin/preview"]), item.before);
      assert.equal(fs.readFileSync(path.join(cwd, file), "utf8"), `${item.text}\n`);
      step(`${item.name}: keyboard branches, tree and diff`);
      await branch.press("End");
      await panel.getByText(item.before, { exact: true }).waitFor();
      await openFile(item.seed);
      await branch.press("Home");
      await panel.getByText(item.tip, { exact: true }).waitFor();
      await openFile(item.text);
      await page.keyboard.press("Tab");
      assert(await button("Back").evaluate(node => node === document.activeElement));
      await page.keyboard.press("Enter");
      await button("start.md").waitFor();
      await press("Diff");
      const lines = (await visibleSource()).split("\n");
      assert(lines.includes(`-${item.seed}`) && lines.includes(`+${item.text}`));
      await capture(`${item.name}-restart-diff`);
      if (item.name === "github") {
        step("exactly 100 commits and original snapshot");
        await press("Load more commits");
        await button("Load more commits").waitFor({ state: "hidden" });
        const history = panel.locator(".forge-history");
        await history.press("Control+End");
        await history.locator('[title="Revision 1"]').press("Enter");
        await panel.getByText(root, { exact: true }).waitFor();
        await openFile("Bare guide 1");
        await capture("github-first-revision");
      }
    }
    return items.map(({ name, before, tip }) => ({ name, before, tip }));
  }
  return { args, exercise };
}

module.exports = { prepare };
