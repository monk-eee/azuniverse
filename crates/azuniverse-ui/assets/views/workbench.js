// Core Workbench views: Fleet Overview, Unified Trace Stream, Fault Studio, Checkpoints.

import {
  PATHS,
  apiCall,
  btn,
  confirmDel,
  copyText,
  el,
  emptyRow,
  emptyState,
  fieldRow,
  inp,
  kvList,
  makeTable,
  pill,
  pretty,
  sel,
  splitView,
  statusTone,
  toast,
  toolbar,
  tryRun,
  viewHead,
} from "./api.js";

const SERVICE_TO_VIEW = {
  azuifer: "storage",
  azcipher: "keyvault",
  azbus: "servicebus",
  azguard: "entra",
  azcrate: "registry",
  azforge: "azforge",
};

const FAULT_PRESETS = [
  { label: "Blob 503", rule: { service: "azuifer", status: 503, percent: 100, delay_ms: 0, reset: false } },
  { label: "Key Vault 429 +500ms", rule: { service: "azcipher", status: 429, delay_ms: 500, percent: 100, reset: false } },
  { label: "Service Bus 503", rule: { service: "azbus", status: 503, percent: 100, delay_ms: 0, reset: false } },
  { label: "Entra 401", rule: { service: "azguard", status: 401, percent: 100, delay_ms: 0, reset: false } },
  { label: "Registry 500", rule: { service: "azcrate", status: 500, percent: 100, delay_ms: 0, reset: false } },
];

// ── Fleet Overview ───────────────────────────────────────────────────────────

export async function renderFleet(root, ctx) {
  root.replaceChildren();
  const content = el("div");
  async function refresh() {
    await ctx.refreshFleet();
    if (content.isConnected && !content.contains(document.activeElement)) {
      await fleetCards(content, ctx.fleet);
    }
  }
  root.append(
    viewHead("Fleet Overview", "Running local Azure emulators, health probes, endpoints, and launch hints.", [
      btn("Discover Local", () => tryRun(async () => {
        const res = await apiCall("POST", PATHS.fleetDiscover, {});
        const found = Array.isArray(res?.discovered) ? res.discovered : [];
        toast(found.length ? `Discovered ${found.join(", ")}` : "No new standalone emulators found on default local ports", found.length ? "ok" : "");
        await refresh();
      }), "btn-primary"),
      btn("Refresh", refresh),
    ]),
    content,
  );
  await fleetCards(content, ctx.fleet || await ctx.refreshFleet());
}

async function fleetCards(root, fleet) {
  const services = Array.isArray(fleet?.services) ? fleet.services : [];
  const catalog = Array.isArray(fleet?.catalog) ? fleet.catalog : [];
  const healthyCount = services.filter((s) => s.ready).length;

  const kpis = el("div", undefined, "kpi-grid");
  for (const [label, value] of [
    ["Services Online", `${healthyCount} / ${services.length}`],
    ["TestClock", fleet?.clock?.enabled ? (fleet.clock.frozen ? "Frozen" : "Running") : "System"],
    ["Active Faults", fleet?.faults?.enabled ? String(fleet.faults.count) : "Off"],
    ["Checkpoints", String(fleet?.checkpoints?.count ?? 0)],
  ]) {
    const k = el("div", undefined, "kpi");
    k.append(el("div", label, "kpi-label"), el("div", value, "kpi-val mono"));
    kpis.append(k);
  }

  const grid = el("div", undefined, "card-grid");
  for (const svc of services) {
    const card = el("article", undefined, "card");
    const head = el("div", undefined, "card-head");
    const titleWrap = el("div");
    titleWrap.append(el("h3", svc.name));
    if (svc.status?.version) titleWrap.append(el("span", `v${svc.status.version}`, "muted small mono"));
    const tone = svc.state === "healthy" ? "ok" : svc.state === "degraded" ? "warn" : "err";
    const latency = typeof svc.latency_ms === "number" ? ` · ${svc.latency_ms}ms` : "";
    head.append(titleWrap, pill(`${svc.state || "unknown"}${latency}`, tone));
    card.append(head);

    const rows = [];
    if (svc.admin_url) rows.push(["Admin", svc.admin_url]);
    for (const ep of svc.endpoints || []) rows.push([ep.name, ep.url]);
    if (rows.length) card.append(kvList(rows));

    const actions = el("div", undefined, "view-actions");
    const targetView = SERVICE_TO_VIEW[String(svc.name || "").toLowerCase()];
    if (targetView) actions.append(btn("Open Explorer", () => ctx.navigate(targetView), "btn-primary btn-sm"));
    const primaryUrl = svc.endpoints?.[0]?.url || svc.admin_url;
    if (primaryUrl) actions.append(btn("Copy URL", () => copyText(primaryUrl, `${svc.name} URL`), "btn-secondary btn-sm"));
    card.append(actions);
    grid.append(card);
  }

  for (const item of catalog) {
    if (item.registered) continue;
    const card = el("article", undefined, "card dimmed");
    const head = el("div", undefined, "card-head");
    const titleWrap = el("div");
    titleWrap.append(el("h3", `${item.title} (${item.service})`), el("p", item.role, "muted small"));
    head.append(titleWrap, pill("stopped"));
    const launch = el("div", undefined, "launch-cmd");
    launch.append(el("span", item.launch_command), btn("Copy", () => copyText(item.launch_command, "launch command"), "btn-secondary btn-sm"));
    card.append(head, el("p", `Default ports: ${item.default_ports}`, "muted small mono"), launch);
    grid.append(card);
  }

  if (!services.length && !catalog.length) {
    try {
      const disc = await apiCall("GET", PATHS.services);
      for (const svc of disc?.services || []) {
        const card = el("article", undefined, "card");
        const pairs = [];
        if (svc.admin_url) pairs.push(["Admin", svc.admin_url]);
        for (const ep of svc.endpoints || []) pairs.push([ep.name, ep.url]);
        for (const envName of svc.connection_string_env || []) pairs.push(["Env var", envName]);
        card.append(el("h3", svc.name), kvList(pairs));
        grid.append(card);
      }
    } catch {
      grid.append(emptyState("No services registered yet", "Start the family with `azuniverse up` or run a standalone emulator."));
    }
  }
  root.replaceChildren(kpis, grid);
}

// ── Unified Trace Stream ─────────────────────────────────────────────────────

export async function renderTraces(root, ctx) {
  let liveTimer = null;
  const state = { statusClass: "", product: "", method: "", pathPrefix: "", selected: null };
  ctx.onLeave(() => { if (liveTimer) clearInterval(liveTimer); });

  root.replaceChildren();
  const liveLabel = el("label", undefined, "chip-btn");
  const liveBox = inp("", "", "checkbox");
  liveLabel.append(liveBox, " Live (2s)");
  root.append(viewHead("Unified Trace Stream", "Merged redacted request stream across the host and all registered emulators.", [liveLabel, btn("Refresh", () => load(), "btn-secondary")]));

  const chipEls = [];
  const barNodes = ["", "2xx", "4xx", "5xx"].map((c) => {
    const b = el("button", c || "All", "chip-btn");
    b.type = "button";
    b.setAttribute("aria-pressed", String(c === ""));
    b.addEventListener("click", () => {
      state.statusClass = c;
      for (const other of chipEls) other.setAttribute("aria-pressed", String(other === b));
      load();
    });
    chipEls.push(b);
    return b;
  });

  const [productInput, pathInput] = [inp("Product (e.g. azuifer)"), inp("Path prefix (e.g. /secrets)")];
  const methodSelect = sel([["", "Any method"], "GET", "POST", "PUT", "DELETE", "PATCH", "HEAD"]);
  for (const x of [productInput, pathInput]) x.addEventListener("keydown", (e) => { if (e.key === "Enter") load(); });
  methodSelect.addEventListener("change", () => load());
  root.append(toolbar(...barNodes, productInput, methodSelect, pathInput, btn("Filter", () => load(), "btn-primary btn-sm")));

  const split = el("div", undefined, "split");
  const { wrap: tableWrap, tbody } = makeTable(["Product", "Method", "Path", "Status", "ms"]);
  const detailBox = el("div", undefined, "panel-box");
  detailBox.append(el("h3", "Redacted Inspector"), el("p", "Select a request row to inspect metadata.", "muted small"));
  split.append(tableWrap, detailBox);
  root.append(split);
  const more = btn("Load more requests", () => load(tbody.rows.length));
  more.hidden = true;
  root.append(more);

  function showDetail(entry) {
    state.selected = entry;
    detailBox.replaceChildren();
    const head = el("div", undefined, "card-head");
    head.append(el("h3", `${entry.method || "REQ"} ${entry.path || ""}`), pill(String(entry.status ?? "--"), statusTone(entry.status)));
    const curlCmd = `curl -X ${entry.method || "GET"} "<emulator-url>${entry.path || "/"}"`;
    detailBox.append(
      head,
      kvList([
        ["Product", entry.product || entry.service || "azuniverse"],
        ["Duration", entry.duration_ms !== undefined ? `${entry.duration_ms} ms` : "--"],
        ["Timestamp", entry.timestamp || entry.timestamp_unix_ms || "--"],
      ]),
      btn("Copy redacted curl", () => copyText(curlCmd, "curl snippet"), "btn-secondary btn-sm"),
      el("pre", pretty(entry), "code-block"),
    );
  }

  async function load(offset = 0) {
    state.product = productInput.value.trim();
    state.method = methodSelect.value;
    state.pathPrefix = pathInput.value.trim();
    const q = new URLSearchParams({ limit: "200", offset });
    if (state.product) q.set("product", state.product);
    if (state.statusClass) q.set("status_class", state.statusClass);
    if (state.method) q.set("method", state.method);
    if (state.pathPrefix) q.set("path_prefix", state.pathPrefix);

    let entries = [];
    try {
      more.hidden = true;
      const page = await apiCall("GET", `${PATHS.traces}?${q}`);
      entries = page.entries;
      more.hidden = !page.truncated || liveBox.checked;
    } catch {
      const fq = new URLSearchParams({ limit: "100", offset });
      if (state.product) fq.set("service", state.product);
      if (state.pathPrefix) fq.set("path_prefix", state.pathPrefix);
      try { entries = (await apiCall("GET", `${PATHS.requests}?${fq}`))?.requests || []; }
      catch (err) { return toast(err.message, "err"); }
    }

    // Don't discard a keyboard user's row between focus and Enter.
    if (!offset && tbody.contains(document.activeElement)) return;
    const navCount = document.getElementById("nav-count-traces");
    if (navCount) navCount.textContent = String(offset + entries.length);
    if (!offset) tbody.replaceChildren();
    if (!entries.length) return emptyRow(tbody, 5, "No matching requests recorded yet.");

    for (const entry of entries) {
      const row = el("tr", undefined, "clickable");
      row.tabIndex = 0;
      const stCell = el("td");
      stCell.append(pill(String(entry.status ?? "--"), statusTone(entry.status)));
      row.append(el("td", entry.product || entry.service || "azuniverse", "mono small"), el("td", entry.method || "", "mono"), el("td", entry.path || "", "mono small"), stCell, el("td", entry.duration_ms ?? "", "mono small"));
      const select = () => {
        for (const r of tbody.querySelectorAll("tr.selected")) r.classList.remove("selected");
        row.classList.add("selected");
        showDetail(entry);
      };
      row.addEventListener("click", select);
      row.addEventListener("keydown", (e) => { if (e.key === "Enter") select(); });
      tbody.append(row);
    }
  }

  liveBox.addEventListener("change", () => {
    if (liveTimer) clearInterval(liveTimer);
    liveTimer = liveBox.checked ? setInterval(load, 2000) : null;
    load();
  });
  await load();
}

// ── Fault Studio ─────────────────────────────────────────────────────────────

export async function renderFaults(root, ctx) {
  root.replaceChildren();
  root.append(viewHead("Fault Studio", "Inject deterministic HTTP statuses, latency, and chaos rules (requires --fault-injection).", [btn("Refresh", () => load())]));

  const jsonArea = el("textarea");
  jsonArea.rows = 6;
  jsonArea.value = pretty({ service: "azuifer", status: 503, delay_ms: 250, percent: 100, reset: false });
  root.append(toolbar(
    el("span", "Quick presets:", "muted small"),
    ...FAULT_PRESETS.map((p) => btn(p.label, () => { jsonArea.value = pretty(p.rule); toast(`Loaded preset: ${p.label}`); }, "chip-btn")),
  ));

  const { split, left: builder, right: listBox } = splitView(false);
  const [svcField, statusField, delayField, pctField] = [
    inp("Service (optional, e.g. azuifer)"),
    inp("Status (e.g. 503)", "", "number"),
    inp("Delay ms (e.g. 500)", "", "number"),
    inp("Percent (0-100)", "", "number"),
  ];
  pctField.min = "0";
  pctField.max = "100";

  const syncJson = () => {
    const rule = { delay_ms: 0, reset: false };
    if (svcField.value.trim()) rule.service = svcField.value.trim();
    if (statusField.value.trim()) rule.status = Number(statusField.value);
    if (delayField.value.trim()) rule.delay_ms = Number(delayField.value);
    if (pctField.value.trim()) rule.percent = Number(pctField.value);
    jsonArea.value = pretty(rule);
  };
  for (const f of [svcField, statusField, delayField, pctField]) f.addEventListener("input", syncJson);

  builder.append(
    el("h3", "Add Fault Rule"),
    fieldRow(svcField, statusField, delayField, pctField),
    el("label", "Rule JSON", "muted small"),
    jsonArea,
    btn("Activate Rule", () => tryRun(async () => {
      let rule;
      try { rule = JSON.parse(jsonArea.value); } catch { return toast("Fault rule must be valid JSON", "err"); }
      await apiCall("POST", PATHS.faults, rule);
      toast("Fault rule activated", "ok");
      await load();
      await ctx.refreshFleet();
    }), "btn-primary"),
  );

  const rulesHost = el("div");
  listBox.append(el("h3", "Active Rules"), rulesHost);
  root.append(split);

  async function load() {
    rulesHost.replaceChildren();
    try {
      const rules = (await apiCall("GET", PATHS.faults))?.rules || [];
      const badge = document.getElementById("nav-count-faults");
      if (badge) badge.textContent = String(rules.length);
      if (!rules.length) return rulesHost.append(el("p", "No active fault rules.", "muted small"));
      for (const saved of rules) {
        const id = String(saved.id ?? "");
        const card = el("div", undefined, "card");
        const head = el("div", undefined, "card-head");
        head.append(pill(`Rule #${id}`, "warn"), btn("Turn off", () => tryRun(async () => {
          await apiCall("DELETE", `${PATHS.faults}/${encodeURIComponent(id)}`);
          toast(`Removed rule #${id}`, "ok");
          await load();
          await ctx.refreshFleet();
        }), "btn-danger btn-sm"));
        card.append(head, el("pre", pretty(saved.rule ?? saved), "code-block"));
        rulesHost.append(card);
      }
    } catch (err) {
      if (err.status === 404) rulesHost.append(emptyState("Fault injection is disabled", "Restart the host with --fault-injection to activate Fault Studio."));
      else toast(err.message, "err");
    }
  }
  await load();
}

// ── Checkpoints ──────────────────────────────────────────────────────────────

export async function renderCheckpoints(root, ctx) {
  root.replaceChildren();
  root.append(viewHead("Checkpoints", "Snapshot and restore shared clock, faults, and registered emulator state.", [btn("Refresh", () => load())]));

  const nameInput = inp("Checkpoint name (e.g. seeded-baseline)");
  root.append(toolbar(nameInput, btn("Create Snapshot", () => tryRun(async () => {
    const name = nameInput.value.trim();
    if (!name) return toast("Enter a checkpoint name", "err");
    await apiCall("POST", PATHS.checkpoints, { name });
    nameInput.value = "";
    toast(`Saved checkpoint "${name}"`, "ok");
    await load();
    await ctx.refreshFleet();
  }), "btn-primary")));

  const listBox = el("div", undefined, "card-grid");
  root.append(listBox);

  async function load(offset = 0) {
    if (!offset) listBox.replaceChildren();
    await tryRun(async () => {
      const { checkpoints, total } = await apiCall("GET", `${PATHS.checkpoints}?offset=${offset}`);
      listBox.querySelector(".more")?.remove();
      const badge = document.getElementById("nav-count-checkpoints");
      if (badge) badge.textContent = String(total ?? checkpoints.length);
      if (!checkpoints.length) return listBox.append(emptyState("No checkpoints saved", "Create a named snapshot above before running destructive tests."));
      for (const cp of checkpoints) {
        const name = typeof cp === "string" ? cp : cp?.name;
        if (!name) continue;
        const card = el("article", undefined, "card");
        const head = el("div", undefined, "card-head");
        head.append(el("h3", name, "mono"), btn("Restore", () => confirmDel(`Restore host and all registered emulators to checkpoint "${name}"?`, async () => {
          await apiCall("POST", `${PATHS.checkpoints}/${encodeURIComponent(name)}/restore`);
          toast(`Restored checkpoint "${name}"`, "ok");
          await ctx.refreshFleet();
        }), "btn-secondary btn-sm"));
        card.append(head);
        listBox.append(card);
      }
      const next = offset + checkpoints.length;
      if (next < total) listBox.append(btn("Load more checkpoints", () => load(next), "btn-secondary more"));
    });
  }
  await load();
}
