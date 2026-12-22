// Read-only Git snapshots. The Git endpoint is for copying, never for fetch.
import { btn, copyText, el, emptyState, exploreCall, inp, pill, sel, splitView, toolbar, viewHead } from "./api.js";

function groupName(repo) {
  return repo.provider === "github"
    ? `GitHub · ${repo.owner}`
    : `Azure Repos · ${repo.organization}/${repo.project}`;
}

function repositoryName(repo) {
  return `${groupName(repo)}/${repo.name}`;
}

function localClone(repo, endpoint) {
  try {
    const url = new URL(repo.cloneUrl);
    if (["http:", "https:"].includes(url.protocol)
        && ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)
        && !url.username && !url.password && !url.search && !url.hash
        && url.origin === new URL(endpoint).origin) return url.href;
  } catch {
    // Missing or malformed registrations never become clipboard actions.
  }
  return null;
}

function picker(label, options, value, change) {
  const input = sel(options, value);
  input.setAttribute("aria-label", label);
  input.addEventListener("change", () => change(input.value));
  const field = el("label", label, "field");
  field.append(input);
  return field;
}

async function read(path = "", params = {}) {
  const result = await exploreCall("azforge", `explorer/repos${path}?${new URLSearchParams(params)}`, {
    endpoint: "admin",
  });
  if (!result.json) throw new Error("Expected JSON");
  return result.json;
}

// Keep only the visible rows and a little overscan in the DOM. The spacers
// preserve the scrollbar position when the user appends another page.
function windowed(view, rows, height, render) {
  const list = el("div");
  view.append(list);
  let frame;
  function paint() {
    frame = null;
    const start = Math.max(0, Math.floor(view.scrollTop / height) - 8);
    const end = Math.min(rows.length, start + Math.ceil(view.clientHeight / height) + 16);
    const focused = list.contains(document.activeElement) ? document.activeElement.dataset.index : null;
    list.style.paddingTop = `${start * height}px`;
    list.style.paddingBottom = `${(rows.length - end) * height}px`;
    const visible = rows.slice(start, end).map((row, i) => {
      const node = render(row);
      node.dataset.index = start + i;
      node.style.height = `${height}px`;
      return node;
    });
    list.replaceChildren(...visible);
    if (focused != null) (visible[focused - start] || view).focus({ preventScroll: true });
  }
  function update() {
    frame ??= requestAnimationFrame(paint);
  }
  view.tabIndex = 0;
  view.addEventListener("scroll", update);
  const observer = new ResizeObserver(() => view.isConnected ? update() : observer.disconnect());
  observer.observe(view);
  update();
  return update;
}

export async function renderAzforge(root, ctx) {
  const body = el("section", undefined, "forge");
  const health = pill("Connecting");
  const refresh = btn("Refresh", connect);
  root.replaceChildren(viewHead("Git Explorer", "Browse local snapshots · Read only", [health, refresh]), body);
  let repoId, refKey, connectedTo, active = true;
  let query = "", pages = [null];
  let pinnedCommit;
  const service = () => ctx.fleet?.services.find((s) => s.name === "azforge" && s.ready);

  function more(label, first, path, params, append, restart = connect) {
    let cursor = first.nextCursor;
    const button = btn(`Load more ${label}`, async () => {
      button.disabled = true;
      try {
        const page = await read(path, { ...params, cursor });
        if (!button.isConnected) return;
        if (page.nextCursor === cursor) throw new Error("Cursor did not advance");
        append(page);
        cursor = page.nextCursor;
        button.hidden = !cursor;
      } catch (err) {
        if (!button.isConnected) return;
        if (err.status === 409) return restart();
        button.textContent = `Couldn't load ${label}. Retry`;
      } finally {
        button.disabled = false;
      }
    });
    button.hidden = !cursor;
    return button;
  }

  function offline() {
    connectedTo = null;
    health.className = "pill warn";
    health.textContent = "azforge offline";
    body.replaceChildren(emptyState("Azforge is offline",
      "Use azuniverse up --with azforge --in-memory, or start Azforge separately and use Discover Local in Fleet Overview for default ports.",
      "azforge serve"));
  }

  // Replacing a parent detaches all outstanding child loads, even on fast ref switches.
  async function load(panel, render, back) {
    const pending = el("p", "Loading…", "muted");
    pending.setAttribute("role", "status");
    panel.replaceChildren(pending);
    const focus = document.activeElement;
    function restoreFocus() {
      if (panel.hasAttribute("tabindex") && document.activeElement === focus) panel.focus();
    }
    try {
      const nodes = await render();
      if (pending.isConnected) {
        panel.replaceChildren(...nodes);
        restoreFocus();
      }
    } catch (err) {
      if (!pending.isConnected) return;
      await ctx.refreshFleet();
      if (!pending.isConnected) return;
      if (!service()) return offline();
      const reason = err.status === 413 ? "Content exceeds the preview limit."
        : err.status === 415 ? "Only UTF-8 text can be previewed." : "Content may be unavailable or unsupported.";
      const error = emptyState("Unable to load snapshot", reason);
      error.setAttribute("role", "alert");
      if (back) error.append(btn("Back", back));
      error.append(btn("Retry", () => load(panel, render, back)));
      panel.replaceChildren(error);
      restoreFocus();
    }
  }

  async function connect() {
    refresh.disabled = true;
    body.replaceChildren();
    await ctx.refreshFleet();
    refresh.disabled = false;
    if (!active) return;
    const svc = service();
    if (!svc) return offline();
    connectedTo = svc.admin_url;
    health.className = "pill ok";
    health.textContent = "azforge online";
    const detail = el("div");
    const refs = el("div");
    const search = inp("Owner, project or name", query, "search");
    const label = el("label", "Find repositories", "field");
    label.append(search);
    const form = el("form", undefined, "toolbar");
    form.setAttribute("role", "search");
    form.append(label, el("button", "Search", "btn-secondary"));
    const results = el("div");
    const status = el("div", undefined, "small muted");
    status.setAttribute("role", "status");
    body.replaceChildren(form, status, results, refs, detail);
    form.addEventListener("submit", event => {
      event.preventDefault();
      query = search.value.trim();
      showPage([null]);
    });

    async function showPage(stack, moved = false) {
      const cursor = stack.at(-1);
      const params = query ? { q: query } : {};
      if (cursor) params.cursor = cursor;
      const pending = el("span");
      results.replaceChildren(pending);
      const focus = document.activeElement;
      refs.replaceChildren();
      detail.replaceChildren();
      status.textContent = "Loading repositories…";
      let page;
      try {
        page = await read("", params);
        if (page.nextCursor && stack.includes(page.nextCursor)) throw new Error("Repeated cursor");
      } catch (error) {
        if (!pending.isConnected) return;
        if (cursor && error.status === 409) return showPage([null], true);
        status.textContent = "Could not load repositories.";
        results.replaceChildren(btn("Retry", () => showPage(stack, true)));
        return;
      }
      if (!pending.isConnected) return;
      pages = stack;
      const { repos, nextCursor } = page;
      if (!repos.length) {
        status.textContent = query ? "No matches. Try another name." : "No repositories. Load a fixture and refresh.";
        return;
      }
      const field = picker("Repository", [], "", select);
      const choices = field.lastChild;
      const groups = new Map();
      for (const repo of repos) {
        const name = groupName(repo);
        if (!groups.has(name)) {
          const group = el("optgroup");
          group.label = name;
          groups.set(name, group);
          choices.append(group);
        }
        groups.get(name).append(new Option(repositoryName(repo), repo.id));
      }
      choices.value = repos.find(r => r.id === repoId)?.id ?? repos[0].id;
      const controls = toolbar(field);
      if (cursor) controls.append(btn("Previous repositories", () => showPage(stack.slice(0, -1), true)));
      if (nextCursor) controls.append(btn("Next repositories", () => showPage([...stack, nextCursor], true)));
      results.replaceChildren(controls);
      status.textContent = `Page ${stack.length} · ${repos.length} shown${nextCursor ? " · more available" : ""}`;
      select(choices.value);
      if (moved && document.activeElement === focus) choices.focus();

      function select(id) {
        if (id !== repoId) refKey = null;
        repoId = id;
        const repo = repos.find((r) => r.id === id);
        const clone = localClone(repo, svc.endpoints.find((ep) => ep.name === "git")?.url);
        const meta = toolbar(el("strong", repositoryName(repo)));
        const safe = ["Contents: read", "Contents: write", "Read", "Contribute", "No access"];
        const permissions = repo.permissions.filter((p) => safe.includes(p));
        meta.append(el("span", `Permissions · ${permissions.join(", ") || "Not reported"}`, "muted small"));
        const link = clone
          ? toolbar(el("code", clone), btn("Copy clone URL", () => copyText(clone, "clone URL"), "btn-secondary btn-sm"))
          : el("p", "Local clone URL unavailable", "muted");
        const snapshot = el("div");
        detail.replaceChildren(meta, link, snapshot);
        showRefs(repo, refs, snapshot);
      }
    }
    await showPage(pages);
  }

  function showRefs(repo, refs, snapshot, currentTip) {
    load(refs, async () => {
      const path = `/${encodeURIComponent(repo.id)}`;
      const first = await read(`${path}/refs`);
      if (!snapshot.isConnected) return [];
      const options = new Map();
      const field = picker("Branch or tag", [], "", choose);
      function add({ branches, tags }) {
        for (const [kind, refs] of [["Branch", branches], ["Tag", tags]]) {
          for (const { name, sha } of refs) {
            const key = `${kind} · ${name}`;
            if (options.has(key)) continue;
            options.set(key, sha);
            field.lastChild.add(new Option(key, key));
          }
        }
      }
      add(first);
      const preferred = `Branch · ${repo.defaultBranch}`;
      let wanted;
      for (const candidate of new Set([refKey, preferred])) {
        if (!candidate) continue;
        if (!options.has(candidate) && first.nextCursor) {
          add(await read(`${path}/refs`, candidate.startsWith("Branch · ")
            ? { branch: candidate.slice("Branch · ".length) }
            : { tag: candidate.slice("Tag · ".length) }));
          if (!snapshot.isConnected) return [];
        }
        if (options.has(candidate)) {
          wanted = candidate;
          break;
        }
      }
      if (!options.size) {
        snapshot.replaceChildren();
        return [emptyState("No branches or tags", "Push a commit and refresh.")];
      }
      const fullRef = el("div", undefined, "small muted");
      function choose(key) {
        if (key !== refKey) {
          pinnedCommit = null;
          currentTip = null;
        }
        refKey = key;
        // Native selects clip long names, especially on narrow screens.
        fullRef.hidden = key.length <= 30;
        fullRef.textContent = key;
        const tip = options.get(key);
        if (tip !== currentTip) history(snapshot, path, tip);
        currentTip = tip;
      }
      choose(wanted ?? options.keys().next().value);
      field.lastChild.value = refKey;
      return [field, fullRef, more("branches and tags", first, `${path}/refs`, {}, add,
        () => showRefs(repo, refs, snapshot, currentTip))];
    });
  }

  function history(panel, path, sha) {
    load(panel, async () => {
      const first = await read(`${path}/commits`, { sha });
      const { commits } = first;
      if (!commits.length) return [emptyState("No commits", "Choose another branch or tag.")];
      const { split, left, right } = splitView();
      const list = el("div", undefined, "forge-history");
      let selected = pinnedCommit ?? sha;
      const update = windowed(list, commits, 72, (commit) => {
        const row = btn(commit.subject, () => {
          selected = commit.sha;
          pinnedCommit = selected === sha ? null : selected;
          update();
          browse(right, path, commit.sha);
        }, "forge-row");
        row.title = commit.subject;
        row.append(el("span", `${commit.sha.slice(0, 8)} · ${commit.author} · ${commit.date}`, "small muted"));
        row.setAttribute("aria-pressed", String(commit.sha === selected));
        return row;
      });
      left.append(el("h3", "Commit history"), list, more("commits", first, `${path}/commits`, { sha }, (page) => {
        for (const item of page.commits) commits.push(item);
        update();
      }));
      browse(right, path, selected);
      return [split];
    });
  }

  function browse(panel, path, sha) {
    const content = el("div");
    const diff = btn("Diff", () => preview("diff"));
    const files = btn("Files", () => tree(""));
    panel.replaceChildren(toolbar(files, diff, el("code", sha)), content);

    function preview(kind, file) {
      content.tabIndex = -1;
      const back = file ? () => tree(parent(file)) : null;
      load(content, async () => {
        const params = file ? { sha, path: file } : { sha };
        const url = `${path}/${kind}`;
        const data = await read(url, params);
        const source = el("pre");
        const lines = [];
        const update = windowed(source, lines, 21, (line) => {
          const tone = file ? "" : line.startsWith("+") ? "added" : line.startsWith("-") ? "removed" : "";
          return el("div", line, tone);
        });
        function append(page) {
          // A chunk can end in the middle of a line.
          const text = (lines.pop() ?? "") + (file ? page.text : page.diff);
          for (const line of text.split("\n")) lines.push(line);
          update();
        }
        append(data);
        const title = file ? toolbar(btn("Back", back), el("strong", file)) : el("h3", "Commit diff");
        if (!data.nextCursor && !lines[0] && lines.length === 1) return [title, el("p", file ? "Empty file" : "No changes")];
        return [title, source, more(kind, data, url, params, append)];
      }, back);
    }

    function parent(file) {
      return file.split("/").slice(0, -1).join("/");
    }

    function tree(dir, focus = true) {
      if (focus) content.tabIndex = -1;
      load(content, async () => {
        const params = { sha, path: dir };
        const first = await read(`${path}/tree`, params);
        const list = toolbar(el("strong", dir || "Repository root"));
        if (dir) list.prepend(btn("Up", () => tree(parent(dir))));
        const rows = el("div");
        function append({ entries }) {
          for (const item of entries) {
            if (item.kind === "submodule" || item.lossy) {
              const row = el("div", item.name, "forge-row mono");
              const note = item.kind === "submodule" ? `Submodule · ${item.sha}`
                : "Name contains non-UTF-8 bytes. Use Git to open this path.";
              row.append(el("span", note, "small muted"));
              rows.append(row);
            } else if (item.kind === "dir") {
              rows.append(btn(`${item.name}/`, () => tree(item.path), "forge-row mono"));
            } else {
              const label = item.mode === "120000" ? `${item.name} · Symlink` : item.name;
              rows.append(btn(label, () => preview("file", item.path), "forge-row mono"));
            }
          }
        }
        append(first);
        if (!rows.childElementCount) rows.append(el("p", "Empty directory", "muted"));
        return [list, rows, more("entries", first, `${path}/tree`, params, append)];
      });
    }
    tree("", false);
  }

  const timer = setInterval(async () => {
    if (document.hidden || refresh.disabled) return;
    await ctx.refreshFleet();
    if (!active || refresh.disabled) return;
    if (!service()) {
      if (connectedTo) offline();
    } else if (service().admin_url !== connectedTo) await connect();
  }, 10000);
  ctx.onLeave(() => {
    active = false;
    clearInterval(timer);
  });
  await connect();
}
