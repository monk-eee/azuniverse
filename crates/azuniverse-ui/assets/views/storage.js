// Storage Explorer (Azuifer): Blobs, Queues, Tables, Data Lake (DFS), and Files
// via /ui/api/explore/azuifer (server-side loopback SharedKey / SharedKeyLite signed).

import {
  btn,
  downloadBytes,
  el,
  emptyState,
  encodeBase64,
  exploreCall,
  fmtBytes,
  kvList,
  pill,
  pretty,
  toast,
  tryDecodeBase64,
  viewHead,
  xmlAll,
  xmlDoc,
  xmlText,
} from "./api.js";

const ACCOUNT = "devstoreaccount1";
const MAX_UPLOAD_BYTES = 1024 * 1024;

function encodePathSegments(path) {
  return String(path || "")
    .split("/")
    .filter((s) => s.length > 0)
    .map(encodeURIComponent)
    .join("/");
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
    const parsed = JSON.parse(text);
    return { text: pretty(parsed), decoded, isJson: true };
  } catch {
    return { text, decoded, isJson: false };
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

  const tabs = el("div", undefined, "subtabs");
  const body = el("div");
  const modes = [
    ["blobs", "Blobs", renderBlobs],
    ["queues", "Queues", renderQueues],
    ["tables", "Tables", renderTables],
    ["dfs", "Data Lake (DFS)", renderDfs],
    ["files", "Files", renderFiles],
  ];
  const tabBtns = [];

  async function selectTab(id, fn) {
    for (const b of tabBtns) b.setAttribute("aria-selected", String(b.dataset.tab === id));
    body.replaceChildren(el("p", "Loading…", "muted small"));
    await fn(body);
  }

  for (const [id, label, fn] of modes) {
    const b = el("button", label, "subtab");
    b.type = "button";
    b.dataset.tab = id;
    b.setAttribute("aria-selected", String(id === "blobs"));
    b.addEventListener("click", () => selectTab(id, fn));
    tabBtns.push(b);
    tabs.append(b);
  }

  root.append(tabs, body);
  await selectTab("blobs", renderBlobs);
}

// ── Blobs ────────────────────────────────────────────────────────────────────

async function renderBlobs(host) {
  host.replaceChildren();
  const split = el("div", undefined, "split-narrow");
  const left = el("div", undefined, "panel-box");
  const right = el("div", undefined, "panel-box");
  split.append(left, right);
  host.append(split);

  let selectedContainer = null;

  const newInput = el("input");
  newInput.placeholder = "new-container";
  const createRow = el("div", undefined, "toolbar");
  createRow.append(
    newInput,
    btn("Create", async () => {
      const name = newInput.value.trim().toLowerCase();
      if (!name) return;
      try {
        await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(name)}?restype=container`, {
          method: "PUT",
          endpoint: "blob",
        });
        newInput.value = "";
        toast(`Created container "${name}"`, "ok");
        await loadContainers();
      } catch (err) {
        toast(err.message, "err");
      }
    }, "btn-primary btn-sm"),
  );

  const containerList = el("ul", undefined, "item-list");
  left.append(el("h3", "Containers"), createRow, containerList);

  async function loadContainers() {
    containerList.replaceChildren();
    try {
      const res = await exploreCall("azuifer", `${ACCOUNT}?comp=list`, { endpoint: "blob" });
      const names = xmlAll(xmlDoc(res.text), "Container")
        .map((n) => xmlText(n, "Name"))
        .filter(Boolean);
      if (!names.length) {
        containerList.append(el("li", "No containers yet.", "muted small"));
        right.replaceChildren(el("p", "Create a container to browse or upload blobs.", "muted small"));
        return;
      }
      if (!selectedContainer || !names.includes(selectedContainer)) selectedContainer = names[0];
      for (const name of names) {
        const li = el("li", undefined, name === selectedContainer ? "item-row selected" : "item-row");
        li.append(
          el("span", name, "mono"),
          btn("Del", async (e) => {
            e.stopPropagation();
            if (!window.confirm(`Delete container "${name}"?`)) return;
            try {
              await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(name)}?restype=container`, {
                method: "DELETE",
                endpoint: "blob",
              });
              toast(`Deleted container "${name}"`, "ok");
              if (selectedContainer === name) selectedContainer = null;
              await loadContainers();
            } catch (err) {
              toast(err.message, "err");
            }
          }, "btn-danger btn-sm"),
        );
        li.addEventListener("click", () => {
          selectedContainer = name;
          loadContainers();
        });
        containerList.append(li);
      }
      await loadBlobList(selectedContainer);
    } catch (err) {
      containerList.append(el("li", err.message, "muted small"));
    }
  }

  async function loadBlobList(container) {
    right.replaceChildren();
    const prefixInput = el("input");
    prefixInput.placeholder = "Filter prefix (e.g. logs/)";
    const uploadName = el("input");
    uploadName.placeholder = "blob-name.json";
    const uploadBody = el("textarea");
    uploadBody.rows = 3;
    uploadBody.placeholder = "Text or JSON payload (<= 1 MiB)";
    const fileInput = el("input");
    fileInput.type = "file";

    const preview = el("div");
    const tbody = el("tbody");

    const loadItems = async () => {
      tbody.replaceChildren();
      const q = new URLSearchParams({ restype: "container", comp: "list" });
      if (prefixInput.value.trim()) q.set("prefix", prefixInput.value.trim());
      try {
        const res = await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(container)}?${q}`, {
          endpoint: "blob",
        });
        const blobs = xmlAll(xmlDoc(res.text), "Blob");
        if (!blobs.length) {
          const r = el("tr");
          const c = el("td", "No blobs in this container.", "muted");
          c.colSpan = 4;
          r.append(c);
          tbody.append(r);
          return;
        }
        for (const node of blobs) {
          const name = xmlText(node, "Name");
          const size = xmlText(node, "Content-Length");
          const ctype = xmlText(node, "Content-Type");
          const blobPath = `${ACCOUNT}/${encodeURIComponent(container)}/${encodePathSegments(name)}`;
          const r = el("tr", undefined, "clickable");
          r.append(
            el("td", name, "mono small"),
            el("td", fmtBytes(size), "mono small"),
            el("td", ctype || "--", "muted small"),
          );
          const act = el("td");
          act.append(
            btn("Download", async (e) => {
              e.stopPropagation();
              try {
                const b = await exploreCall("azuifer", blobPath, { endpoint: "blob", binary: true });
                const leaf = name.split("/").pop() || "blob.bin";
                downloadBytes(b.bytes, leaf, b.headers["content-type"] || "application/octet-stream");
              } catch (err) {
                toast(err.message, "err");
              }
            }, "btn-secondary btn-sm"),
            " ",
            btn("Delete", async (e) => {
              e.stopPropagation();
              try {
                await exploreCall("azuifer", blobPath, { method: "DELETE", endpoint: "blob" });
                toast(`Deleted blob "${name}"`, "ok");
                preview.replaceChildren();
                await loadItems();
              } catch (err) {
                toast(err.message, "err");
              }
            }, "btn-danger btn-sm"),
          );
          r.append(act);
          r.addEventListener("click", async () => {
            preview.replaceChildren(el("p", "Loading preview…", "muted small"));
            try {
              const b = await exploreCall("azuifer", blobPath, { endpoint: "blob", binary: true });
              const mime = b.headers["content-type"] || "application/octet-stream";
              let bodyText = "";
              try {
                const decoded = new TextDecoder("utf-8", { fatal: true }).decode(b.bytes.slice(0, 16384));
                const formatted = prettyPayload(decoded, false);
                bodyText = formatted.text;
              } catch {
                bodyText = `<binary payload: ${fmtBytes(b.bytes.length)} — use Download>`;
              }
              preview.replaceChildren(
                el("h4", `Preview: ${name}`),
                kvList([
                  ["Content-Type", mime],
                  ["ETag", b.headers.etag || "--"],
                  ["Size", fmtBytes(b.bytes.length)],
                ]),
                el("pre", bodyText, "code-block"),
              );
            } catch (err) {
              preview.replaceChildren(el("p", err.message, "muted small"));
            }
          });
          tbody.append(r);
        }
      } catch (err) {
        toast(err.message, "err");
      }
    };

    const bar = el("div", undefined, "toolbar");
    bar.append(prefixInput, btn("Filter", loadItems, "btn-secondary btn-sm"));

    const fileBar = el("div", undefined, "toolbar");
    fileBar.append(
      fileInput,
      btn("Upload File", async () => {
        const file = fileInput.files && fileInput.files[0];
        if (!file) return;
        if (file.size > MAX_UPLOAD_BYTES) {
          toast("File exceeds 1 MiB interactive upload limit", "err");
          return;
        }
        const targetName = uploadName.value.trim() || file.name;
        try {
          const bytes = new Uint8Array(await file.arrayBuffer());
          await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(container)}/${encodePathSegments(targetName)}`, {
            method: "PUT",
            endpoint: "blob",
            headers: {
              "x-ms-blob-type": "BlockBlob",
              "content-type": file.type || "application/octet-stream",
            },
            body: bytes,
          });
          fileInput.value = "";
          uploadName.value = "";
          toast(`Uploaded "${targetName}" (${fmtBytes(bytes.length)})`, "ok");
          await loadItems();
        } catch (err) {
          toast(err.message, "err");
        }
      }, "btn-secondary btn-sm"),
    );

    const uploadBar = el("div", undefined, "toolbar");
    uploadBar.append(
      uploadName,
      btn("Upload Text/JSON", async () => {
        const name = uploadName.value.trim();
        if (!name) return;
        try {
          await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(container)}/${encodePathSegments(name)}`, {
            method: "PUT",
            endpoint: "blob",
            headers: {
              "x-ms-blob-type": "BlockBlob",
              "content-type": name.endsWith(".json") ? "application/json" : "text/plain; charset=utf-8",
            },
            body: uploadBody.value,
          });
          uploadName.value = "";
          uploadBody.value = "";
          toast(`Uploaded "${name}"`, "ok");
          await loadItems();
        } catch (err) {
          toast(err.message, "err");
        }
      }, "btn-primary btn-sm"),
    );

    const table = el("table");
    const thead = el("thead");
    const hr = el("tr");
    for (const h of ["Blob", "Size", "Content-Type", ""]) hr.append(el("th", h));
    thead.append(hr);
    table.append(thead, tbody);

    right.append(
      el("h3", `Container: ${container}`),
      bar,
      el("div", undefined, "table-wrap"),
      preview,
      el("h4", "Upload Blob"),
      uploadBar,
      uploadBody,
      fileBar,
    );
    right.querySelector(".table-wrap").append(table);
    await loadItems();
  }

  await loadContainers();
}

// ── Queues (Azure Storage Queues — full live visibility) ─────────────────────

async function renderQueues(host) {
  host.replaceChildren();
  const split = el("div", undefined, "split-narrow");
  const left = el("div", undefined, "panel-box");
  const right = el("div", undefined, "panel-box");
  split.append(left, right);
  host.append(split);

  let selectedQueue = null;
  let autoDecodeB64 = true;
  let autoRefreshTimer = null;

  const stopAutoRefresh = () => {
    if (autoRefreshTimer !== null) {
      clearInterval(autoRefreshTimer);
      autoRefreshTimer = null;
    }
  };

  const qInput = el("input");
  qInput.placeholder = "new-queue";
  const qList = el("ul", undefined, "item-list");
  const bar = el("div", undefined, "toolbar");
  bar.append(
    qInput,
    btn("Create", async () => {
      const name = qInput.value.trim().toLowerCase();
      if (!name) return;
      try {
        await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(name)}`, {
          method: "PUT",
          endpoint: "queue",
        });
        qInput.value = "";
        toast(`Created queue "${name}"`, "ok");
        await loadQueues();
      } catch (err) {
        toast(err.message, "err");
      }
    }, "btn-primary btn-sm"),
  );
  left.append(el("h3", "Storage Queues"), bar, qList);

  async function queueCount(name) {
    try {
      const meta = await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(name)}?comp=metadata`, {
        method: "HEAD",
        endpoint: "queue",
      });
      const count = meta.headers["x-ms-approximate-messages-count"];
      return count !== undefined ? count : "?";
    } catch {
      return "?";
    }
  }

  async function loadQueues() {
    qList.replaceChildren();
    try {
      const res = await exploreCall("azuifer", `${ACCOUNT}?comp=list`, { endpoint: "queue" });
      const names = xmlAll(xmlDoc(res.text), "Queue")
        .map((n) => xmlText(n, "Name"))
        .filter(Boolean);
      if (!names.length) {
        stopAutoRefresh();
        qList.append(el("li", "No storage queues yet.", "muted small"));
        right.replaceChildren(el("p", "Create a queue to enqueue or peek messages.", "muted small"));
        return;
      }
      if (!selectedQueue || !names.includes(selectedQueue)) selectedQueue = names[0];
      const counts = await Promise.all(names.map((n) => queueCount(n)));
      names.forEach((name, idx) => {
        const li = el("li", undefined, name === selectedQueue ? "item-row selected" : "item-row");
        const count = counts[idx];
        const rightGroup = el("div", undefined, "view-actions");
        rightGroup.append(
          pill(`${count}`, Number(count) > 0 ? "info" : ""),
          btn("Del", async (e) => {
            e.stopPropagation();
            if (!window.confirm(`Delete queue "${name}" and all its messages?`)) return;
            try {
              await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(name)}`, {
                method: "DELETE",
                endpoint: "queue",
              });
              toast(`Deleted queue "${name}"`, "ok");
              if (selectedQueue === name) selectedQueue = null;
              await loadQueues();
            } catch (err) {
              toast(err.message, "err");
            }
          }, "btn-danger btn-sm"),
        );
        li.append(el("span", name, "mono"), rightGroup);
        li.addEventListener("click", () => {
          selectedQueue = name;
          loadQueues();
        });
        qList.append(li);
      });
      await loadMessages(selectedQueue);
    } catch (err) {
      qList.append(el("li", err.message, "muted small"));
    }
  }

  async function loadMessages(queue) {
    stopAutoRefresh();
    right.replaceChildren();
    const countPill = pill("…", "info");
    const head = el("div", undefined, "card-head");
    head.append(el("h3", `Queue: ${queue}`), countPill);

    const msgArea = el("textarea");
    msgArea.rows = 3;
    msgArea.placeholder = "Message text or JSON…";

    const encodeChk = el("input");
    encodeChk.type = "checkbox";
    encodeChk.checked = true;
    const encodeLbl = el("label", undefined, "small muted");
    encodeLbl.append(encodeChk, " Base64-encode on send");

    const decodeChk = el("input");
    decodeChk.type = "checkbox";
    decodeChk.checked = autoDecodeB64;
    const decodeLbl = el("label", undefined, "small muted");
    decodeLbl.append(decodeChk, " Auto-decode Base64");

    const autoChk = el("input");
    autoChk.type = "checkbox";
    const autoLbl = el("label", undefined, "small muted");
    autoLbl.append(autoChk, " Auto-refresh (3s)");

    const msgsHost = el("div");

    const peek = async () => {
      const approx = await queueCount(queue);
      countPill.textContent = `~${approx} messages`;
      msgsHost.replaceChildren();
      try {
        const res = await exploreCall(
          "azuifer",
          `${ACCOUNT}/${encodeURIComponent(queue)}/messages?peekonly=true&numofmessages=32`,
          { endpoint: "queue" },
        );
        const items = xmlAll(xmlDoc(res.text), "QueueMessage");
        if (!items.length) {
          msgsHost.append(el("p", "Queue is empty (no visible messages).", "muted small"));
          return;
        }
        for (const m of items) {
          const card = el("div", undefined, "card");
          const rawText = xmlText(m, "MessageText");
          const fmt = prettyPayload(rawText, autoDecodeB64);
          const badges = [
            ["MessageId", xmlText(m, "MessageId")],
            ["Inserted", xmlText(m, "InsertionTime")],
            ["Expires", xmlText(m, "ExpirationTime")],
            ["DequeueCount", xmlText(m, "DequeueCount")],
          ];
          if (fmt.decoded) badges.push(["Encoding", "Base64 decoded"]);
          const msgId = xmlText(m, "MessageId") || "message";
          const msgBar = el("div", undefined, "toolbar");
          msgBar.append(
            btn("Download", () => {
              const ext = fmt.isJson ? "json" : "txt";
              downloadBytes(
                new TextEncoder().encode(fmt.text),
                `${queue}-${msgId}.${ext}`,
                fmt.isJson ? "application/json; charset=utf-8" : "text/plain; charset=utf-8",
              );
            }, "btn-secondary btn-sm"),
          );
          card.append(kvList(badges), el("pre", fmt.text, "code-block"), msgBar);
          msgsHost.append(card);
        }
      } catch (err) {
        msgsHost.append(el("p", err.message, "muted small"));
      }
    };

    decodeChk.addEventListener("change", () => {
      autoDecodeB64 = decodeChk.checked;
      peek();
    });

    autoChk.addEventListener("change", () => {
      stopAutoRefresh();
      if (autoChk.checked) {
        autoRefreshTimer = setInterval(() => {
          if (!host.isConnected) {
            stopAutoRefresh();
            return;
          }
          peek();
        }, 3000);
      }
    });

    const actions = el("div", undefined, "toolbar");
    actions.append(
      btn("Enqueue Message", async () => {
        const raw = msgArea.value;
        if (!raw) return;
        const payload = encodeChk.checked ? encodeBase64(raw) : raw;
        const escaped = payload.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
        try {
          await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(queue)}/messages`, {
            method: "POST",
            endpoint: "queue",
            headers: { "content-type": "application/xml" },
            body: `<QueueMessage><MessageText>${escaped}</MessageText></QueueMessage>`,
          });
          msgArea.value = "";
          toast("Message enqueued", "ok");
          await peek();
        } catch (err) {
          toast(err.message, "err");
        }
      }, "btn-primary btn-sm"),
      btn("Peek (32)", peek, "btn-secondary btn-sm"),
      btn("Dequeue Top", async () => {
        try {
          const got = await exploreCall(
            "azuifer",
            `${ACCOUNT}/${encodeURIComponent(queue)}/messages?numofmessages=1&visibilitytimeout=30`,
            { endpoint: "queue" },
          );
          const first = xmlAll(xmlDoc(got.text), "QueueMessage")[0];
          if (!first) {
            toast("No visible message to dequeue");
            return;
          }
          const id = xmlText(first, "MessageId");
          const receipt = xmlText(first, "PopReceipt");
          await exploreCall(
            "azuifer",
            `${ACCOUNT}/${encodeURIComponent(queue)}/messages/${encodeURIComponent(id)}?popreceipt=${encodeURIComponent(receipt)}`,
            { method: "DELETE", endpoint: "queue" },
          );
          toast(`Dequeued & deleted ${id}`, "ok");
          await peek();
        } catch (err) {
          toast(err.message, "err");
        }
      }, "btn-secondary btn-sm"),
      btn("Clear Queue", async () => {
        if (!window.confirm(`Clear ALL messages from "${queue}"?`)) return;
        try {
          await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(queue)}/messages`, {
            method: "DELETE",
            endpoint: "queue",
          });
          toast(`Cleared queue "${queue}"`, "ok");
          await peek();
        } catch (err) {
          toast(err.message, "err");
        }
      }, "btn-danger btn-sm"),
    );

    const opts = el("div", undefined, "toolbar");
    opts.append(encodeLbl, decodeLbl, autoLbl);

    right.append(head, msgArea, opts, actions, el("h4", "Visible Messages (non-destructive peek)"), msgsHost);
    await peek();
  }

  await loadQueues();
}

// ── Tables ───────────────────────────────────────────────────────────────────

async function renderTables(host) {
  host.replaceChildren();
  const split = el("div", undefined, "split-narrow");
  const left = el("div", undefined, "panel-box");
  const right = el("div", undefined, "panel-box");
  split.append(left, right);
  host.append(split);

  let selectedTable = null;
  const tInput = el("input");
  tInput.placeholder = "NewTable";
  const tList = el("ul", undefined, "item-list");
  const bar = el("div", undefined, "toolbar");
  bar.append(
    tInput,
    btn("Create", async () => {
      const name = tInput.value.trim();
      if (!name) return;
      try {
        await exploreCall("azuifer", `${ACCOUNT}/Tables`, {
          method: "POST",
          endpoint: "table",
          headers: { Accept: "application/json;odata=nometadata", "content-type": "application/json" },
          body: { TableName: name },
        });
        tInput.value = "";
        toast(`Created table "${name}"`, "ok");
        await loadTables();
      } catch (err) {
        toast(err.message, "err");
      }
    }, "btn-primary btn-sm"),
  );
  left.append(el("h3", "Tables"), bar, tList);

  async function loadTables() {
    tList.replaceChildren();
    try {
      const res = await exploreCall("azuifer", `${ACCOUNT}/Tables`, {
        endpoint: "table",
        headers: { Accept: "application/json;odata=nometadata" },
      });
      const names = (res.json?.value || []).map((t) => t.TableName).filter(Boolean);
      if (!names.length) {
        tList.append(el("li", "No tables yet.", "muted small"));
        right.replaceChildren(el("p", "Create a table to query or insert entities.", "muted small"));
        return;
      }
      if (!selectedTable || !names.includes(selectedTable)) selectedTable = names[0];
      for (const name of names) {
        const li = el("li", undefined, name === selectedTable ? "item-row selected" : "item-row");
        li.append(
          el("span", name, "mono"),
          btn("Del", async (e) => {
            e.stopPropagation();
            if (!window.confirm(`Delete table "${name}"?`)) return;
            try {
              await exploreCall("azuifer", `${ACCOUNT}/Tables('${encodeURIComponent(name)}')`, {
                method: "DELETE",
                endpoint: "table",
                headers: { Accept: "application/json;odata=nometadata" },
              });
              toast(`Deleted table "${name}"`, "ok");
              if (selectedTable === name) selectedTable = null;
              await loadTables();
            } catch (err) {
              toast(err.message, "err");
            }
          }, "btn-danger btn-sm"),
        );
        li.addEventListener("click", () => {
          selectedTable = name;
          loadTables();
        });
        tList.append(li);
      }
      await loadEntities(selectedTable);
    } catch (err) {
      tList.append(el("li", err.message, "muted small"));
    }
  }

  async function loadEntities(table) {
    right.replaceChildren(el("h3", `Table: ${table}`));
    const filterInput = el("input");
    filterInput.placeholder = "OData $filter (e.g. PartitionKey eq 'p1')";
    const gridHost = el("div", undefined, "table-wrap");
    const entityArea = el("textarea");
    entityArea.rows = 4;
    entityArea.value = pretty({ PartitionKey: "default", RowKey: "row-1", Value: "hello" });

    const query = async () => {
      const q = new URLSearchParams();
      if (filterInput.value.trim()) q.set("$filter", filterInput.value.trim());
      const suffix = q.toString() ? `?${q}` : "";
      gridHost.replaceChildren(el("p", "Loading…", "muted small"));
      try {
        const res = await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(table)}()${suffix}`, {
          endpoint: "table",
          headers: { Accept: "application/json;odata=nometadata" },
        });
        const rows = Array.isArray(res.json?.value) ? res.json.value : [];
        if (!rows.length) {
          gridHost.replaceChildren(el("p", "No entities matched.", "muted small"));
          return;
        }
        const cols = ["PartitionKey", "RowKey"];
        for (const row of rows) {
          for (const k of Object.keys(row)) {
            if (!cols.includes(k) && k !== "Timestamp") cols.push(k);
          }
        }
        const tbl = el("table");
        const thead = el("thead");
        const hr = el("tr");
        for (const c of cols) hr.append(el("th", c));
        hr.append(el("th", ""));
        thead.append(hr);
        const tbody = el("tbody");
        for (const row of rows) {
          const tr = el("tr");
          for (const c of cols) tr.append(el("td", row[c] === undefined ? "" : String(row[c]), "mono small"));
          const act = el("td");
          if (row.PartitionKey !== undefined && row.RowKey !== undefined) {
            act.append(
              btn("Del", async () => {
                const pk = String(row.PartitionKey).replace(/'/g, "''");
                const rk = String(row.RowKey).replace(/'/g, "''");
                try {
                  await exploreCall(
                    "azuifer",
                    `${ACCOUNT}/${encodeURIComponent(table)}(PartitionKey='${encodeURIComponent(pk)}',RowKey='${encodeURIComponent(rk)}')`,
                    {
                      method: "DELETE",
                      endpoint: "table",
                      headers: { "If-Match": "*", Accept: "application/json;odata=nometadata" },
                    },
                  );
                  toast("Entity deleted", "ok");
                  await query();
                } catch (err) {
                  toast(err.message, "err");
                }
              }, "btn-danger btn-sm"),
            );
          }
          tr.append(act);
          tbody.append(tr);
        }
        tbl.append(thead, tbody);
        gridHost.replaceChildren(tbl);
      } catch (err) {
        gridHost.replaceChildren(el("p", err.message, "muted small"));
      }
    };

    const bar = el("div", undefined, "toolbar");
    bar.append(filterInput, btn("Query", query, "btn-secondary btn-sm"));
    right.append(
      bar,
      gridHost,
      el("h4", "Insert Entity (JSON)"),
      entityArea,
      btn("Insert Entity", async () => {
        let payload;
        try {
          payload = JSON.parse(entityArea.value);
        } catch {
          toast("Entity must be valid JSON", "err");
          return;
        }
        try {
          await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(table)}`, {
            method: "POST",
            endpoint: "table",
            headers: { Accept: "application/json;odata=nometadata", "content-type": "application/json" },
            body: payload,
          });
          toast("Entity inserted", "ok");
          await query();
        } catch (err) {
          toast(err.message, "err");
        }
      }, "btn-primary btn-sm"),
    );
    await query();
  }

  await loadTables();
}

// ── Data Lake Storage Gen2 (DFS) ─────────────────────────────────────────────

async function renderDfs(host) {
  host.replaceChildren();
  const split = el("div", undefined, "split-narrow");
  const left = el("div", undefined, "panel-box");
  const right = el("div", undefined, "panel-box");
  split.append(left, right);
  host.append(split);

  let selectedFs = null;
  const fsIn = el("input");
  fsIn.placeholder = "new-filesystem";
  const fsList = el("ul", undefined, "item-list");
  const bar = el("div", undefined, "toolbar");
  bar.append(
    fsIn,
    btn("Create", async () => {
      const name = fsIn.value.trim().toLowerCase();
      if (!name) return;
      try {
        await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(name)}?resource=filesystem`, {
          method: "PUT",
          endpoint: "dfs",
        });
        fsIn.value = "";
        toast(`Created filesystem "${name}"`, "ok");
        await loadFilesystems();
      } catch (err) {
        toast(err.message, "err");
      }
    }, "btn-primary btn-sm"),
  );
  left.append(el("h3", "Filesystems"), bar, fsList);

  async function loadFilesystems() {
    fsList.replaceChildren();
    try {
      const res = await exploreCall("azuifer", `${ACCOUNT}?resource=account`, { endpoint: "dfs" });
      const items = (res.json?.filesystems || []).map((f) => f.name).filter(Boolean);
      if (!items.length) {
        fsList.append(el("li", "No DFS filesystems (requires AZUIFER_HNS_ACCOUNTS=devstoreaccount1).", "muted small"));
        right.replaceChildren(el("p", "Create a filesystem to browse hierarchical paths.", "muted small"));
        return;
      }
      if (!selectedFs || !items.includes(selectedFs)) selectedFs = items[0];
      for (const name of items) {
        const li = el("li", undefined, name === selectedFs ? "item-row selected" : "item-row");
        li.append(
          el("span", name, "mono"),
          btn("Del", async (e) => {
            e.stopPropagation();
            if (!window.confirm(`Delete filesystem "${name}"?`)) return;
            try {
              await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(name)}?resource=filesystem`, {
                method: "DELETE",
                endpoint: "dfs",
              });
              toast(`Deleted filesystem "${name}"`, "ok");
              if (selectedFs === name) selectedFs = null;
              await loadFilesystems();
            } catch (err) {
              toast(err.message, "err");
            }
          }, "btn-danger btn-sm"),
        );
        li.addEventListener("click", () => {
          selectedFs = name;
          loadFilesystems();
        });
        fsList.append(li);
      }
      await loadPaths(selectedFs);
    } catch (err) {
      fsList.append(el("li", err.message, "muted small"));
    }
  }

  async function loadPaths(fs) {
    right.replaceChildren(el("h3", `Filesystem: ${fs}`));
    const preview = el("div");
    const tbody = el("tbody");
    try {
      const res = await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(fs)}?resource=filesystem&recursive=true`, {
        endpoint: "dfs",
      });
      const paths = res.json?.paths || [];
      if (!paths.length) {
        const tr = el("tr");
        const td = el("td", "Filesystem is empty.", "muted");
        td.colSpan = 4;
        tr.append(td);
        tbody.append(tr);
      } else {
        for (const p of paths) {
          const filePath = `${ACCOUNT}/${encodeURIComponent(fs)}/${encodePathSegments(p.name)}`;
          const tr = el("tr", undefined, p.isDirectory ? "" : "clickable");
          tr.append(
            el("td", p.isDirectory ? `${p.name}/` : p.name, "mono small"),
            el("td", p.isDirectory ? "dir" : "file", "muted small"),
            el("td", p.isDirectory ? "--" : fmtBytes(p.contentLength), "mono small"),
          );
          const act = el("td");
          if (!p.isDirectory) {
            act.append(
              btn("Download", async (e) => {
                e.stopPropagation();
                try {
                  const b = await exploreCall("azuifer", filePath, { endpoint: "dfs", binary: true });
                  const leaf = p.name.split("/").pop() || "file.bin";
                  downloadBytes(b.bytes, leaf, b.headers["content-type"] || "application/octet-stream");
                } catch (err) {
                  toast(err.message, "err");
                }
              }, "btn-secondary btn-sm"),
            );
            tr.addEventListener("click", async () => {
              preview.replaceChildren(el("p", "Loading preview…", "muted small"));
              try {
                const fileRes = await exploreCall("azuifer", filePath, { endpoint: "dfs" });
                preview.replaceChildren(
                  el("h4", `Preview: ${p.name}`),
                  el("pre", fileRes.json ? pretty(fileRes.json) : fileRes.text.slice(0, 16384), "code-block"),
                );
              } catch (err) {
                preview.replaceChildren(el("p", err.message, "muted small"));
              }
            });
          }
          tr.append(act);
          tbody.append(tr);
        }
      }
    } catch (err) {
      right.append(el("p", err.message, "muted small"));
      return;
    }
    const tbl = el("table");
    const thead = el("thead");
    const hr = el("tr");
    for (const h of ["Path", "Type", "Size", ""]) hr.append(el("th", h));
    thead.append(hr);
    tbl.append(thead, tbody);
    const wrap = el("div", undefined, "table-wrap");
    wrap.append(tbl);
    right.append(wrap, preview);
  }

  await loadFilesystems();
}

// ── Azure Files (FileREST) ───────────────────────────────────────────────────

async function renderFiles(host) {
  host.replaceChildren();
  const split = el("div", undefined, "split-narrow");
  const left = el("div", undefined, "panel-box");
  const right = el("div", undefined, "panel-box");
  split.append(left, right);
  host.append(split);

  let selectedShare = null;
  const shareIn = el("input");
  shareIn.placeholder = "new-share";
  const shareList = el("ul", undefined, "item-list");
  const bar = el("div", undefined, "toolbar");
  bar.append(
    shareIn,
    btn("Create", async () => {
      const name = shareIn.value.trim().toLowerCase();
      if (!name) return;
      try {
        await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(name)}?restype=share`, {
          method: "PUT",
          endpoint: "files",
        });
        shareIn.value = "";
        toast(`Created share "${name}"`, "ok");
        await loadShares();
      } catch (err) {
        toast(err.message, "err");
      }
    }, "btn-primary btn-sm"),
  );
  left.append(el("h3", "File Shares"), bar, shareList);

  async function loadShares() {
    shareList.replaceChildren();
    try {
      const res = await exploreCall("azuifer", `${ACCOUNT}?comp=list`, { endpoint: "files" });
      const names = xmlAll(xmlDoc(res.text), "Share")
        .map((n) => xmlText(n, "Name"))
        .filter(Boolean);
      if (!names.length) {
        shareList.append(el("li", "No file shares yet.", "muted small"));
        right.replaceChildren(el("p", "Create a share to browse directories and files.", "muted small"));
        return;
      }
      if (!selectedShare || !names.includes(selectedShare)) selectedShare = names[0];
      for (const name of names) {
        const li = el("li", undefined, name === selectedShare ? "item-row selected" : "item-row");
        li.append(
          el("span", name, "mono"),
          btn("Del", async (e) => {
            e.stopPropagation();
            if (!window.confirm(`Delete share "${name}"?`)) return;
            try {
              await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(name)}?restype=share`, {
                method: "DELETE",
                endpoint: "files",
              });
              toast(`Deleted share "${name}"`, "ok");
              if (selectedShare === name) selectedShare = null;
              await loadShares();
            } catch (err) {
              toast(err.message, "err");
            }
          }, "btn-danger btn-sm"),
        );
        li.addEventListener("click", () => {
          selectedShare = name;
          loadShares();
        });
        shareList.append(li);
      }
      await loadDirectory(selectedShare, "");
    } catch (err) {
      shareList.append(el("li", err.message, "muted small"));
    }
  }

  async function loadDirectory(share, dirPath) {
    right.replaceChildren();
    const head = el("div", undefined, "card-head");
    head.append(el("h3", dirPath ? `Share: ${share}/${dirPath}` : `Share: ${share}`));
    if (dirPath) {
      const parent = dirPath.split("/").slice(0, -1).join("/");
      head.append(btn("Up", () => loadDirectory(share, parent), "btn-secondary btn-sm"));
    }
    right.append(head);

    const preview = el("div");
    const tbody = el("tbody");
    const base = dirPath
      ? `${ACCOUNT}/${encodeURIComponent(share)}/${encodePathSegments(dirPath)}`
      : `${ACCOUNT}/${encodeURIComponent(share)}`;
    try {
      const res = await exploreCall("azuifer", `${base}?restype=directory&comp=list`, { endpoint: "files" });
      const doc = xmlDoc(res.text);
      const dirs = xmlAll(doc, "Directory").map((n) => xmlText(n, "Name")).filter(Boolean);
      const files = xmlAll(doc, "File").map((n) => ({
        name: xmlText(n, "Name"),
        size: xmlText(n, "Content-Length"),
      })).filter((f) => f.name);

      if (!dirs.length && !files.length) {
        const tr = el("tr");
        const td = el("td", "Directory is empty.", "muted");
        td.colSpan = 4;
        tr.append(td);
        tbody.append(tr);
      }
      for (const d of dirs) {
        const tr = el("tr", undefined, "clickable");
        tr.append(el("td", `${d}/`, "mono small"), el("td", "dir", "muted small"), el("td", "--", "mono small"), el("td"));
        tr.addEventListener("click", () => loadDirectory(share, dirPath ? `${dirPath}/${d}` : d));
        tbody.append(tr);
      }
      for (const f of files) {
        const fp = `${base}/${encodeURIComponent(f.name)}`;
        const tr = el("tr", undefined, "clickable");
        tr.append(el("td", f.name, "mono small"), el("td", "file", "muted small"), el("td", fmtBytes(f.size), "mono small"));
        const act = el("td");
        act.append(
          btn("Download", async (e) => {
            e.stopPropagation();
            try {
              const b = await exploreCall("azuifer", fp, { endpoint: "files", binary: true });
              downloadBytes(b.bytes, f.name, b.headers["content-type"] || "application/octet-stream");
            } catch (err) {
              toast(err.message, "err");
            }
          }, "btn-secondary btn-sm"),
        );
        tr.append(act);
        tr.addEventListener("click", async () => {
          preview.replaceChildren(el("p", "Loading preview…", "muted small"));
          try {
            const fileRes = await exploreCall("azuifer", fp, { endpoint: "files" });
            preview.replaceChildren(
              el("h4", `Preview: ${f.name}`),
              el("pre", fileRes.json ? pretty(fileRes.json) : fileRes.text.slice(0, 16384), "code-block"),
            );
          } catch (err) {
            preview.replaceChildren(el("p", err.message, "muted small"));
          }
        });
        tbody.append(tr);
      }
    } catch (err) {
      right.append(el("p", err.message, "muted small"));
      return;
    }

    const tbl = el("table");
    const thead = el("thead");
    const hr = el("tr");
    for (const h of ["Entry", "Type", "Size", ""]) hr.append(el("th", h));
    thead.append(hr);
    tbl.append(thead, tbody);
    const wrap = el("div", undefined, "table-wrap");
    wrap.append(tbl);
    right.append(wrap, preview);
  }

  await loadShares();
}
