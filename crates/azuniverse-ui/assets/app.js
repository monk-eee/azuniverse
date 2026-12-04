"use strict";

// Every request goes to the public admin API on this origin. Responses are
// rendered with textContent only, so logged paths cannot inject markup.
(() => {
  const PATHS = {
    status: "/status",
    requests: "/requests",
    clock: "/clock",
    clockSet: "/clock/set",
    clockAdvance: "/clock/advance",
    clockFreeze: "/clock/freeze",
    clockResume: "/clock/resume",
    faults: "/faults",
    checkpoints: "/checkpoints",
    services: "/discovery/services",
  };
  const MUTATION_HEADER = "x-azuniverse-ui";
  const LIVE_INTERVAL_MS = 2000;

  const $ = (id) => document.getElementById(id);

  function el(tag, text, className) {
    const node = document.createElement(tag);
    if (text !== undefined && text !== null) node.textContent = String(text);
    if (className) node.className = className;
    return node;
  }

  function button(label, onClick, className) {
    const node = el("button", label, className);
    node.type = "button";
    node.addEventListener("click", onClick);
    return node;
  }

  function note(panel, text, kind) {
    const node = $(`${panel}-message`);
    node.textContent = text || "";
    node.classList.toggle("error", kind === "error");
  }

  function pretty(value) {
    return typeof value === "string" ? value : JSON.stringify(value, null, 2);
  }

  async function call(method, path, body) {
    const headers = { Accept: "application/json" };
    if (method !== "GET") {
      headers[MUTATION_HEADER] = "1";
      headers["Content-Type"] = "application/json";
    }
    const response = await fetch(path, {
      method,
      headers,
      body: method === "GET" ? undefined : JSON.stringify(body ?? {}),
      cache: "no-store",
      credentials: "same-origin",
      redirect: "error",
    });
    if (response.status === 404 || response.status === 405 || response.status === 501) {
      throw new Error(`${method} ${path} is not provided by this admin server.`);
    }
    const text = await response.text();
    if (!response.ok) {
      const detail = text ? `: ${text.slice(0, 200)}` : "";
      throw new Error(`${method} ${path} failed with ${response.status}${detail}`);
    }
    if (!text) return null;
    try {
      return JSON.parse(text);
    } catch {
      return text;
    }
  }

  async function attempt(panel, work) {
    try {
      await work();
    } catch (error) {
      note(panel, error.message, "error");
    }
  }

  function listFrom(data, key) {
    if (Array.isArray(data)) return data;
    if (data && Array.isArray(data[key])) return data[key];
    return [];
  }

  async function copy(text, panel) {
    try {
      await navigator.clipboard.writeText(text);
      note(panel, `Copied ${text}`);
    } catch {
      note(panel, "The browser refused clipboard access.", "error");
    }
  }

  // Status header.
  async function loadStatus() {
    try {
      const status = await call("GET", PATHS.status);
      const label = status && typeof status === "object"
        ? [status.product, status.version].filter(Boolean).join(" ")
        : "";
      $("status").textContent = label || pretty(status ?? "");
    } catch (error) {
      $("status").textContent = error.message;
    }
  }

  // Request inspector.
  let liveTimer = null;

  async function loadRequests() {
    const query = new URLSearchParams();
    for (const [id, name] of [
      ["filter-service", "service"],
      ["filter-status", "status"],
      ["filter-path", "path_prefix"],
    ]) {
      const value = $(id).value.trim();
      if (value) query.set(name, value);
    }
    query.set("limit", "100");
    await attempt("requests", async () => {
      const report = await call("GET", `${PATHS.requests}?${query}`);
      const rows = listFrom(report, "requests");
      const body = $("requests-body");
      body.replaceChildren();
      for (const entry of rows) {
        const row = el("tr");
        row.tabIndex = 0;
        for (const value of [
          entry.timestamp,
          entry.service,
          entry.method,
          entry.path,
          entry.status,
          entry.duration_ms,
        ]) {
          row.append(el("td", value ?? ""));
        }
        const show = () => {
          $("request-detail").textContent = pretty(entry);
        };
        row.addEventListener("click", show);
        row.addEventListener("keydown", (event) => {
          if (event.key === "Enter") show();
        });
        body.append(row);
      }
      const recorded = report && typeof report.recorded === "number" ? report.recorded : rows.length;
      note("requests", `${rows.length} shown of ${recorded} recorded.`);
    });
  }

  function setLive(on) {
    if (liveTimer !== null) clearInterval(liveTimer);
    liveTimer = on ? setInterval(loadRequests, LIVE_INTERVAL_MS) : null;
  }

  // Clock.
  async function loadClock() {
    await attempt("clock", async () => {
      $("clock-state").textContent = pretty(await call("GET", PATHS.clock) ?? "");
      note("clock", "");
    });
  }

  async function clockAction(path) {
    await attempt("clock", async () => {
      await call("POST", path);
      await loadClock();
    });
  }

  function clockWithQuery(path, name, inputId) {
    const value = $(inputId).value.trim();
    if (!value) {
      note("clock", `Enter a value for ${name}.`, "error");
      return;
    }
    clockAction(`${path}?${new URLSearchParams({ [name]: value })}`);
  }

  // Faults.
  async function loadFaults() {
    await attempt("faults", async () => {
      const rules = listFrom(await call("GET", PATHS.faults), "rules");
      const body = $("faults-body");
      body.replaceChildren();
      for (const saved of rules) {
        const id = saved && saved.id !== undefined ? String(saved.id) : "";
        const row = el("tr");
        row.append(el("td", id), el("td"));
        row.lastChild.append(el("pre", pretty(saved && saved.rule !== undefined ? saved.rule : saved)));
        const cell = el("td");
        if (id) {
          cell.append(button("Turn off", () => removeFault(id)));
        }
        row.append(cell);
        body.append(row);
      }
      note("faults", rules.length ? "" : "No active rules.");
    });
  }

  async function addFault() {
    let rule;
    try {
      rule = JSON.parse($("fault-rule").value);
    } catch {
      note("faults", "The rule must be valid JSON.", "error");
      return;
    }
    await attempt("faults", async () => {
      await call("POST", PATHS.faults, rule);
      await loadFaults();
    });
  }

  async function removeFault(id) {
    await attempt("faults", async () => {
      await call("DELETE", `${PATHS.faults}/${encodeURIComponent(id)}`);
      await loadFaults();
    });
  }

  // Checkpoints.
  async function loadCheckpoints() {
    await attempt("checkpoints", async () => {
      const checkpoints = listFrom(await call("GET", PATHS.checkpoints), "checkpoints");
      const list = $("checkpoints-list");
      list.replaceChildren();
      for (const checkpoint of checkpoints) {
        const name = typeof checkpoint === "string" ? checkpoint : checkpoint && checkpoint.name;
        if (!name) continue;
        const item = el("li", name);
        item.append(button("Restore", () => restoreCheckpoint(name), "copy"));
        list.append(item);
      }
      note("checkpoints", checkpoints.length ? "" : "No checkpoints.");
    });
  }

  async function createCheckpoint() {
    const name = $("checkpoint-name").value.trim();
    if (!name) {
      note("checkpoints", "Enter a checkpoint name.", "error");
      return;
    }
    await attempt("checkpoints", async () => {
      await call("POST", PATHS.checkpoints, { name });
      await loadCheckpoints();
    });
  }

  async function restoreCheckpoint(name) {
    if (!window.confirm(`Restore every running product to checkpoint "${name}"?`)) return;
    await attempt("checkpoints", async () => {
      await call("POST", `${PATHS.checkpoints}/${encodeURIComponent(name)}/restore`);
      note("checkpoints", `Restored ${name}.`);
    });
  }

  // Services.
  async function loadServices() {
    await attempt("services", async () => {
      const services = listFrom(await call("GET", PATHS.services), "services");
      const list = $("services-list");
      list.replaceChildren();
      for (const service of services) {
        const card = el("article", undefined, "service");
        card.append(el("h3", service.name));
        if (service.admin_url) card.append(el("p", `Admin: ${service.admin_url}`, "muted"));
        const endpoints = el("ul");
        for (const endpoint of listFrom(service.endpoints, "endpoints")) {
          const item = el("li", `${endpoint.name}: ${endpoint.url} (port ${endpoint.port})`);
          item.append(button("Copy URL", () => copy(String(endpoint.url), "services"), "copy"));
          endpoints.append(item);
        }
        for (const name of listFrom(service.connection_string_env, "connection_string_env")) {
          const item = el("li", `Connection string: ${name}`);
          item.append(button("Copy name", () => copy(String(name), "services"), "copy"));
          endpoints.append(item);
        }
        card.append(endpoints);
        list.append(card);
      }
      note("services", services.length ? "" : "No services registered.");
    });
  }

  // Panel switching.
  const LOADERS = {
    requests: loadRequests,
    clock: loadClock,
    faults: loadFaults,
    checkpoints: loadCheckpoints,
    services: loadServices,
  };

  function show(panel) {
    for (const tab of document.querySelectorAll("nav button[data-panel]")) {
      const selected = tab.dataset.panel === panel;
      tab.setAttribute("aria-pressed", String(selected));
      $(`panel-${tab.dataset.panel}`).hidden = !selected;
    }
    if (panel !== "requests") {
      $("requests-live").checked = false;
      setLive(false);
    }
    LOADERS[panel]();
  }

  document.addEventListener("DOMContentLoaded", () => {
    for (const tab of document.querySelectorAll("nav button[data-panel]")) {
      tab.addEventListener("click", () => show(tab.dataset.panel));
    }
    $("requests-refresh").addEventListener("click", loadRequests);
    $("requests-live").addEventListener("change", (event) => setLive(event.target.checked));
    $("clock-refresh").addEventListener("click", loadClock);
    $("clock-set").addEventListener("click", () => clockWithQuery(PATHS.clockSet, "at", "clock-at"));
    $("clock-advance").addEventListener("click", () => clockWithQuery(PATHS.clockAdvance, "by", "clock-by"));
    $("clock-freeze").addEventListener("click", () => clockAction(PATHS.clockFreeze));
    $("clock-resume").addEventListener("click", () => clockAction(PATHS.clockResume));
    $("faults-refresh").addEventListener("click", loadFaults);
    $("fault-add").addEventListener("click", addFault);
    $("checkpoints-refresh").addEventListener("click", loadCheckpoints);
    $("checkpoint-create").addEventListener("click", createCheckpoint);
    $("services-refresh").addEventListener("click", loadServices);
    loadStatus();
    show("requests");
  });
})();
