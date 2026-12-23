// Container Registry Explorer (Azcrate): OCI v2 Repositories, Tags, Manifests, and Layers.

import {
  btn,
  confirmDel,
  copyText,
  download,
  el,
  emptyState,
  exploreCall,
  fmtBytes,
  kvList,
  pill,
  pretty,
  splitView,
  toast,
  viewHead,
} from "./api.js";

const MANIFEST_ACCEPT = [
  "application/vnd.oci.image.manifest.v1+json",
  "application/vnd.oci.image.index.v1+json",
  "application/vnd.docker.distribution.manifest.v2+json",
  "application/vnd.docker.distribution.manifest.list.v2+json",
].join(", ");

export async function renderRegistry(root, ctx) {
  root.replaceChildren();
  const running = ctx.isRunning("azcrate");
  root.append(viewHead("Container Registry Explorer", "Browse OCI v2 repositories, image tags, manifests, digests, and layer sizes on Azcrate.", [
    pill(running ? "azcrate online" : "azcrate stopped", running ? "ok" : ""),
    btn("Refresh", () => renderRegistry(root, ctx)),
  ]));

  if (!running) {
    root.append(emptyState("Azcrate is not registered with this host", "Start Azcrate separately. In this POSIX command, replace <registry-url> with your running local registry URL. Use it only on loopback: it serves plain HTTP without sign-in.", `AZUNIVERSE_ADMIN_URL=${window.location.origin} azcrate serve --in-memory --allow-insecure-http --registry <registry-url>`));
    return;
  }

  const { split, left, right } = splitView(true);
  root.append(split);
  const repoList = el("ul", undefined, "item-list");
  left.append(el("h3", "Repositories"), repoList);
  right.append(el("h3", "Tags & Manifest Inspector"), el("p", "Select a repository to inspect its tags and layers.", "muted small"));

  // Keep the registered target and path. A registry Link supplies only the next query.
  async function pages(path, key, list, append) {
    let query = "";
    const seen = new Set();
    const more = btn("Load more", () => page().catch((err) => toast(err.message, "err")));
    async function page() {
      more.disabled = true;
      try {
        const { json, headers } = await exploreCall("azcrate", path + query);
        if (!list.isConnected) return;
        const next = headers.link?.match(/<([^>]+)>;\s*rel="?next"?/i)?.[1];
        const items = json?.[key] || [];
        more.remove();
        for (const item of items) append(item);
        if (next) {
          const url = new URL(next, `${location.origin}/${path}`);
          if (url.pathname !== `/${path}` || !url.search || seen.has(url.search) || url.searchParams.has("__endpoint")) {
            throw new Error("Invalid registry page link");
          }
          query = url.search;
          seen.add(query);
          list.append(more);
        }
        return items[0];
      } finally {
        more.disabled = false;
      }
    }
    return page();
  }

  async function inspectTag(repo, tag) {
    const out = right.querySelector("#manifest-detail");
    if (!out) return;
    out.replaceChildren(el("p", "Fetching manifest…", "muted small"));
    try {
      const res = await exploreCall("azcrate", `v2/${repo}/manifests/${encodeURIComponent(tag)}`, { headers: { Accept: MANIFEST_ACCEPT } });
      const digest = res.headers["docker-content-digest"] || "--";
      const manifest = res.json || {};
      const layers = Array.isArray(manifest.layers) ? manifest.layers : [];
      const totalSize = layers.reduce((sum, l) => sum + (Number(l.size) || 0), 0);
      out.replaceChildren();
      const head = el("div", undefined, "card-head");
      head.append(
        el("h4", `${repo}:${tag}`, "mono"),
        btn("Copy Digest", () => copyText(digest, "digest"), "btn-secondary btn-sm"),
        btn("Delete Manifest", async () => {
          if (!digest || digest === "--") return;
          if (await confirmDel(`Delete ${repo}@${digest}?`, async () => {
            await exploreCall("azcrate", `v2/${repo}/manifests/${encodeURIComponent(digest)}`, { method: "DELETE" });
            toast(`Deleted ${repo}:${tag}`, "ok");
          })) await loadTags(repo);
        }, "btn-danger btn-sm"),
      );
      out.append(head, kvList([["Digest", digest], ["MediaType", manifest.mediaType || res.headers["content-type"] || "--"], ["Layers", `${layers.length} (${fmtBytes(totalSize)})`]]), el("pre", pretty(manifest), "code-block"));
      for (const { digest } of layers) {
        out.append(btn(`Download ${digest}`, () => download("azcrate", `v2/${repo}/blobs/${encodeURIComponent(digest)}`, digest)));
      }
    } catch (err) {
      out.replaceChildren(el("p", err.message, "muted small"));
    }
  }

  async function loadTags(repo) {
    right.replaceChildren(el("h3", `Repository: ${repo}`));
    const tagRow = el("div", undefined, "toolbar");
    const detail = el("div");
    detail.id = "manifest-detail";
    right.append(tagRow, detail);
    try {
      const first = await pages(`v2/${repo}/tags/list`, "tags", tagRow,
        (tag) => tagRow.append(btn(tag, () => inspectTag(repo, tag), "chip-btn")));
      if (!first) return tagRow.append(el("span", "No tags pushed yet.", "muted small"));
      await inspectTag(repo, first);
    } catch (err) {
      detail.append(el("p", err.message, "muted small"));
    }
  }

  async function loadCatalog() {
    repoList.replaceChildren();
    try {
      const first = await pages("v2/_catalog", "repositories", repoList, (repo) => {
        const li = el("li", undefined, "item-row");
        li.append(btn(repo, () => {
          repoList.querySelector(".selected")?.classList.remove("selected");
          li.classList.add("selected");
          loadTags(repo);
        }, "mono"));
        repoList.append(li);
      });
      if (!first) return repoList.append(el("li", "No repositories pushed yet.", "muted small"));
      repoList.firstChild.classList.add("selected");
      await loadTags(first);
    } catch (err) {
      repoList.append(el("li", err.message, "muted small"));
    }
  }

  await loadCatalog();
}
