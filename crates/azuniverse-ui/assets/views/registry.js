// Container Registry Explorer (Azcrate): OCI v2 Repositories, Tags, Manifests, and Layers.

import {
  btn,
  copyText,
  el,
  emptyState,
  exploreCall,
  fmtBytes,
  kvList,
  pill,
  pretty,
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
  root.append(
    viewHead("Container Registry Explorer", "Browse OCI v2 repositories, image tags, manifests, digests, and layer sizes on Azcrate.", [
      pill(running ? "azcrate online" : "azcrate stopped", running ? "ok" : ""),
      btn("Refresh", () => renderRegistry(root, ctx)),
    ]),
  );

  if (!running) {
    root.append(
      emptyState(
        "Azcrate is not registered with this host",
        "Start Azcrate with azuniverse up --with azcrate or run azcrate serve.",
        "azcrate serve",
      ),
    );
    return;
  }

  const split = el("div", undefined, "split-narrow");
  const left = el("div", undefined, "panel-box");
  const right = el("div", undefined, "panel-box");
  split.append(left, right);
  root.append(split);

  const repoList = el("ul", undefined, "item-list");
  left.append(el("h3", "Repositories"), repoList);
  right.append(el("h3", "Tags & Manifest Inspector"), el("p", "Select a repository to inspect its tags and layers.", "muted small"));

  let selectedRepo = null;

  async function inspectTag(repo, tag) {
    const out = right.querySelector("#manifest-detail");
    if (!out) return;
    out.replaceChildren(el("p", "Fetching manifest…", "muted small"));
    try {
      const res = await exploreCall("azcrate", `v2/${repo}/manifests/${encodeURIComponent(tag)}`, {
        headers: { Accept: MANIFEST_ACCEPT },
      });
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
          if (!window.confirm(`Delete ${repo}@${digest}?`)) return;
          try {
            await exploreCall("azcrate", `v2/${repo}/manifests/${encodeURIComponent(digest)}`, {
              method: "DELETE",
            });
            toast(`Deleted ${repo}:${tag}`, "ok");
            await loadTags(repo);
          } catch (err) {
            toast(err.message, "err");
          }
        }, "btn-danger btn-sm"),
      );

      out.append(
        head,
        kvList([
          ["Digest", digest],
          ["MediaType", manifest.mediaType || res.headers["content-type"] || "--"],
          ["Layers", `${layers.length} (${fmtBytes(totalSize)})`],
        ]),
        el("pre", pretty(manifest), "code-block"),
      );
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
      const res = await exploreCall("azcrate", `v2/${repo}/tags/list`);
      const tags = res.json?.tags || [];
      if (!tags.length) {
        tagRow.append(el("span", "No tags pushed yet.", "muted small"));
        return;
      }
      for (const tag of tags) {
        tagRow.append(btn(tag, () => inspectTag(repo, tag), "chip-btn"));
      }
      await inspectTag(repo, tags[0]);
    } catch (err) {
      detail.append(el("p", err.message, "muted small"));
    }
  }

  async function loadCatalog() {
    repoList.replaceChildren();
    try {
      const res = await exploreCall("azcrate", "v2/_catalog?n=100");
      const repos = res.json?.repositories || [];
      if (!repos.length) {
        repoList.append(el("li", "No repositories pushed yet.", "muted small"));
        return;
      }
      if (!selectedRepo || !repos.includes(selectedRepo)) selectedRepo = repos[0];
      for (const repo of repos) {
        const li = el("li", undefined, repo === selectedRepo ? "item-row selected" : "item-row");
        li.append(el("span", repo, "mono"));
        li.addEventListener("click", () => {
          selectedRepo = repo;
          loadCatalog();
        });
        repoList.append(li);
      }
      await loadTags(selectedRepo);
    } catch (err) {
      repoList.append(el("li", err.message, "muted small"));
    }
  }

  await loadCatalog();
}
