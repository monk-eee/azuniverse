// Shared DOM helpers, strict same-origin API callers, XML/JWT parsers, and toast feedback.
// textContent-only DOM creation, zero external origins, zero secret persistence.

export const MUTATION_HEADER = "x-azuniverse-ui";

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
  setTimeout(() => item.remove(), 3500);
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
  const headers = { Accept: "application/json" };
  if (method !== "GET" && method !== "HEAD") {
    headers[MUTATION_HEADER] = "1";
    headers["Content-Type"] = "application/json";
  }
  const response = await fetch(path, {
    method,
    headers,
    body: method === "GET" || method === "HEAD" ? undefined : JSON.stringify(body ?? {}),
    cache: "no-store",
    credentials: "same-origin",
    redirect: "error",
  });
  const text = await response.text();
  if (!response.ok) {
    const err = new Error(`${method} ${path} failed (${response.status})${text ? `: ${text.slice(0, 180)}` : ""}`);
    err.status = response.status;
    throw err;
  }
  if (!text) return null;
  try {
    return JSON.parse(text);
  } catch {
    return text;
  }
}

export async function exploreCall(service, path, options = {}) {
  const method = options.method || "GET";
  const endpoint = options.endpoint || "";
  const headers = Object.assign({}, options.headers || {});
  if (method !== "GET" && method !== "HEAD") {
    headers[MUTATION_HEADER] = "1";
  }
  const cleanPath = String(path || "").replace(/^\/+/, "");
  const [pathname, rawQuery] = cleanPath.split("?", 2);
  const params = new URLSearchParams(rawQuery || "");
  if (endpoint) params.set("__endpoint", endpoint);
  const qs = params.toString();
  const base = `${PATHS.explorePrefix}/${encodeURIComponent(service)}`;
  const target = `${base}${pathname ? `/${pathname}` : ""}${qs ? `?${qs}` : ""}`;

  let body = options.body;
  if (body !== undefined && body !== null && typeof body === "object" && !(body instanceof Uint8Array)) {
    headers["Content-Type"] = headers["Content-Type"] || "application/json";
    body = JSON.stringify(body);
  }

  const response = await fetch(target, {
    method,
    headers,
    body: method === "GET" || method === "HEAD" ? undefined : body,
    cache: "no-store",
    credentials: "same-origin",
    redirect: "error",
  });
  const respHeaders = {};
  response.headers.forEach((v, k) => {
    respHeaders[k.toLowerCase()] = v;
  });
  if (options.binary) {
    const bytes = new Uint8Array(await response.arrayBuffer());
    if (!response.ok) {
      const msg = new TextDecoder().decode(bytes).slice(0, 200);
      const err = new Error(`${service} ${method} /${pathname || ""} -> ${response.status}${msg ? `: ${msg}` : ""}`);
      err.status = response.status;
      throw err;
    }
    return { status: response.status, headers: respHeaders, bytes };
  }
  const text = await response.text();
  if (!response.ok) {
    const err = new Error(`${service} ${method} /${pathname || ""} -> ${response.status}${text ? `: ${text.slice(0, 200)}` : ""}`);
    err.status = response.status;
    err.body = text;
    throw err;
  }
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
