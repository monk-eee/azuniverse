// Storage Explorer (Azuifer): Blobs, Queues, Tables, Data Lake (DFS), and Files
// via /ui/api/explore/azuifer (server-side loopback SharedKey / SharedKeyLite signed).

import {
  addRow,
  btn,
  confirmDel,
  download,
  downloadBytes,
  el,
  emptyRow,
  emptyState,
  encodeBase64,
  encodePath,
  exploreCall,
  fmtBytes,
  inp,
  kvList,
  makeTable,
  makeTabs,
  pill,
  pretty,
  sel,
  splitView,
  toast,
  toolbar,
  tryDecodeBase64,
  tryRun,
  viewHead,
  xmlAll,
  xmlDoc,
  xmlText,
} from "./api.js";

const ACCOUNT = "devstoreaccount1";
const ODATA_JSON = { Accept: "application/json;odata=nometadata" };
const ENC = new TextEncoder();
const MIB = 1024 * 1024;
const enc = encodeURIComponent;
const az = (endpoint, path, opts = {}) => exploreCall("azuifer", `${ACCOUNT}${path}`, { ...opts, endpoint });

function dlBtn(endpoint, path, leaf) {
  return btn("Download", (e) => {
    e.stopPropagation();
    download("azuifer", `${ACCOUNT}${path}`, leaf, endpoint);
  }, "btn-secondary btn-sm");
}

function azDel(msg, endpoint, path, doneMsg, after) {
  return btn("Delete", async (e) => {
    e.stopPropagation();
    if (await confirmDel(msg, async () => {
      await az(endpoint, path, { method: "DELETE" });
      toast(doneMsg, "ok");
    })) await after();
  }, "btn-danger btn-sm");
}

function prettyPayload(raw, decodeB64) {
  let text = String(raw ?? "");
  let decoded = false;
  if (decodeB64) {
    const b64 = tryDecodeBase64(text);
    if (b64 !== null) {
      text = b64;
      decoded = true;
    }
  }
  try {
    return { text: pretty(JSON.parse(text)), decoded, isJson: true };
  } catch {
    return { text, decoded, isJson: false };
  }
}

function resourcePane(host, cfg) {
  host.replaceChildren();
  const { split, left, right } = splitView(true);
  host.append(split);
  let selected = null;
  const input = inp(cfg.placeholder);
  const listEl = el("ul", undefined, "item-list");
  left.append(
    el("h3", cfg.title),
    toolbar(input, btn("Create", () => tryRun(async () => {
      const name = cfg.lower ? input.value.trim().toLowerCase() : input.value.trim();
      if (!name) return;
      await cfg.create(name);
      input.value = "";
      toast(`Created ${cfg.noun} "${name}"`, "ok");
      await load();
    }), "btn-primary btn-sm")),
    listEl,
  );

  async function load() {
    listEl.replaceChildren();
    try {
      const names = await cfg.list();
      if (!names.length) {
        if (cfg.onEmpty) cfg.onEmpty();
        listEl.append(el("li", cfg.emptyList, "muted small"));
        right.replaceChildren(el("p", cfg.emptyDetail, "muted small"));
        return;
      }
      if (!selected || !names.includes(selected)) selected = names[0];
      const badges = cfg.badges ? await cfg.badges(names) : null;
      names.forEach((name, idx) => {
        const li = el("li", undefined, name === selected ? "item-row selected" : "item-row");
        const delBtn = btn("Del", async (e) => {
          e.stopPropagation();
          if (await confirmDel(cfg.delMsg ? cfg.delMsg(name) : `Delete ${cfg.noun} "${name}"?`, async () => {
            await cfg.remove(name);
            toast(`Deleted ${cfg.noun} "${name}"`, "ok");
          })) { if (selected === name) selected = null; await load(); }
        }, "btn-danger btn-sm");
        if (badges) {
          const grp = el("div", undefined, "view-actions");
          grp.append(badges[idx], delBtn);
          li.append(el("span", name, "mono"), grp);
        } else li.append(el("span", name, "mono"), delBtn);
        li.addEventListener("click", () => { selected = name; load(); });
        listEl.append(li);
      });
      await cfg.onSelect(selected, right);
    } catch (err) {
      listEl.append(el("li", err.message, "muted small"));
    }
  }
  return load();
}

function uploadControls(placeholder, onUpload) {
  const nameIn = inp(placeholder);
  const bodyArea = el("textarea");
  bodyArea.rows = 3;
  bodyArea.placeholder = "Text or JSON payload";
  const fileIn = inp("", "", "file");

  return [
    toolbar(nameIn, btn("Upload Text/JSON", () => tryRun(async () => {
      const name = nameIn.value.trim();
      if (!name) return;
      await onUpload(name, new Blob([bodyArea.value]), name.endsWith(".json") ? "application/json" : "text/plain; charset=utf-8");
      nameIn.value = "";
      bodyArea.value = "";
      toast(`Uploaded "${name}"`, "ok");
    }), "btn-primary btn-sm")),
    bodyArea,
    toolbar(fileIn, btn("Upload File", () => tryRun(async () => {
      const file = fileIn.files?.[0];
      if (!file) return;
      const target = nameIn.value.trim() || file.name;
      await onUpload(target, file, file.type || "application/octet-stream");
      fileIn.value = "";
      nameIn.value = "";
      toast(`Uploaded "${target}" (${fmtBytes(file.size)})`, "ok");
    }), "btn-secondary btn-sm")),
  ];
}

function uploadId() {
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), b => b.toString(16).padStart(2, "0")).join("");
}

async function putBlob(path, bytes, mime) {
  // Put Blob defaults to 256 MiB on Azuifer. Stage larger uploads in four
  // parallel 8 MiB blocks, growing blocks only to stay within 50,000 IDs.
  if (bytes.size <= 256 * MIB) {
    return az("blob", path, {
      method: "PUT", headers: { "x-ms-blob-type": "BlockBlob", "content-type": mime }, body: bytes,
    });
  }
  const step = Math.max(8 * MIB, Math.ceil(bytes.size / 50000));
  const prefix = uploadId();
  const ids = [];
  while (ids.length * step < bytes.size) {
    const batch = [];
    while (batch.length < 4 && ids.length * step < bytes.size) {
      const start = ids.length * step;
      const id = btoa(prefix + String(ids.length).padStart(5, "0"));
      ids.push(id);
      batch.push(az("blob", `${path}?comp=block&blockid=${enc(id)}`, {
        method: "PUT", body: bytes.slice(start, start + step),
      }));
    }
    const failed = (await Promise.allSettled(batch)).find(item => item.status === "rejected");
    if (failed) throw failed.reason;
  }
  const body = `<BlockList>${ids.map(id => `<Uncommitted>${id}</Uncommitted>`).join("")}</BlockList>`;
  await az("blob", `${path}?comp=blocklist`, {
    method: "PUT", headers: { "content-type": "application/xml", "x-ms-blob-content-type": mime }, body,
  });
}

async function destination(endpoint, target, signal) {
  const path = endpoint === "dfs" ? `${target}?action=getAccessControl` : target;
  try {
    const { headers } = await az(endpoint, path, { method: "HEAD", signal });
    if (!headers.etag) throw new Error("Cannot safely replace this file without its ETag.");
    if (headers["x-ms-resource-type"] === "directory") throw new Error("Choose a file, not a directory.");
    return headers;
  } catch (error) {
    if (error.status !== 404) throw error;
    return {};
  }
}

async function putFile(endpoint, target, bytes, mime, controls) {
  const dfs = endpoint === "dfs";
  const temp = `${target.slice(0, target.lastIndexOf("/") + 1)}.upload-${uploadId()}`;
  const source = `/${ACCOUNT}${temp}`;
  const controller = new AbortController();
  const { signal } = controller;
  const cancel = btn(`Cancel upload: ${decodeURIComponent(target.split("/").pop())}`, () => controller.abort());
  controls.append(cancel);
  const cleanup = keepalive => az(endpoint, temp, { method: "DELETE", keepalive });
  const close = () => {
    controller.abort();
    void cleanup(true).catch(() => {});
  };
  const conflict = "Someone else changed this file while you were uploading. Refresh and try again.";
  let created = false;
  try {
    const old = await destination(endpoint, target, signal);
    const create = dfs ? { "if-none-match": "*" }
      : { "x-ms-type": "file", "x-ms-content-length": String(bytes.size) };
    if (dfs && old.etag) {
      // getAccessControl omits Content-Type. Read properties at the same revision.
      const { headers } = await az(endpoint, target, { method: "HEAD", headers: { "if-match": old.etag }, signal });
      mime = headers["content-type"] || mime;
      if (headers["x-ms-properties"]) create["x-ms-properties"] = headers["x-ms-properties"];
    }
    const access = ["x-ms-owner", "x-ms-group", "x-ms-acl"];
    const copyAccess = async () => {
      if (!dfs || !old.etag) return;
      const headers = {};
      for (const key of access) {
        if (!old[key]) throw new Error("Cannot safely copy the file's permissions.");
        headers[key] = old[key];
      }
      await az(endpoint, `${temp}?action=setAccessControl`, { method: "PATCH", headers, signal });
    };
    window.addEventListener("pagehide", close);
    // Let create finish on ordinary cancellation so DELETE cannot overtake it.
    await az(endpoint, dfs ? `${temp}?resource=file` : temp, { method: "PUT", headers: create });
    created = true;
    signal.throwIfAborted();
    await copyAccess();
    // DFS Append accepts at most 100 MiB; FileREST Put Range accepts 4 MiB.
    const step = (dfs ? 100 : 4) * MIB;
    for (let pos = 0; pos < bytes.size; pos += step) {
      const body = bytes.slice(pos, pos + step);
      if (dfs) {
        await az(endpoint, `${temp}?action=append&position=${pos}`, {
          method: "PATCH", body, signal,
        });
      } else {
        await az(endpoint, `${temp}?comp=range`, {
          method: "PUT", body, signal,
          headers: { "x-ms-write": "update", "x-ms-range": `bytes=${pos}-${pos + body.size - 1}`, "content-type": "application/octet-stream" },
        });
      }
    }
    if (dfs) await az(endpoint, `${temp}?action=flush&position=${bytes.size}`, {
      method: "PATCH", signal, headers: { "x-ms-content-type": mime },
    });
    // FileREST rename has no destination If-Match. Check again immediately
    // before replacing; DFS also checks atomically during rename.
    const current = await destination(endpoint, target, signal);
    // Azuifer can change an ACL without changing the file's ETag.
    if (current.etag !== old.etag || (dfs && access.some(key => current[key] !== old[key]))) {
      throw new Error(conflict);
    }
    if (dfs) {
      await copyAccess();
      const guard = old.etag ? { "if-match": old.etag } : { "if-none-match": "*" };
      await az(endpoint, `${target}?mode=posix`, {
        method: "PUT", signal, headers: { "x-ms-rename-source": source, ...guard },
      });
    } else {
      await az(endpoint, `${target}?comp=rename`, {
        method: "PUT", signal, headers: { "x-ms-file-rename-source": source, "x-ms-file-rename-replace-if-exists": String(!!old.etag) },
      });
    }
  } catch (err) {
    try {
      if (created) await cleanup(false);
    } catch (cleanup) {
      if (cleanup.status !== 404) throw new Error(`${err.message}. Cleanup failed: ${cleanup.message}`);
    }
    if (err.status === 412 || err.status === 409) throw new Error(conflict);
    if (signal.aborted) throw new Error("Upload cancelled.");
    throw err;
  } finally {
    window.removeEventListener("pagehide", close);
    cancel.remove();
  }
}

async function renderBinaryPreview(preview, title, path, endpoint) {
  preview.replaceChildren(el("p", "Loading preview…", "muted small"));
  try {
    const b = await exploreCall("azuifer", path, { endpoint, preview: 16384, headers: { Range: "bytes=0-16383" } })
      .catch(async error => {
        if (error.status !== 416) throw error;
        const { headers } = await exploreCall("azuifer", path, { endpoint, method: "HEAD" });
        if (headers["content-length"] !== "0") throw error;
        return { headers, bytes: new Uint8Array() };
      });
    const size = b.headers["content-range"]?.split("/")[1] ?? b.headers["content-length"];
    const mime = b.headers["content-type"] || "application/octet-stream";
    let bodyText = "";
    try {
      const decoded = new TextDecoder("utf-8", { fatal: true }).decode(b.bytes, { stream: b.bytes.length === 16384 });
      bodyText = prettyPayload(decoded, false).text;
    } catch {
      bodyText = "Binary file — use Download";
    }
    preview.replaceChildren(
      el("h4", `Preview: ${title}`),
      kvList([["Content-Type", mime], ["ETag", b.headers.etag || "--"], ["Size", size ? fmtBytes(Number(size)) : "--"]]),
      el("span", b.bytes.length < size || !size ? "Preview only. Download for the full file." : "", "muted"),
      el("pre", b.bytes.length ? bodyText : "Empty file", "code-block"),
    );
  } catch (err) {
    preview.replaceChildren(el("p", err.message, "muted small"));
  }
}

export async function renderStorage(root, ctx) {
  root.replaceChildren();
  const running = ctx.isRunning("azuifer");
  root.append(
    viewHead(
      "Storage Explorer",
      "Browse Blobs, Queues, Tables, Data Lake (DFS), and Azure Files on Azuifer (SharedKey signed by host).",
      [
        pill(running ? "azuifer online" : "azuifer stopped", running ? "ok" : ""),
        btn("Refresh", () => renderStorage(root, ctx)),
      ],
    ),
  );

  if (!running) {
    root.append(
      emptyState(
        "Azuifer is not registered with this host",
        "Start Azuifer with AZUNIVERSE_ADMIN_URL set to this host, run azuniverse up --with azuifer, or click Discover Local in Fleet.",
        `AZUNIVERSE_ADMIN_URL=${window.location.origin} azuifer serve --in-memory`,
      ),
    );
    return;
  }

  await makeTabs(root, [
    ["blobs", "Blobs", renderBlobs],
    ["queues", "Queues", renderQueues],
    ["tables", "Tables", renderTables],
    ["dfs", "Data Lake (DFS)", renderDfs],
    ["files", "Files", renderFiles],
  ]);
}

// ── Blobs ────────────────────────────────────────────────────────────────────

async function renderBlobs(host) {
  await resourcePane(host, {
    title: "Containers", noun: "container", placeholder: "new-container", lower: true,
    emptyList: "No containers yet.", emptyDetail: "Create a container to browse or upload blobs.",
    list: async () => xmlAll(xmlDoc((await az("blob", "?comp=list")).text), "Container").map((n) => xmlText(n, "Name")).filter(Boolean),
    create: (name) => az("blob", `/${enc(name)}?restype=container`, { method: "PUT" }),
    remove: (name) => az("blob", `/${enc(name)}?restype=container`, { method: "DELETE" }),
    onSelect: async (container, right) => {
      right.replaceChildren();
      const prefixIn = inp("Filter prefix (e.g. logs/)");
      const preview = el("div");
      const { wrap, tbody } = makeTable(["Blob", "Size", "Content-Type", ""]);

      const loadItems = async () => {
        tbody.replaceChildren();
        const q = new URLSearchParams({ restype: "container", comp: "list" });
        if (prefixIn.value.trim()) q.set("prefix", prefixIn.value.trim());
        await tryRun(async () => {
          const blobs = xmlAll(xmlDoc((await az("blob", `/${enc(container)}?${q}`)).text), "Blob");
          if (!blobs.length) return emptyRow(tbody, 4, "No blobs in this container.");
          for (const node of blobs) {
            const name = xmlText(node, "Name");
            const bp = `/${enc(container)}/${encodePath(name)}`;
            addRow(tbody, [
              name,
              fmtBytes(xmlText(node, "Content-Length")),
              [xmlText(node, "Content-Type") || "--", "muted small"],
              [
                dlBtn("blob", bp, name.split("/").pop() || "blob.bin"),
                document.createTextNode(" "),
                azDel(`Delete blob "${name}"?`, "blob", bp, `Deleted blob "${name}"`, async () => { preview.replaceChildren(); await loadItems(); }),
              ],
            ], () => renderBinaryPreview(preview, name, `${ACCOUNT}${bp}`, "blob"));
          }
        });
      };

      const uploads = uploadControls("blob-name.json", async (name, bytes, mime) => {
        await putBlob(`/${enc(container)}/${encodePath(name)}`, bytes, mime);
        await loadItems();
      });

      right.append(el("h3", `Container: ${container}`), toolbar(prefixIn, btn("Filter", loadItems, "btn-secondary btn-sm")), wrap, preview, el("h4", "Upload Blob"), ...uploads);
      await loadItems();
    },
  });
}

// ── Queues ───────────────────────────────────────────────────────────────────

async function renderQueues(host) {
  let autoDecodeB64 = true;
  let timer = null;
  const stopTimer = () => { if (timer !== null) { clearInterval(timer); timer = null; } };
  const queueCount = async (name) => {
    try { return (await az("queue", `/${enc(name)}?comp=metadata`, { method: "HEAD" })).headers["x-ms-approximate-messages-count"] ?? "?"; }
    catch { return "?"; }
  };

  await resourcePane(host, {
    title: "Storage Queues", noun: "queue", placeholder: "new-queue", lower: true,
    emptyList: "No storage queues yet.", emptyDetail: "Create a queue to enqueue or peek messages.",
    delMsg: (n) => `Delete queue "${n}" and all its messages?`, onEmpty: stopTimer,
    list: async () => xmlAll(xmlDoc((await az("queue", "?comp=list")).text), "Queue").map((n) => xmlText(n, "Name")).filter(Boolean),
    badges: async (names) => (await Promise.all(names.map(queueCount))).map((c) => pill(`${c}`, Number(c) > 0 ? "info" : "")),
    create: (name) => az("queue", `/${enc(name)}`, { method: "PUT" }),
    remove: (name) => az("queue", `/${enc(name)}`, { method: "DELETE" }),
    onSelect: async (queue, right) => {
      stopTimer();
      right.replaceChildren();
      const countPill = pill("…", "info");
      const head = el("div", undefined, "card-head");
      head.append(el("h3", `Queue: ${queue}`), countPill);
      const msgArea = el("textarea");
      msgArea.rows = 3;
      msgArea.placeholder = "Message text or JSON…";
      const chk = (label, checked) => {
        const box = inp("", "", "checkbox");
        box.checked = checked;
        const lbl = el("label", undefined, "small muted");
        lbl.append(box, ` ${label}`);
        return [box, lbl];
      };
      const [encChk, encLbl] = chk("Base64-encode on send", true);
      const [decChk, decLbl] = chk("Auto-decode Base64", autoDecodeB64);
      const [autoChk, autoLbl] = chk("Auto-refresh (3s)", false);
      const msgsHost = el("div");
      const qBase = `/${enc(queue)}/messages`;

      const peek = async () => {
        countPill.textContent = `~${await queueCount(queue)} messages`;
        msgsHost.replaceChildren();
        try {
          // Azure Queue Storage allows at most 32 messages per peek.
          const items = xmlAll(xmlDoc((await az("queue", `${qBase}?peekonly=true&numofmessages=32`)).text), "QueueMessage");
          if (!items.length) return msgsHost.append(el("p", "Queue is empty (no visible messages).", "muted small"));
          for (const m of items) {
            const card = el("div", undefined, "card");
            const fmt = prettyPayload(xmlText(m, "MessageText"), autoDecodeB64);
            const msgId = xmlText(m, "MessageId") || "message";
            const badges = [["MessageId", msgId], ["Inserted", xmlText(m, "InsertionTime")], ["Expires", xmlText(m, "ExpirationTime")], ["DequeueCount", xmlText(m, "DequeueCount")]];
            if (fmt.decoded) badges.push(["Encoding", "Base64 decoded"]);
            card.append(
              kvList(badges), el("pre", fmt.text, "code-block"),
              toolbar(btn("Download", () => downloadBytes(ENC.encode(fmt.text), `${queue}-${msgId}.${fmt.isJson ? "json" : "txt"}`, fmt.isJson ? "application/json; charset=utf-8" : "text/plain; charset=utf-8"), "btn-secondary btn-sm")),
            );
            msgsHost.append(card);
          }
        } catch (err) {
          msgsHost.append(el("p", err.message, "muted small"));
        }
      };

      decChk.addEventListener("change", () => { autoDecodeB64 = decChk.checked; peek(); });
      autoChk.addEventListener("change", () => {
        stopTimer();
        if (autoChk.checked) timer = setInterval(() => (!host.isConnected ? stopTimer() : peek()), 3000);
      });

      const actions = toolbar(
        btn("Enqueue Message", () => tryRun(async () => {
          if (!msgArea.value) return;
          const payload = encChk.checked ? encodeBase64(msgArea.value) : msgArea.value;
          const esc = payload.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
          await az("queue", qBase, { method: "POST", headers: { "content-type": "application/xml" }, body: `<QueueMessage><MessageText>${esc}</MessageText></QueueMessage>` });
          msgArea.value = "";
          toast("Message enqueued", "ok");
          await peek();
        }), "btn-primary btn-sm"),
        btn("Peek (32)", peek, "btn-secondary btn-sm"),
        btn("Dequeue Top", () => tryRun(async () => {
          const first = xmlAll(xmlDoc((await az("queue", `${qBase}?numofmessages=1&visibilitytimeout=30`)).text), "QueueMessage")[0];
          if (!first) return toast("No visible message to dequeue");
          const id = xmlText(first, "MessageId");
          await az("queue", `${qBase}/${enc(id)}?popreceipt=${enc(xmlText(first, "PopReceipt"))}`, { method: "DELETE" });
          toast(`Dequeued & deleted ${id}`, "ok");
          await peek();
        }), "btn-secondary btn-sm"),
        btn("Clear Queue", () => confirmDel(`Clear ALL messages from "${queue}"?`, async () => {
          await az("queue", qBase, { method: "DELETE" });
          toast(`Cleared queue "${queue}"`, "ok");
          await peek();
        }), "btn-danger btn-sm"),
      );
      right.append(head, msgArea, toolbar(encLbl, decLbl, autoLbl), actions, el("h4", "Visible Messages (non-destructive peek)"), msgsHost);
      await peek();
    },
  });
}

// ── Tables ───────────────────────────────────────────────────────────────────

async function renderTables(host) {
  await resourcePane(host, {
    title: "Tables", noun: "table", placeholder: "NewTable",
    emptyList: "No tables yet.", emptyDetail: "Create a table to query or insert entities.",
    list: async () => ((await az("table", "/Tables", { headers: ODATA_JSON })).json?.value || []).map((t) => t.TableName).filter(Boolean),
    create: (name) => az("table", "/Tables", { method: "POST", headers: { ...ODATA_JSON, "content-type": "application/json" }, body: { TableName: name } }),
    remove: (name) => az("table", `/Tables('${enc(name)}')`, { method: "DELETE", headers: ODATA_JSON }),
    onSelect: async (table, right) => {
      right.replaceChildren(el("h3", `Table: ${table}`));
      const filterIn = inp("OData $filter (e.g. PartitionKey eq 'p1')");
      const gridHost = el("div", undefined, "table-wrap");
      const entityArea = el("textarea");
      entityArea.rows = 4;
      entityArea.value = pretty({ PartitionKey: "default", RowKey: "row-1", Value: "hello" });

      const query = async () => {
        const q = new URLSearchParams();
        if (filterIn.value.trim()) q.set("$filter", filterIn.value.trim());
        gridHost.replaceChildren(el("p", "Loading…", "muted small"));
        try {
          const rows = (await az("table", `/${enc(table)}()${q.toString() ? `?${q}` : ""}`, { headers: ODATA_JSON })).json?.value || [];
          if (!rows.length) return gridHost.replaceChildren(el("p", "No entities matched.", "muted small"));
          const cols = ["PartitionKey", "RowKey"];
          for (const r of rows) for (const k of Object.keys(r)) if (!cols.includes(k) && k !== "Timestamp") cols.push(k);
          const { table: tbl, tbody } = makeTable([...cols, ""]);
          for (const r of rows) {
            const cells = cols.map((c) => (r[c] === undefined ? "" : String(r[c])));
            cells.push(r.PartitionKey !== undefined && r.RowKey !== undefined
              ? btn("Del", () => tryRun(async () => {
                  const pk = String(r.PartitionKey).replace(/'/g, "''");
                  const rk = String(r.RowKey).replace(/'/g, "''");
                  await az("table", `/${enc(table)}(PartitionKey='${enc(pk)}',RowKey='${enc(rk)}')`, { method: "DELETE", headers: { "If-Match": "*", ...ODATA_JSON } });
                  toast("Entity deleted", "ok");
                  await query();
                }), "btn-danger btn-sm")
              : ["", ""]);
            addRow(tbody, cells);
          }
          gridHost.replaceChildren(tbl);
        } catch (err) {
          gridHost.replaceChildren(el("p", err.message, "muted small"));
        }
      };

      right.append(
        toolbar(filterIn, btn("Query", query, "btn-secondary btn-sm")),
        gridHost,
        el("h4", "Insert Entity (JSON)"),
        entityArea,
        btn("Insert Entity", () => tryRun(async () => {
          let payload;
          try { payload = JSON.parse(entityArea.value); } catch { return toast("Entity must be valid JSON", "err"); }
          await az("table", `/${enc(table)}`, { method: "POST", headers: { ...ODATA_JSON, "content-type": "application/json" }, body: payload });
          toast("Entity inserted", "ok");
          await query();
        }), "btn-primary btn-sm"),
      );
      await query();
    },
  });
}

// ── Data Lake Storage Gen2 (DFS) ─────────────────────────────────────────────

async function renderDfs(host) {
  await resourcePane(host, {
    title: "Filesystems", noun: "filesystem", placeholder: "new-filesystem", lower: true,
    emptyList: "No DFS filesystems (requires AZUIFER_HNS_ACCOUNTS=devstoreaccount1).",
    emptyDetail: "Create a filesystem to browse hierarchical paths.",
    list: async () => ((await az("dfs", "?resource=account")).json?.filesystems || []).map((f) => f.name).filter(Boolean),
    create: (name) => az("dfs", `/${enc(name)}?resource=filesystem`, { method: "PUT" }),
    remove: (name) => az("dfs", `/${enc(name)}?resource=filesystem`, { method: "DELETE" }),
    onSelect: async (fs, right) => {
      right.replaceChildren(el("h3", `Filesystem: ${fs}`));
      const encFs = enc(fs);
      const [dirFilter, newDirIn] = [inp("Directory prefix (optional)"), inp("dir/sub-dir")];
      const recChk = inp("", "", "checkbox");
      recChk.checked = true;
      const recLbl = el("label", undefined, "small muted");
      recLbl.append(recChk, " Recursive");
      const inspector = el("div");
      const { wrap, tbody } = makeTable(["Path", "Type", "Size", ""]);

      async function inspectPath(p) {
        const rel = `/${encFs}/${encodePath(p.name)}`;
        inspector.replaceChildren(el("p", "Loading POSIX ACL & preview…", "muted small"));
        const box = el("div");
        try {
          const h = (await az("dfs", `${rel}?action=getAccessControl`, { method: "HEAD" })).headers;
          const perms = h["x-ms-permissions"] || "--";
          const aclStr = h["x-ms-acl"] || "--";
          const modeSel = sel(["x-ms-permissions", "x-ms-acl"]);
          const valIn = inp("e.g. 0750 or user::rwx,group::r-x,other::---", perms !== "--" ? perms : "");
          modeSel.addEventListener("change", () => {
            valIn.value = modeSel.value === "x-ms-acl" ? (aclStr !== "--" ? aclStr : "") : (perms !== "--" ? perms : "");
          });
          box.append(
            el("h4", `POSIX ACL & Permissions: ${p.name}`),
            kvList([["Owner", h["x-ms-owner"] || "--"], ["Group", h["x-ms-group"] || "--"], ["Permissions", perms], ["ACL", aclStr]]),
            toolbar(modeSel, valIn, btn("Set ACL / Permissions", () => tryRun(async () => {
              const v = valIn.value.trim();
              if (!v) return;
              await az("dfs", `${rel}?action=setAccessControl`, { method: "PATCH", headers: { [modeSel.value]: v } });
              toast(`Updated ${modeSel.value} on ${p.name}`, "ok");
              await inspectPath(p);
            }), "btn-secondary btn-sm")),
          );
        } catch (err) {
          box.append(el("p", `ACL lookup: ${err.message}`, "muted small"));
        }
        if (!p.isDirectory) {
          const prev = el("div");
          box.append(prev);
          inspector.replaceChildren(box);
          await renderBinaryPreview(prev, p.name, `${ACCOUNT}${rel}`, "dfs");
        } else {
          inspector.replaceChildren(box);
        }
      }

      const loadPaths = async () => {
        tbody.replaceChildren();
        const q = new URLSearchParams({ resource: "filesystem", recursive: String(recChk.checked) });
        if (dirFilter.value.trim()) q.set("directory", dirFilter.value.trim());
        try {
          const paths = (await az("dfs", `/${encFs}?${q}`)).json?.paths || [];
          if (!paths.length) return emptyRow(tbody, 4, "No paths matched.");
          for (const p of paths) {
            const rel = `/${encFs}/${encodePath(p.name)}`;
            const acts = [];
            if (!p.isDirectory) acts.push(dlBtn("dfs", rel, p.name.split("/").pop() || "file.bin"), document.createTextNode(" "));
            acts.push(
              btn("Rename", (e) => {
                e.stopPropagation();
                const next = window.prompt("Move / rename path within filesystem:", p.name);
                if (!next || next.trim() === p.name) return;
                const dest = next.trim().replace(/^\/+/, "");
                return tryRun(async () => {
                  await az("dfs", `/${encFs}/${encodePath(dest)}`, { method: "PUT", headers: { "x-ms-rename-source": `/${ACCOUNT}${rel}` } });
                  toast(`Renamed to "${dest}"`, "ok");
                  inspector.replaceChildren();
                  await loadPaths();
                });
              }, "btn-secondary btn-sm"),
              document.createTextNode(" "),
              azDel(`Delete "${p.name}"${p.isDirectory ? " recursively" : ""}?`, "dfs", `${rel}?recursive=true`, `Deleted "${p.name}"`, async () => { inspector.replaceChildren(); await loadPaths(); }),
            );
            addRow(tbody, [p.isDirectory ? `${p.name}/` : p.name, [p.isDirectory ? "dir" : "file", "muted small"], p.isDirectory ? "--" : fmtBytes(p.contentLength), acts], () => inspectPath(p));
          }
        } catch (err) {
          emptyRow(tbody, 4, err.message);
        }
      };

      const uploads = uploadControls("dir/file.json", async (name, bytes, mime) => {
        const target = `/${encFs}/${encodePath(name)}`;
        await putFile("dfs", target, bytes, mime, right);
        await loadPaths();
      });

      right.append(
        toolbar(dirFilter, recLbl, btn("Filter", loadPaths, "btn-secondary btn-sm")),
        toolbar(newDirIn, btn("Create Directory", () => tryRun(async () => {
          const p = newDirIn.value.trim().replace(/^\/+/, "");
          if (!p) return;
          await az("dfs", `/${encFs}/${encodePath(p)}?resource=directory`, { method: "PUT" });
          newDirIn.value = "";
          toast(`Created directory "${p}"`, "ok");
          await loadPaths();
        }), "btn-primary btn-sm")),
        wrap, inspector, el("h4", "Upload File"), ...uploads,
      );
      await loadPaths();
    },
  });
}

// ── Azure Files (FileREST) ───────────────────────────────────────────────────

async function renderFiles(host) {
  await resourcePane(host, {
    title: "File Shares", noun: "share", placeholder: "new-share", lower: true,
    emptyList: "No file shares yet.", emptyDetail: "Create a share to browse directories and files.",
    list: async () => xmlAll(xmlDoc((await az("files", "?comp=list")).text), "Share").map((n) => xmlText(n, "Name")).filter(Boolean),
    create: (name) => az("files", `/${enc(name)}?restype=share`, { method: "PUT" }),
    remove: (name) => az("files", `/${enc(name)}?restype=share`, { method: "DELETE" }),
    onSelect: async (share, right) => {
      const listing = el("div");
      right.replaceChildren(listing);
      let revision = 0;
      let currentDir;
      async function loadDir(dirPath) {
        currentDir = dirPath;
        const request = ++revision;
        const head = el("div", undefined, "card-head");
        head.append(el("h3", dirPath ? `Share: ${share}/${dirPath}` : `Share: ${share}`));
        if (dirPath) head.append(btn("Up", () => loadDir(dirPath.split("/").slice(0, -1).join("/")), "btn-secondary btn-sm"));
        const base = dirPath ? `/${enc(share)}/${encodePath(dirPath)}` : `/${enc(share)}`;
        const dirIn = inp("new-directory");
        const preview = el("div");
        const { wrap, tbody } = makeTable(["Entry", "Type", "Size", ""]);

        try {
          const doc = xmlDoc((await az("files", `${base}?restype=directory&comp=list`)).text);
          const dirs = xmlAll(doc, "Directory").map((n) => xmlText(n, "Name")).filter(Boolean);
          const files = xmlAll(doc, "File").map((n) => ({ name: xmlText(n, "Name"), size: xmlText(n, "Content-Length") })).filter((f) => f.name);
          if (!dirs.length && !files.length) emptyRow(tbody, 4, "Directory is empty.");
          for (const d of dirs) {
            addRow(tbody, [
              `${d}/`, ["dir", "muted small"], "--",
              azDel(`Delete directory "${d}"?`, "files", `${base}/${enc(d)}?restype=directory`, `Deleted directory "${d}"`, () => loadDir(dirPath)),
            ], () => loadDir(dirPath ? `${dirPath}/${d}` : d));
          }
          for (const f of files) {
            const fp = `${base}/${enc(f.name)}`;
            addRow(tbody, [
              f.name, ["file", "muted small"], fmtBytes(f.size),
              [dlBtn("files", fp, f.name), document.createTextNode(" "), azDel(`Delete file "${f.name}"?`, "files", fp, `Deleted file "${f.name}"`, () => loadDir(dirPath))],
            ], () => renderBinaryPreview(preview, f.name, `${ACCOUNT}${fp}`, "files"));
          }
        } catch (err) {
          emptyRow(tbody, 4, err.message);
        }

        const uploads = uploadControls("file.txt", async (name, bytes, mime) => {
          const target = `${base}/${encodePath(name)}`;
          await putFile("files", target, bytes, mime, right);
          if (currentDir === dirPath) await loadDir(dirPath);
        });

        if (request !== revision) return;
        listing.replaceChildren(
          head,
          toolbar(dirIn, btn("Create Directory", () => tryRun(async () => {
            const name = dirIn.value.trim().replace(/^\/+/, "");
            if (!name) return;
            await az("files", `${base}/${encodePath(name)}?restype=directory`, { method: "PUT" });
            dirIn.value = "";
            toast(`Created directory "${name}"`, "ok");
            await loadDir(dirPath);
          }), "btn-primary btn-sm")),
          wrap, preview, el("h4", "Upload File (FileREST create -> range)"), ...uploads,
        );
      }
      await loadDir("");
    },
  });
}
