// Build objects directly: neither symlinks nor non-native names need a checkout.
const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");

function prepare(work, env) {
  const cwd = path.join(work, "archive.git");
  fs.mkdirSync(cwd);
  const git = (args, input) => execFileSync("git", ["--git-dir=.", ...args], {
    cwd, env, input, stdio: ["pipe", "pipe", "pipe"], timeout: 60000,
  }).toString().trim();
  git(["init", "--bare", "--initial-branch=main", "--object-format=sha1"]);
  const html = "<b>sample";
  const long = "x".repeat(220);
  // Git for Windows won't accept these filenames in a fast-import command.
  const literal = git(["hash-object", "-w", "--stdin"], "<em>literal</em>");
  const legacy = git(["hash-object", "-w", "--stdin"], "Latin-1 path");
  const tree = git(["mktree"], Buffer.concat([
    Buffer.from(`100644 blob ${literal}\t${html}\n100644 blob ${legacy}\tcaf\xe9.txt\n`, "latin1"),
    Buffer.from(`100644 blob ${literal}\tcaf�.txt\n`),
  ]));
  const actor = "Ren\xe9 <demo@example.invalid> 1700200000 +0000";
  const root = git(["hash-object", "-t", "commit", "-w", "--stdin"], Buffer.from(
    `tree ${tree}\nauthor ${actor}\ncommitter ${actor}\n\noriginal\n`, "latin1"));
  let stream = "";
  function commit(mark, subject, parent = mark - 1, branch = "main") {
    stream += `commit refs/heads/${branch}\nmark :${mark}\n`
      + `committer Ren\xe9 <demo@example.invalid> ${1700200000 + mark} +0000\n`
      + `data ${subject.length}\n${subject}\n`;
    if (parent) stream += `from :${parent}\n`;
  }
  function file(name, contents, mode = "100644") {
    stream += `M ${mode} inline ${name}\ndata ${contents.length}\n${contents}\n`;
  }
  commit(2, "base", 0);
  stream += `from ${root}\n`;
  file("before.txt", "unchanged");
  file("binary.bin", "a\0b");
  file("link", html, "120000");
  file(`${long}/${long}/end`, "no newline");
  for (let i = 3; i <= 51; i++) commit(i, `history ${i}`);
  commit(52, "bulk");
  for (let i = 0; i < 450; i++) file(`bulk/${String(i).padStart(3, "0")}`, "text\n".repeat(110) + `last ${i}\n`);
  commit(53, "side", 52, "side");
  file("side.txt", "from side");
  commit(54, "rename", 52);
  stream += `R before.txt after.txt\nM 160000 ${root} module\n`;
  commit(55, "merge");
  stream += "merge :53\n";
  file("side.txt", "from side");
  git(["fast-import", "--quiet"], Buffer.from(stream, "latin1"));
  const side = git(["rev-parse", "side"]);
  // Packed refs can represent Git names that Windows can't store as filenames.
  fs.writeFileSync(path.join(cwd, "packed-refs"), [`${side} refs/heads/${html}`,
    ...Array.from({ length: 100 }, (_, i) => `${side} refs/heads/a${String(i).padStart(2, "0")}`),
  ].join("\n") + "\n");
  const catalog = path.join(work, "catalog.toml");
  fs.writeFileSync(catalog, `[[github]]
owner="fern"
installation=17
repositories=[{name="empty"},{name="archive",bare="archive.git"}]
`);

  async function exercise({ page, panel, branch, repo, button, visibleSource, shot, step }) {
    const press = name => button(name).press("Enter");
    const line = text => panel.locator("pre [data-index]").filter({ hasText: text }).first().waitFor();
    const select = subject => panel.locator(`[title="${subject}"]`).press("Enter");
    step("empty repository");
    await panel.getByText("No branches or tags", { exact: true }).waitFor();
    await repo.press("End");
    await button("after.txt").waitFor();
    step("import search and HTML ref");
    const search = page.getByRole("searchbox");
    await search.fill("fern/arch");
    await search.press("Enter");
    await button("after.txt").waitFor();
    assert.equal(await branch.inputValue(), "Branch · main");
    await press("Load more branches and tags");
    await button("Load more branches and tags").waitFor({ state: "hidden" });
    await branch.press("Home");
    await button("before.txt").waitFor();
    assert.equal(await branch.inputValue(), `Branch · ${html}`);
    await branch.selectOption({ label: "Branch · main" });
    await button("after.txt").waitFor();
    step("merge against first parent");
    await press("Diff");
    await line("+from side");
    assert(!(await visibleSource()).includes("after.txt"));
    await line("No newline at end of file");
    step("rename and gitlink diff");
    await select("rename");
    await press("Diff");
    await line("rename from before.txt");
    await line("rename to after.txt");
    await line(`+Subproject commit ${root}`);
    step("submodule");
    await press("Files");
    await button("after.txt").waitFor();
    assert.equal(await button("module").count(), 0);
    await panel.getByText(`Submodule · ${root}`, { exact: true }).waitFor();
    await shot("import-tree", true);
    step("450-file diff");
    await select("bulk");
    await press("Diff");
    await line("diff --git a/bulk/000");
    await press("Load more diff");
    await button("Load more diff").waitFor({ state: "hidden" });
    await panel.locator("pre").press("Control+End");
    await line("+last 449");
    step("450-file directory");
    await press("Files");
    await press("bulk/");
    for (const last of ["199", "299", "399", "449"]) {
      await press("Load more entries");
      await button(last).waitFor();
    }
    assert.equal(await panel.locator(".forge-row.mono").count(), 450);
    await press("449");
    await line("text");
    await press("Files");
    step("symlink and literal HTML");
    await press("link · Symlink");
    assert.equal(await visibleSource(), html);
    await press("Back");
    await press(html);
    assert.equal(await visibleSource(), "<em>literal</em>");
    assert.equal(await panel.locator("em, b").count(), 0);
    await press("Back");
    step("binary content");
    await press("binary.bin");
    await panel.getByRole("alert").getByText("Only UTF-8 text can be previewed.").waitFor();
    await press("Back");
    step("long path on mobile");
    await page.setViewportSize({ width: 320, height: 844 });
    for (let i = 0; i < 2; i++) await press(`${long}/`);
    await press("end");
    assert.equal(await visibleSource(), "no newline");
    await shot("import-long-path");
    step("Latin-1 metadata and history paging");
    const history = panel.locator(".forge-history");
    await press("Load more commits");
    await button("Load more commits").waitFor({ state: "hidden" });
    await history.press("Control+End");
    await history.locator('[title="original"]').getByText("Ren�").waitFor();
    await select("original");
    await button("caf�.txt").first().waitFor();
    assert.equal(await button("caf�.txt").count(), 1);
    await panel.getByText("Name contains non-UTF-8 bytes. Use Git to open this path.").waitFor();
    await press("caf�.txt");
    assert.equal(await visibleSource(), "<em>literal</em>");
    console.log("Imported history passed");
  }
  return { catalog, exercise };
}

module.exports = { prepare };
