// Azuniverse modern workbench shell entrypoint (ADR-0012).
// Pure vanilla ES modules, zero external origins, textContent-only DOM, zero secret storage.

import { PATHS, apiCall, el, toast } from "./views/api.js";
import { renderCheckpoints, renderFaults, renderFleet, renderTraces } from "./views/workbench.js";
import { renderStorage } from "./views/storage.js";
import { renderKeyVault } from "./views/keyvault.js";
import { renderServiceBus } from "./views/servicebus.js";
import { renderEntra } from "./views/entra.js";
import { renderRegistry } from "./views/registry.js";
import { renderAzforge } from "./views/azforge.js";

const THEME_KEY = "azuniverse.theme";

const VIEWS = {
  fleet: { label: "Fleet Overview", group: "Workbench", render: renderFleet },
  traces: { label: "Unified Trace Stream", group: "Workbench", render: renderTraces },
  faults: { label: "Fault Studio", group: "Workbench", render: renderFaults },
  checkpoints: { label: "Checkpoints", group: "Workbench", render: renderCheckpoints },
  storage: { label: "Storage Explorer (azuifer)", group: "Explorers", render: renderStorage },
  keyvault: { label: "Key Vault Explorer (azcipher)", group: "Explorers", render: renderKeyVault },
  servicebus: { label: "Service Bus Explorer (azbus)", group: "Explorers", render: renderServiceBus },
  entra: { label: "Entra ID Explorer (azguard)", group: "Explorers", render: renderEntra },
  registry: { label: "Registry Explorer (azcrate)", group: "Explorers", render: renderRegistry },
  azforge: { label: "Git Explorer (azforge)", group: "Explorers", render: renderAzforge },
};

const $ = (id) => document.getElementById(id);

let currentView = "fleet";
let leaveHooks = [];
let clockState = null;

const ctx = {
  fleet: null,
  isRunning(serviceName) {
    const list = ctx.fleet?.services || [];
    return list.some(
      (s) => String(s.name || "").toLowerCase() === serviceName.toLowerCase() && s.state !== "unreachable",
    );
  },
  onLeave(fn) {
    leaveHooks.push(fn);
  },
  async refreshFleet() {
    try {
      ctx.fleet = await apiCall("GET", PATHS.fleet);
    } catch {
      ctx.fleet = null;
    }
    syncNavBadges();
    await refreshClock();
    return ctx.fleet;
  },
  navigate(viewId) {
    openView(viewId);
  },
};

function syncNavBadges() {
  const services = ctx.fleet?.services || [];
  const fleetEl = $("nav-count-fleet");
  if (fleetEl) fleetEl.textContent = String(services.filter((s) => s.ready).length);
  const faultEl = $("nav-count-faults");
  if (faultEl && ctx.fleet?.faults) faultEl.textContent = String(ctx.fleet.faults.count ?? 0);
  const cpEl = $("nav-count-checkpoints");
  if (cpEl && ctx.fleet?.checkpoints) cpEl.textContent = String(ctx.fleet.checkpoints.count ?? 0);

  for (const name of ["azuifer", "azcipher", "azbus", "azguard", "azcrate", "azforge"]) {
    const dot = $(`dot-${name}`);
    if (!dot) continue;
    const svc = services.find((s) => String(s.name || "").toLowerCase() === name);
    dot.className = "dot";
    if (svc) {
      if (svc.state === "healthy") dot.classList.add("ok");
      else if (svc.state === "degraded") dot.classList.add("warn");
      else dot.classList.add("err");
    }
  }
}

async function loadStatus() {
  try {
    const status = await apiCall("GET", PATHS.status);
    const label = status && typeof status === "object"
      ? [status.product, status.version ? `v${status.version}` : ""].filter(Boolean).join(" ")
      : "online";
    $("status").textContent = label || "online";
  } catch (err) {
    $("status").textContent = err.message;
  }
}

// ── Global TestClock Bar ─────────────────────────────────────────────────────

async function refreshClock() {
  const bar = $("global-clock");
  if (!bar) return;
  try {
    const data = await apiCall("GET", PATHS.clock);
    if (!data || typeof data !== "object") {
      bar.hidden = true;
      return;
    }
    clockState = data;
    bar.hidden = false;
    const iso = data.iso
      || (typeof data.unix_ms === "number" ? new Date(data.unix_ms).toISOString().replace(".000Z", "Z") : "--");
    clockState.iso = iso;
    $("clock-iso").textContent = iso;
    $("clock-dot").classList.toggle("frozen", Boolean(data.frozen));
    $("clock-toggle").textContent = data.frozen ? "Resume" : "Freeze";
  } catch {
    clockState = null;
    bar.hidden = true;
  }
}

async function runClockMutation(path, label) {
  try {
    await apiCall("POST", path);
    await refreshClock();
    toast(label, "ok");
  } catch (err) {
    toast(err.message, "err");
  }
}

// `advance` only moves forward, so going back sets an earlier time.
async function moveClockBack(ms, label) {
  let at;
  try {
    const { unix_ms: now } = await apiCall("GET", PATHS.clock);
    at = new Date(now - ms).toISOString();
  } catch (err) {
    toast(err.message, "err");
    return;
  }
  await runClockMutation(`${PATHS.clockSet}?${new URLSearchParams({ at })}`, label);
}

function wireClockBar() {
  for (const backBtn of document.querySelectorAll("[data-clock-back-ms]")) {
    backBtn.addEventListener("click", () =>
      moveClockBack(Number(backBtn.dataset.clockBackMs), `Clock shifted by ${backBtn.textContent}`));
  }
  for (const stepBtn of document.querySelectorAll("[data-clock-step]")) {
    stepBtn.addEventListener("click", () => {
      const by = stepBtn.dataset.clockStep;
      const q = new URLSearchParams({ by });
      runClockMutation(`${PATHS.clockAdvance}?${q}`, `Clock shifted by ${by}`);
    });
  }
  $("clock-toggle").addEventListener("click", () => {
    if (clockState?.frozen) {
      runClockMutation(PATHS.clockResume, "Clock resumed");
    } else {
      runClockMutation(PATHS.clockFreeze, "Clock frozen");
    }
  });
  const dlg = $("clock-dialog");
  $("clock-set-open").addEventListener("click", () => {
    $("clock-input-at").value = clockState?.iso || new Date().toISOString();
    dlg.showModal();
  });
  $("clock-cancel").addEventListener("click", () => dlg.close());
  $("clock-form").addEventListener("submit", async (e) => {
    e.preventDefault();
    const at = $("clock-input-at").value.trim();
    if (!at) return;
    dlg.close();
    const q = new URLSearchParams({ at });
    await runClockMutation(`${PATHS.clockSet}?${q}`, `Clock set to ${at}`);
  });
}

// ── Theme Toggle (only non-sensitive UI preference in localStorage) ──────────

function applyTheme(theme) {
  const next = theme === "light" ? "light" : "dark";
  document.documentElement.setAttribute("data-theme", next);
  try {
    window.localStorage.setItem(THEME_KEY, next);
  } catch {
    // Ignore restricted storage contexts.
  }
}

function initTheme() {
  let saved = "dark";
  try {
    const val = window.localStorage.getItem(THEME_KEY);
    if (val === "light" || val === "dark") saved = val;
  } catch {
    saved = "dark";
  }
  applyTheme(saved);
  $("theme-toggle").addEventListener("click", () => {
    const cur = document.documentElement.getAttribute("data-theme");
    applyTheme(cur === "light" ? "dark" : "light");
  });
}

// ── Command Palette (Cmd/Ctrl + K) ───────────────────────────────────────────

function wirePalette() {
  const dlg = $("cmd-palette");
  const input = $("palette-input");
  const list = $("palette-list");
  let activeIdx = 0;
  let currentCommands = [];

  function buildCommands() {
    const cmds = Object.entries(VIEWS).map(([id, def]) => ({
      title: def.label,
      meta: def.group,
      run: () => openView(id),
    }));
    cmds.push(
      {
        title: "Toggle Dark / Light Theme",
        meta: "Action",
        run: () => $("theme-toggle").click(),
      },
      {
        title: "Refresh Fleet Health",
        meta: "Action",
        run: async () => {
          const view = currentView;
          const focus = document.activeElement;
          await ctx.refreshFleet();
          if (currentView === view && document.activeElement === focus) await openView(view);
        },
      },
    );
    if (clockState) {
      cmds.push(
        {
          title: clockState.frozen ? "Resume TestClock" : "Freeze TestClock",
          meta: "Clock",
          run: () => $("clock-toggle").click(),
        },
        {
          title: "Advance TestClock +1 hour",
          meta: "Clock",
          run: () => runClockMutation(`${PATHS.clockAdvance}?by=PT1H`, "Clock shifted +1h"),
        },
      );
    }
    return cmds;
  }

  function renderList() {
    const q = input.value.trim().toLowerCase();
    currentCommands = buildCommands().filter(
      (c) => !q || c.title.toLowerCase().includes(q) || c.meta.toLowerCase().includes(q),
    );
    activeIdx = Math.min(activeIdx, Math.max(0, currentCommands.length - 1));
    list.replaceChildren();
    if (!currentCommands.length) {
      list.append(el("li", "No matching commands.", "palette-item muted"));
      return;
    }
    currentCommands.forEach((cmd, idx) => {
      const li = el("li", undefined, "palette-item");
      li.setAttribute("role", "option");
      li.setAttribute("aria-selected", String(idx === activeIdx));
      li.append(el("span", cmd.title), el("span", cmd.meta, "muted small mono"));
      li.addEventListener("click", () => {
        dlg.close();
        cmd.run();
      });
      list.append(li);
    });
  }

  function openPalette() {
    input.value = "";
    activeIdx = 0;
    renderList();
    dlg.showModal();
    input.focus();
  }

  $("palette-open").addEventListener("click", openPalette);
  input.addEventListener("input", () => {
    activeIdx = 0;
    renderList();
  });
  input.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      activeIdx = Math.min(activeIdx + 1, Math.max(0, currentCommands.length - 1));
      renderList();
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      activeIdx = Math.max(activeIdx - 1, 0);
      renderList();
    } else if (e.key === "Enter" && currentCommands[activeIdx]) {
      e.preventDefault();
      dlg.close();
      currentCommands[activeIdx].run();
    }
  });
  dlg.addEventListener("click", (e) => {
    if (e.target === dlg) dlg.close();
  });

  document.addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
      e.preventDefault();
      if (dlg.open) dlg.close();
      else openPalette();
    }
  });
}

// ── View Router ──────────────────────────────────────────────────────────────

async function openView(viewId) {
  const id = VIEWS[viewId] ? viewId : "fleet";
  for (const fn of leaveHooks) {
    try {
      fn();
    } catch {
      // Ignore cleanup errors.
    }
  }
  leaveHooks = [];
  currentView = id;

  if (window.location.hash !== `#${id}`) {
    window.history.replaceState(null, "", `#${id}`);
  }
  for (const item of document.querySelectorAll(".rail-item[data-view]")) {
    if (item.dataset.view === id) item.setAttribute("aria-current", "page");
    else item.removeAttribute("aria-current");
  }

  const root = $("workspace");
  await VIEWS[id].render(root, ctx);
}

document.addEventListener("DOMContentLoaded", async () => {
  initTheme();
  wireClockBar();
  wirePalette();

  const shell = document.querySelector(".shell");
  $("rail-toggle").addEventListener("click", () => {
    const collapsed = shell.classList.toggle("rail-collapsed");
    $("rail-toggle").setAttribute("aria-expanded", String(!collapsed));
  });

  for (const item of document.querySelectorAll(".rail-item[data-view]")) {
    item.addEventListener("click", () => openView(item.dataset.view));
  }

  window.addEventListener("hashchange", () => {
    const hash = window.location.hash.replace(/^#/, "");
    if (VIEWS[hash] && hash !== currentView) openView(hash);
  });

  await Promise.all([loadStatus(), ctx.refreshFleet()]);
  if (!$("workspace").childElementCount) {
    const initial = window.location.hash.replace(/^#/, "");
    await openView(VIEWS[initial] ? initial : "fleet");
  }
});

