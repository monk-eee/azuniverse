// Core Workbench views: Fleet Overview, Unified Trace Stream, Fault Studio, Checkpoints.

import {
  PATHS,
  apiCall,
  btn,
  copyText,
  el,
  emptyState,
  kvList,
  pill,
  pretty,
  statusTone,
  toast,
  viewHead,
} from "./api.js";

const SERVICE_TO_VIEW = {
  azuifer: "storage",
  azcipher: "keyvault",
  azbus: "servicebus",
  azguard: "entra",
  azcrate: "registry",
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
  root.append(
    viewHead("Fleet Overview", "Running local Azure emulators, health probes, endpoints, and launch hints.", [
      btn("Discover Local", async () => {
        try {
          const res = await apiCall("POST", PATHS.fleetDiscover, {});
          const found = Array.isArray(res?.discovered) ? res.discovered : [];
          toast(
            found.length
              ? `Discovered ${found.join(", ")}`
              : "No new standalone emulators found on default local ports",
            found.length ? "ok" : "",
          );
          await ctx.refreshFleet();
          await renderFleet(root, ctx);
        } catch (err) {
          toast(err.message, "err");
        }
      }, "btn-primary"),
      btn("Refresh", () => ctx.refreshFleet().then(() => renderFleet(root, ctx))),
    ]),
  );

  const fleet = ctx.fleet || (await ctx.refreshFleet());
  const services = (fleet && Array.isArray(fleet.services)) ? fleet.services : [];
  const catalog = (fleet && Array.isArray(fleet.catalog)) ? fleet.catalog : [];
  const healthyCount = services.filter((s) => s.ready).length;

  const kpis = el("div", undefined, "kpi-grid");
  const addKpi = (label, value) => {
    const k = el("div", undefined, "kpi");
    k.append(el("div", label, "kpi-label"), el("div", value, "kpi-val mono"));
    kpis.append(k);
  };
  addKpi("Services Online", `${healthyCount} / ${services.length}`);
  addKpi("TestClock", fleet?.clock?.enabled ? (fleet.clock.frozen ? "Frozen" : "Running") : "System");
  addKpi("Active Faults", fleet?.faults?.enabled ? String(fleet.faults.count) : "Off");
  addKpi("Checkpoints", String(fleet?.checkpoints?.count ?? 0));
  root.append(kpis);

  const grid = el("div", undefined, "card-grid");

  for (const svc of services) {
    const card = el("article", undefined, "card");
    const head = el("div", undefined, "card-head");
    const titleWrap = el("div");
    titleWrap.append(el("h3", svc.name));
    if (svc.status && svc.status.version) {
      titleWrap.append(el("span", `v${svc.status.version}`, "muted small mono"));
    }
    const tone = svc.state === "healthy" ? "ok" : svc.state === "degraded" ? "warn" : "err";
    const latency = typeof svc.latency_ms === "number" ? ` · ${svc.latency_ms}ms` : "";
    head.append(titleWrap, pill(`${svc.state || "unknown"}${latency}`, tone));
    card.append(head);

    const rows = [];
    if (svc.admin_url) rows.push(["Admin", svc.admin_url]);
    for (const ep of svc.endpoints || []) {
      rows.push([ep.name, ep.url]);
    }
    if (rows.length) card.append(kvList(rows));

    const actions = el("div", undefined, "view-actions");
    const targetView = SERVICE_TO_VIEW[String(svc.name || "").toLowerCase()];
    if (targetView) {
      actions.append(btn("Open Explorer", () => ctx.navigate(targetView), "btn-primary btn-sm"));
    }
    const primaryUrl = (svc.endpoints && svc.endpoints[0] && svc.endpoints[0].url) || svc.admin_url;
    if (primaryUrl) {
      actions.append(btn("Copy URL", () => copyText(primaryUrl, `${svc.name} URL`), "btn-secondary btn-sm"));
    }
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
    card.append(head);
    card.append(el("p", `Default ports: ${item.default_ports}`, "muted small mono"));
    const launch = el("div", undefined, "launch-cmd");
    launch.append(
      el("span", item.launch_command),
      btn("Copy", () => copyText(item.launch_command, "launch command"), "btn-secondary btn-sm"),
    );
    card.append(launch);
    grid.append(card);
  }

  // Fallback for standalone product admin servers where /ui/api/fleet is absent.
  if (!services.length && !catalog.length) {
    try {
      const disc = await apiCall("GET", PATHS.services);
      for (const svc of disc?.services || []) {
        const card = el("article", undefined, "card");
        card.append(el("h3", svc.name));
        const pairs = [];
        if (svc.admin_url) pairs.push(["Admin", svc.admin_url]);
        for (const ep of svc.endpoints || []) pairs.push([ep.name, ep.url]);
        for (const envName of svc.connection_string_env || []) pairs.push(["Env var", envName]);
        card.append(kvList(pairs));
        grid.append(card);
      }
    } catch {
      grid.append(emptyState("No services registered yet", "Start the family with `azuniverse up` or run a standalone emulator."));
    }
  }

  root.append(grid);
}

// ── Unified Trace Stream ─────────────────────────────────────────────────────

export async function renderTraces(root, ctx) {
  let liveTimer = null;
  const state = { statusClass: "", product: "", method: "", pathPrefix: "", selected: null };

  ctx.onLeave(() => {
    if (liveTimer) clearInterval(liveTimer);
  });

  root.replaceChildren();
  const liveLabel = el("label", undefined, "chip-btn");
  const liveBox = el("input");
  liveBox.type = "checkbox";
  liveLabel.append(liveBox, " Live (2s)");

  const refreshBtn = btn("Refresh", () => load(), "btn-secondary");
  root.append(
    viewHead(
      "Unified Trace Stream",
      "Merged redacted request stream across the host and all registered emulators.",
      [liveLabel, refreshBtn],
    ),
  );

  const toolbar = el("div", undefined, "toolbar");
  const chips = ["", "2xx", "4xx", "5xx"];
  const chipEls = [];
  for (const c of chips) {
    const b = el("button", c || "All", "chip-btn");
    b.type = "button";
    b.setAttribute("aria-pressed", String(c === ""));
    b.addEventListener("click", () => {
      state.statusClass = c;
      for (const other of chipEls) other.setAttribute("aria-pressed", String(other === b));
      load();
    });
    chipEls.push(b);
    toolbar.append(b);
  }

  const productInput = el("input");
  productInput.placeholder = "Product (e.g. azuifer)";
  const methodSelect = el("select");
  for (const m of ["", "GET", "POST", "PUT", "DELETE", "PATCH", "HEAD"]) {
    methodSelect.append(el("option", m || "Any method"));
    methodSelect.lastChild.value = m;
  }
  const pathInput = el("input");
  pathInput.placeholder = "Path prefix (e.g. /secrets)";

  for (const input of [productInput, pathInput]) {
    input.addEventListener("keydown", (e) => {
      if (e.key === "Enter") load();
    });
  }
  methodSelect.addEventListener("change", () => load());
  toolbar.append(productInput, methodSelect, pathInput, btn("Filter", () => load(), "btn-primary btn-sm"));
  root.append(toolbar);

  const split = el("div", undefined, "split");
  const tableWrap = el("div", undefined, "table-wrap");
  const table = el("table");
  const thead = el("thead");
  const hr = el("tr");
  for (const h of ["Product", "Method", "Path", "Status", "ms"]) hr.append(el("th", h));
  thead.append(hr);
  const tbody = el("tbody");
  table.append(thead, tbody);
  tableWrap.append(table);

  const detailBox = el("div", undefined, "panel-box");
  detailBox.append(el("h3", "Redacted Inspector"), el("p", "Select a request row to inspect metadata.", "muted small"));

  split.append(tableWrap, detailBox);
  root.append(split);

  function showDetail(entry) {
    state.selected = entry;
    detailBox.replaceChildren();
    const head = el("div", undefined, "card-head");
    head.append(
      el("h3", `${entry.method || "REQ"} ${entry.path || ""}`),
      pill(String(entry.status ?? "--"), statusTone(entry.status)),
    );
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

  async function load() {
    state.product = productInput.value.trim();
    state.method = methodSelect.value;
    state.pathPrefix = pathInput.value.trim();
    const q = new URLSearchParams();
    if (state.product) q.set("product", state.product);
    if (state.statusClass) q.set("status_class", state.statusClass);
    if (state.method) q.set("method", state.method);
    if (state.pathPrefix) q.set("path_prefix", state.pathPrefix);
    q.set("limit", "200");

    let entries = [];
    try {
      const data = await apiCall("GET", `${PATHS.traces}?${q}`);
      entries = data?.entries || [];
    } catch {
      // Standalone product fallback: use /requests.
      const fallbackQ = new URLSearchParams();
      if (state.product) fallbackQ.set("service", state.product);
      if (state.pathPrefix) fallbackQ.set("path_prefix", state.pathPrefix);
      fallbackQ.set("limit", "100");
      try {
        const rep = await apiCall("GET", `${PATHS.requests}?${fallbackQ}`);
        entries = rep?.requests || [];
      } catch (err) {
        toast(err.message, "err");
        return;
      }
    }

    const navCount = document.getElementById("nav-count-traces");
    if (navCount) navCount.textContent = String(entries.length);

    tbody.replaceChildren();
    if (!entries.length) {
      const row = el("tr");
      const cell = el("td", "No matching requests recorded yet.", "muted");
      cell.colSpan = 5;
      row.append(cell);
      tbody.append(row);
      return;
    }

    for (const entry of entries) {
      const row = el("tr", undefined, "clickable");
      row.tabIndex = 0;
      row.append(
        el("td", entry.product || entry.service || "azuniverse", "mono small"),
        el("td", entry.method || "", "mono"),
        el("td", entry.path || "", "mono small"),
      );
      const stCell = el("td");
      stCell.append(pill(String(entry.status ?? "--"), statusTone(entry.status)));
      row.append(stCell, el("td", entry.duration_ms ?? "", "mono small"));
      const select = () => {
        for (const r of tbody.querySelectorAll("tr.selected")) r.classList.remove("selected");
        row.classList.add("selected");
        showDetail(entry);
      };
      row.addEventListener("click", select);
      row.addEventListener("keydown", (e) => {
        if (e.key === "Enter") select();
      });
      tbody.append(row);
    }
  }

  liveBox.addEventListener("change", () => {
    if (liveTimer) clearInterval(liveTimer);
    liveTimer = liveBox.checked ? setInterval(load, 2000) : null;
  });

  await load();
}

// ── Fault Studio ─────────────────────────────────────────────────────────────

export async function renderFaults(root, ctx) {
  root.replaceChildren();
  root.append(
    viewHead("Fault Studio", "Inject deterministic HTTP statuses, latency, and chaos rules (requires --fault-injection).", [
      btn("Refresh", () => load()),
    ]),
  );

  const presetsRow = el("div", undefined, "toolbar");
  presetsRow.append(el("span", "Quick presets:", "muted small"));
  const jsonArea = el("textarea");
  jsonArea.rows = 6;
  jsonArea.value = pretty({ service: "azuifer", status: 503, delay_ms: 250, percent: 100, reset: false });

  for (const preset of FAULT_PRESETS) {
    presetsRow.append(
      btn(preset.label, () => {
        jsonArea.value = pretty(preset.rule);
        toast(`Loaded preset: ${preset.label}`);
      }, "chip-btn"),
    );
  }
  root.append(presetsRow);

  const split = el("div", undefined, "split");

  // Left: Builder
  const builder = el("div", undefined, "panel-box");
  builder.append(el("h3", "Add Fault Rule"));

  const svcField = el("input");
  svcField.placeholder = "Service (optional, e.g. azuifer)";
  const statusField = el("input");
  statusField.type = "number";
  statusField.placeholder = "Status (e.g. 503)";
  const delayField = el("input");
  delayField.type = "number";
  delayField.placeholder = "Delay ms (e.g. 500)";
  const pctField = el("input");
  pctField.type = "number";
  pctField.min = "0";
  pctField.max = "100";
  pctField.placeholder = "Percent (0-100)";

  const syncJson = () => {
    const rule = { delay_ms: 0, reset: false };
    if (svcField.value.trim()) rule.service = svcField.value.trim();
    if (statusField.value.trim()) rule.status = Number(statusField.value);
    if (delayField.value.trim()) rule.delay_ms = Number(delayField.value);
    if (pctField.value.trim()) rule.percent = Number(pctField.value);
    jsonArea.value = pretty(rule);
  };
  for (const f of [svcField, statusField, delayField, pctField]) {
    f.addEventListener("input", syncJson);
  }

  const row = el("div", undefined, "field-row");
  row.append(svcField, statusField, delayField, pctField);
  builder.append(row, el("label", "Rule JSON", "muted small"), jsonArea);
  builder.append(
    btn("Activate Rule", async () => {
      let rule;
      try {
        rule = JSON.parse(jsonArea.value);
      } catch {
        toast("Fault rule must be valid JSON", "err");
        return;
      }
      try {
        await apiCall("POST", PATHS.faults, rule);
        toast("Fault rule activated", "ok");
        await load();
        await ctx.refreshFleet();
      } catch (err) {
        toast(err.message, "err");
      }
    }, "btn-primary"),
  );

  // Right: Active rules table
  const listBox = el("div", undefined, "panel-box");
  listBox.append(el("h3", "Active Rules"));
  const rulesHost = el("div");
  listBox.append(rulesHost);

  split.append(builder, listBox);
  root.append(split);

  async function load() {
    rulesHost.replaceChildren();
    try {
      const data = await apiCall("GET", PATHS.faults);
      const rules = data?.rules || [];
      const badge = document.getElementById("nav-count-faults");
      if (badge) badge.textContent = String(rules.length);
      if (!rules.length) {
        rulesHost.append(el("p", "No active fault rules.", "muted small"));
        return;
      }
      for (const saved of rules) {
        const id = String(saved.id ?? "");
        const card = el("div", undefined, "card");
        const head = el("div", undefined, "card-head");
        head.append(
          pill(`Rule #${id}`, "warn"),
          btn("Turn off", async () => {
            try {
              await apiCall("DELETE", `${PATHS.faults}/${encodeURIComponent(id)}`);
              toast(`Removed rule #${id}`, "ok");
              await load();
              await ctx.refreshFleet();
            } catch (err) {
              toast(err.message, "err");
            }
          }, "btn-danger btn-sm"),
        );
        card.append(head, el("pre", pretty(saved.rule ?? saved), "code-block"));
        rulesHost.append(card);
      }
    } catch (err) {
      if (err.status === 404) {
        rulesHost.append(
          emptyState("Fault injection is disabled", "Restart the host with --fault-injection to activate Fault Studio."),
        );
      } else {
        toast(err.message, "err");
      }
    }
  }

  await load();
}

// ── Checkpoints ──────────────────────────────────────────────────────────────

export async function renderCheckpoints(root, ctx) {
  root.replaceChildren();
  root.append(
    viewHead("Checkpoints", "Snapshot and restore shared clock, faults, and registered emulator state.", [
      btn("Refresh", () => load()),
    ]),
  );

  const createBar = el("div", undefined, "toolbar");
  const nameInput = el("input");
  nameInput.placeholder = "Checkpoint name (e.g. seeded-baseline)";
  createBar.append(
    nameInput,
    btn("Create Snapshot", async () => {
      const name = nameInput.value.trim();
      if (!name) {
        toast("Enter a checkpoint name", "err");
        return;
      }
      try {
        await apiCall("POST", PATHS.checkpoints, { name });
        nameInput.value = "";
        toast(`Saved checkpoint "${name}"`, "ok");
        await load();
        await ctx.refreshFleet();
      } catch (err) {
        toast(err.message, "err");
      }
    }, "btn-primary"),
  );
  root.append(createBar);

  const listBox = el("div", undefined, "card-grid");
  root.append(listBox);

  async function load() {
    listBox.replaceChildren();
    try {
      const data = await apiCall("GET", PATHS.checkpoints);
      const checkpoints = data?.checkpoints || [];
      const badge = document.getElementById("nav-count-checkpoints");
      if (badge) badge.textContent = String(checkpoints.length);
      if (!checkpoints.length) {
        listBox.append(emptyState("No checkpoints saved", "Create a named snapshot above before running destructive tests."));
        return;
      }
      for (const cp of checkpoints) {
        const name = typeof cp === "string" ? cp : cp?.name;
        if (!name) continue;
        const card = el("article", undefined, "card");
        const head = el("div", undefined, "card-head");
        head.append(
          el("h3", name, "mono"),
          btn("Restore", async () => {
            if (!window.confirm(`Restore host and all registered emulators to checkpoint "${name}"?`)) return;
            try {
              await apiCall("POST", `${PATHS.checkpoints}/${encodeURIComponent(name)}/restore`);
              toast(`Restored checkpoint "${name}"`, "ok");
              await ctx.refreshFleet();
            } catch (err) {
              toast(err.message, "err");
            }
          }, "btn-secondary btn-sm"),
        );
        card.append(head);
        listBox.append(card);
      }
    } catch (err) {
      toast(err.message, "err");
    }
  }

  await load();
}
