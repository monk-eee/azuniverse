// One-use handoff: stream without putting the admin token in a URL or storage.
const downloads = new Map();
const prefix = "/ui/download/";

self.addEventListener("install", (event) => event.waitUntil(self.skipWaiting()));
self.addEventListener("activate", (event) => event.waitUntil(self.clients.claim()));
self.addEventListener("message", ({ data, ports, source }) => {
  const { id, url, token, filename } = data ?? {};
  const port = ports[0];
  if (!port || !source || typeof id !== "string" ||
      !/^[0-9a-f-]{36}$/.test(id) || typeof url !== "string" ||
      !url.startsWith("/ui/api/explore/") || typeof token !== "string" ||
      token.length > 512 || typeof filename !== "string" || filename.length > 1024 ||
      downloads.size >= 16) {
    port?.postMessage(null);
    return;
  }
  const target = new URL(url, self.location.origin);
  if (target.origin !== self.location.origin || !target.pathname.startsWith("/ui/api/explore/")) {
    port.postMessage(null);
    return;
  }
  const entry = { target, token, filename, expires: Date.now() + 10000 };
  downloads.set(id, entry);
  setTimeout(() => { if (downloads.get(id) === entry) downloads.delete(id); }, 10000);
  port.postMessage(id);
});

self.addEventListener("fetch", (event) => {
  const { pathname } = new URL(event.request.url);
  if (event.request.method !== "GET" || !pathname.startsWith(prefix)) return;
  const id = pathname.slice(prefix.length);
  const entry = downloads.get(id);
  downloads.delete(id);
  event.respondWith((async () => {
    if (!entry || entry.expires < Date.now()) return new Response("Download expired.", { status: 404 });
    const headers = entry.token ? { authorization: `Bearer ${entry.token}` } : {};
    const response = await fetch(entry.target, { headers, cache: "no-store", credentials: "omit", redirect: "error" });
    if (!response.ok) return new Response(`Download failed (${response.status}).`, { status: response.status });
    const downloadHeaders = new Headers({ "content-type": "application/octet-stream", "cache-control": "no-store" });
    const filename = encodeURIComponent(entry.filename.toWellFormed())
      .replace(/['()*]/g, (char) => `%${char.charCodeAt(0).toString(16)}`);
    downloadHeaders.set("content-disposition", `attachment; filename*=UTF-8''${filename}`);
    return new Response(response.body, { headers: downloadHeaders });
  })());
});
