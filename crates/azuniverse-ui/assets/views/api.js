// Shared DOM helpers, strict same-origin API callers, XML/JWT parsers, and toast feedback.
// textContent-only DOM creation, zero external origins, zero secret persistence.

export const MUTATION_HEADER = "x-azuniverse-ui";
let adminToken = "";
let unlock;

export const PATHS = {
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
  fleet: "/ui/api/fleet",
  fleetDiscover: "/ui/api/fleet/discover",
  traces: "/ui/api/traces",
  explorePrefix: "/ui/api/explore",
};

export function el(tag, text, className) {
  const node = document.createElement(tag);
  if (text !== undefined && text !== null) node.textContent = String(text);
  if (className) node.className = className;
  return node;
}

export function btn(label, onClick, className = "btn-secondary") {
  const node = el("button", label, className);
  node.type = "button";
  node.addEventListener("click", onClick);
  return node;
}

export function pill(text, tone = "") {
  return el("span", text, tone ? `pill ${tone}` : "pill");
}

export function inp(placeholder, value = "", type = "text") {
  const n = el("input");
  n.type = type;
  if (placeholder) n.placeholder = placeholder;
  if (value !== undefined && value !== null && value !== "") n.value = String(value);
  return n;
}

export function sel(options, value) {
  const n = el("select");
  for (const opt of options) {
    const [v, lbl] = Array.isArray(opt) ? opt : [opt, opt];
    const o = el("option", lbl);
    o.value = String(v);
    n.append(o);
  }
  if (value !== undefined) n.value = String(value);
  return n;
}

export const toolbar = (...nodes) => { const d = el("div", undefined, "toolbar"); d.append(...nodes); return d; };
export const fieldRow = (...nodes) => { const d = el("div", undefined, "field-row"); d.append(...nodes); return d; };

export function splitView(narrow = true) {
  const split = el("div", undefined, narrow ? "split-narrow" : "split");
  const [left, right] = [el("div", undefined, "panel-box"), el("div", undefined, "panel-box")];
  split.append(left, right);
  return { split, left, right };
}

export function makeTable(headers) {
  const wrap = el("div", undefined, "table-wrap");
  const [table, thead, hr, tbody] = [el("table"), el("thead"), el("tr"), el("tbody")];
  for (const h of headers) hr.append(el("th", h));
  thead.append(hr);
  table.append(thead, tbody);
  wrap.append(table);
  return { wrap, table, tbody };
}

export function emptyRow(tbody, cols, msg) {
  const [tr, td] = [el("tr"), el("td", msg, "muted")];
  td.colSpan = cols;
  tr.append(td);
  tbody.append(tr);
}

export function addRow(tbody, cells, onClick) {
  const tr = el("tr", undefined, onClick ? "clickable" : undefined);
  for (const c of cells) {
    if (c instanceof Node) { const td = el("td"); td.append(c); tr.append(td); }
    else if (Array.isArray(c)) {
      const td = el("td");
      if (c[0] instanceof Node) td.append(...c);
      else { td.textContent = c[0] ?? ""; if (c[1]) td.className = c[1]; }
      tr.append(td);
    } else tr.append(el("td", c ?? "--", "mono small"));
  }
  if (onClick) tr.addEventListener("click", onClick);
  tbody.append(tr);
  return tr;
}

export async function tryRun(fn) {
  try { return await fn(); } catch (err) { toast(err.message, "err"); return null; }
}

export async function makeTabs(root, modes) {
  const [tabs, body, btns] = [el("div", undefined, "subtabs"), el("div"), []];
  async function select(id, fn) {
    for (const b of btns) b.setAttribute("aria-selected", String(b.dataset.tab === id));
    body.replaceChildren(el("p", "Loading…", "muted small"));
    await fn(body);
  }
  for (const [id, label, fn] of modes) {
    const b = el("button", label, "subtab");
    b.type = "button";
    b.dataset.tab = id;
    b.setAttribute("aria-selected", String(id === modes[0][0]));
    b.addEventListener("click", () => select(id, fn));
    btns.push(b);
    tabs.append(b);
  }
  root.append(tabs, body);
  await select(modes[0][0], modes[0][2]);
}

export const encodePath = (path) => String(path || "").split("/").filter(Boolean).map(encodeURIComponent).join("/");
export const csv = (str) => String(str || "").split(",").map((s) => s.trim()).filter(Boolean);
export const fmtUnix = (secs) => (Number.isFinite(Number(secs)) && Number(secs) > 0 ? new Date(Number(secs) * 1000).toISOString().replace(".000Z", "Z") : "--");

export async function confirmDel(msg, fn) {
  if (!window.confirm(msg)) return false;
  try { await fn(); return true; } catch (err) { toast(err.message, "err"); return false; }
}

export function viewHead(title, subtitle, actions = []) {
  const wrap = el("div", undefined, "view-head");
  const left = el("div");
  left.append(el("h1", title));
  if (subtitle) left.append(el("p", subtitle, "muted small"));
  wrap.append(left);
  if (actions.length) {
    const right = el("div", undefined, "view-actions");
    for (const action of actions) right.append(action);
    wrap.append(right);
  }
  return wrap;
}

export function emptyState(title, detail, launchCmd) {
  const box = el("div", undefined, "empty-state");
  box.append(el("h3", title), el("p", detail, "muted small"));
  if (launchCmd) {
    const row = el("div", undefined, "launch-cmd");
    row.append(
      el("span", launchCmd, "mono"),
      btn("Copy", () => copyText(launchCmd), "btn-secondary btn-sm"),
    );
    box.append(row);
  }
  return box;
}

export function kvList(pairs) {
  const dl = el("dl", undefined, "kv-list");
  for (const [k, v] of pairs) {
    dl.append(el("dt", k), el("dd", v ?? "--", "mono"));
  }
  return dl;
}

export function pretty(value) {
  return typeof value === "string" ? value : JSON.stringify(value, null, 2);
}

export function fmtBytes(bytes) {
  const n = Number(bytes);
  if (!Number.isFinite(n) || n < 0) return "--";
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KiB`;
  return `${(n / (1024 * 1024)).toFixed(2)} MiB`;
}

export function toast(message, tone = "") {
  const host = document.getElementById("toast-region");
  if (!host) return;
  const item = el("div", message, tone ? `toast ${tone}` : "toast");
  host.append(item);
  // A refusal can be a few sentences; leave time to read it.
  setTimeout(() => item.remove(), Math.max(3500, String(message).length * 60));
}

export async function copyText(text, label) {
  try {
    await navigator.clipboard.writeText(String(text));
    toast(label ? `Copied ${label}` : "Copied to clipboard", "ok");
  } catch {
    toast("Browser refused clipboard access", "err");
  }
}

export async function apiCall(method, path, body) {
  const { json, text } = await request(path, { method, headers: { Accept: "application/json" }, body: body ?? {} });
  return json ?? (text || null);
}

function explorerUrl(service, path, endpoint) {
  const cleanPath = String(path || "").replace(/^\/+/, "");
  const [pathname, rawQuery] = cleanPath.split("?", 2);
  const params = new URLSearchParams(rawQuery || "");
  if (endpoint) params.set("__endpoint", endpoint);
  const qs = params.toString();
  const base = `${PATHS.explorePrefix}/${encodeURIComponent(service)}`;
  return `${base}${pathname ? `/${pathname}` : ""}${qs ? `?${qs}` : ""}`;
}

export async function download(service, path, filename, endpoint) {
  await tryRun(async () => {
    if (!navigator.serviceWorker || !crypto.randomUUID) {
      throw new Error("Streaming downloads require a secure Workbench origin (loopback or HTTPS).");
    }
    await apiCall("GET", PATHS.status);
    await navigator.serviceWorker.register("/ui/download.js", { scope: "/ui" });
    const worker = (await navigator.serviceWorker.ready).active;
    const id = crypto.randomUUID();
    const channel = new MessageChannel();
    await new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        channel.port1.close();
        reject(new Error("The browser download worker did not answer."));
      }, 5000);
      channel.port1.onmessage = ({ data }) => {
        clearTimeout(timer);
        channel.port1.close();
        if (data === id) resolve();
        else reject(new Error("The browser download worker refused the request."));
      };
      worker.postMessage({ id, url: explorerUrl(service, path, endpoint), token: adminToken, filename }, [channel.port2]);
    });
    const link = el("a");
    link.href = `/ui/download/${id}`;
    // A navigation reaches the worker; Chromium bypasses it for an <a download>.
    link.click();
  });
}

export async function exploreCall(service, path, options = {}) {
  try {
    return await request(explorerUrl(service, path, options.endpoint), options);
  } catch (error) {
    if (!(error instanceof TypeError) && error.status !== 502) throw error;
    const hint = `Could not reach ${service}. Check that the host and ${service} are running and verify the endpoint in Fleet Overview.`;
    throw Object.assign(new Error(error.status ? `${hint} ${error.message}` : hint), { status: error.status });
  }
}

// The sentence a registry (`errors[0].message`) or an admin API (`error_description`) wrote for people.
function refusal(text) {
  try {
    const json = JSON.parse(text);
    const message = json?.errors?.[0]?.message ?? json?.error_description;
    return typeof message === "string" && message ? message : null;
  } catch {
    return null;
  }
}

function requestAdminToken() {
  if (!unlock) {
    unlock = new Promise((resolve, reject) => {
      const dialog = el("dialog");
      const form = el("form");
      const token = inp("Admin token", "", "password");
      token.setAttribute("aria-label", "Admin token");
      token.autocomplete = "off";
      token.required = true;
      const submit = el("button", "Unlock Workbench", "btn-primary");
      form.append(el("p", "Use the admin token from the file or variable named at host startup."),
        token, submit, btn("Cancel", () => dialog.close()));
      dialog.append(form);
      dialog.addEventListener("close", () => {
        dialog.remove();
        reject(new Error("Workbench is locked. Reload to enter the admin token."));
      }, { once: true });
      form.addEventListener("submit", (event) => {
        event.preventDefault();
        adminToken = token.value.trim();
        token.value = "";
        resolve(adminToken);
        dialog.close();
      });
      document.body.append(dialog);
      dialog.showModal();
    }).finally(() => { unlock = undefined; });
  }
  return unlock;
}

function adminChallenge(response) {
  return response.status === 401 &&
    response.headers.get("www-authenticate")?.startsWith('Bearer realm="azuniverse admin"');
}

async function request(url, { method = "GET", headers, body, preview, signal, keepalive }) {
  if (new URL(url, location.href).origin !== location.origin) {
    throw new Error("Workbench API calls must stay on the same origin.");
  }
  headers = new Headers(headers);
  if (headers.has("authorization")) {
    headers.set("x-azuniverse-upstream-authorization", headers.get("authorization"));
    headers.delete("authorization");
  }
  if (method === "GET" || method === "HEAD") body = undefined;
  else headers.set(MUTATION_HEADER, "1");
  if (body && typeof body === "object" && !(body instanceof Uint8Array) && !(body instanceof Blob)) {
    if (!headers.has("content-type")) headers.set("content-type", "application/json");
    body = JSON.stringify(body);
  }

  const send = (token) => {
    if (token) headers.set("authorization", `Bearer ${token}`);
    return fetch(url, {
      method, headers, body, signal, keepalive,
      cache: "no-store",
      credentials: "omit",
      redirect: "error",
    });
  };
  const sent = adminToken;
  let response = await send(sent);
  if (adminChallenge(response)) {
    await response.body?.cancel();
    if (adminToken === sent) adminToken = "";
    const replacement = adminToken || await requestAdminToken();
    response = await send(replacement);
    if (adminChallenge(response) && adminToken === replacement) adminToken = "";
  }
  const respHeaders = Object.fromEntries(response.headers);
  if (preview || !response.ok) {
    const bytes = new Uint8Array(response.ok ? preview : 4096);
    let n = 0;
    for await (const chunk of response.body ?? []) {
      const part = chunk.subarray(0, bytes.length - n);
      bytes.set(part, n);
      n += part.length;
      if (n === bytes.length) break;
    }
    const part = bytes.subarray(0, n);
    if (response.ok) return { headers: respHeaders, bytes: part };
    const text = new TextDecoder().decode(part);
    const err = new Error(refusal(text) ?? `${method} ${url.split("?")[0]} (${response.status}): ${text.slice(0, 200)}`);
    err.status = response.status;
    throw err;
  }
  const text = await response.text();
  let json = null;
  try {
    if (text && (respHeaders["content-type"] || "").includes("json")) {
      json = JSON.parse(text);
    }
  } catch {
    json = null;
  }
  return { status: response.status, headers: respHeaders, text, json };
}

export function xmlDoc(text) {
  return new DOMParser().parseFromString(text || "<empty/>", "application/xml");
}

export function xmlAll(root, tagName) {
  const ns = root.getElementsByTagNameNS ? Array.from(root.getElementsByTagNameNS("*", tagName)) : [];
  return ns.length ? ns : Array.from(root.getElementsByTagName(tagName));
}

export function xmlText(node, tagName) {
  const found = xmlAll(node, tagName)[0];
  return found ? (found.textContent || "").trim() : "";
}

export function tryDecodeBase64(raw) {
  const s = String(raw || "").trim();
  if (!s || s.length % 4 !== 0 || !/^[A-Za-z0-9+/]+={0,2}$/.test(s)) return null;
  try {
    const bin = atob(s);
    const bytes = Uint8Array.from(bin, (c) => c.charCodeAt(0));
    const decoded = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
    return /[\x00-\x08\x0E-\x1F]/.test(decoded) ? null : decoded;
  } catch {
    return null;
  }
}

export function encodeBase64(text) {
  const bytes = new TextEncoder().encode(String(text));
  let bin = "";
  for (const b of bytes) bin += String.fromCharCode(b);
  return btoa(bin);
}

export function downloadBytes(bytes, filename, mime = "application/octet-stream") {
  const blob = new Blob([bytes], { type: mime });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export function decodeJwt(token) {
  const parts = String(token || "").trim().split(".");
  if (parts.length < 2) return null;
  const decodePart = (segment) => {
    const norm = segment.replace(/-/g, "+").replace(/_/g, "/");
    const padded = norm + "=".repeat((4 - (norm.length % 4)) % 4);
    const bin = atob(padded);
    const bytes = Uint8Array.from(bin, (c) => c.charCodeAt(0));
    return JSON.parse(new TextDecoder().decode(bytes));
  };
  try {
    return {
      header: decodePart(parts[0]),
      payload: decodePart(parts[1]),
      signature: parts[2] || "",
    };
  } catch {
    return null;
  }
}

export function statusTone(status) {
  const n = Number(status);
  if (n >= 200 && n < 300) return "ok";
  if (n >= 300 && n < 400) return "info";
  if (n >= 400 && n < 500) return "warn";
  if (n >= 500) return "err";
  return "";
}
