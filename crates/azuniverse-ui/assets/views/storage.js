// Storage Explorer (Azuifer): Blobs, Queues, and Tables via /ui/api/explore/azuifer.

import {
  btn,
  el,
  emptyState,
  exploreCall,
  fmtBytes,
  kvList,
  pill,
  pretty,
  toast,
  viewHead,
  xmlAll,
  xmlDoc,
  xmlText,
} from "./api.js";

const ACCOUNT = "devstoreaccount1";

export async function renderStorage(root, ctx) {
  root.replaceChildren();
  const running = ctx.isRunning("azuifer");
  root.append(
    viewHead("Storage Explorer", "Browse Blob containers, Queue messages, and Table entities on Azuifer.", [
      pill(running ? "azuifer online" : "azuifer stopped", running ? "ok" : ""),
      btn("Refresh", () => renderStorage(root, ctx)),
    ]),
  );

  if (!running) {
    root.append(
      emptyState(
        "Azuifer is not registered with this host",
        "Start Azuifer with azuniverse up --with azuifer or launch it standalone and register with discovery.",
        "azuifer serve",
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
          const r = el("tr", undefined, "clickable");
          r.append(
            el("td", name, "mono small"),
            el("td", fmtBytes(size), "mono small"),
            el("td", ctype || "--", "muted small"),
          );
          const act = el("td");
          act.append(
            btn("Delete", async (e) => {
              e.stopPropagation();
              try {
                await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(container)}/${name}`, {
                  method: "DELETE",
                  endpoint: "blob",
                });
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
              const b = await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(container)}/${name}`, {
                endpoint: "blob",
              });
              preview.replaceChildren(
                el("h4", `Preview: ${name}`),
                kvList([
                  ["Content-Type", b.headers["content-type"] || "--"],
                  ["ETag", b.headers.etag || "--"],
                  ["Size", fmtBytes(b.text.length)],
                ]),
                el("pre", b.json ? pretty(b.json) : b.text.slice(0, 16384), "code-block"),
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

    const uploadBar = el("div", undefined, "toolbar");
    uploadBar.append(
      uploadName,
      btn("Upload BlockBlob", async () => {
        const name = uploadName.value.trim();
        if (!name) return;
        try {
          await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(container)}/${name}`, {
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
    );
    right.querySelector(".table-wrap").append(table);
    await loadItems();
  }

  await loadContainers();
}

// ── Queues ───────────────────────────────────────────────────────────────────

async function renderQueues(host) {
  host.replaceChildren();
  const split = el("div", undefined, "split-narrow");
  const left = el("div", undefined, "panel-box");
  const right = el("div", undefined, "panel-box");
  split.append(left, right);
  host.append(split);

  let selectedQueue = null;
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
  left.append(el("h3", "Queues"), bar, qList);

  async function loadQueues() {
    qList.replaceChildren();
    try {
      const res = await exploreCall("azuifer", `${ACCOUNT}?comp=list`, { endpoint: "queue" });
      const names = xmlAll(xmlDoc(res.text), "Queue")
        .map((n) => xmlText(n, "Name"))
        .filter(Boolean);
      if (!names.length) {
        qList.append(el("li", "No queues yet.", "muted small"));
        right.replaceChildren(el("p", "Create a queue to enqueue or peek messages.", "muted small"));
        return;
      }
      if (!selectedQueue || !names.includes(selectedQueue)) selectedQueue = names[0];
      for (const name of names) {
        const li = el("li", undefined, name === selectedQueue ? "item-row selected" : "item-row");
        li.append(el("span", name, "mono"));
        li.addEventListener("click", () => {
          selectedQueue = name;
          loadQueues();
        });
        qList.append(li);
      }
      await loadMessages(selectedQueue);
    } catch (err) {
      qList.append(el("li", err.message, "muted small"));
    }
  }

  async function loadMessages(queue) {
    right.replaceChildren(el("h3", `Queue: ${queue}`));
    const msgArea = el("textarea");
    msgArea.rows = 3;
    msgArea.placeholder = "Message text…";
    const msgsHost = el("div");

    const peek = async () => {
      msgsHost.replaceChildren();
      try {
        const res = await exploreCall(
          "azuifer",
          `${ACCOUNT}/${encodeURIComponent(queue)}/messages?peekonly=true&numofmessages=32`,
          { endpoint: "queue" },
        );
        const items = xmlAll(xmlDoc(res.text), "QueueMessage");
        if (!items.length) {
          msgsHost.append(el("p", "Queue is empty.", "muted small"));
          return;
        }
        for (const m of items) {
          const card = el("div", undefined, "card");
          card.append(
            kvList([
              ["MessageId", xmlText(m, "MessageId")],
              ["Inserted", xmlText(m, "InsertionTime")],
              ["DequeueCount", xmlText(m, "DequeueCount")],
            ]),
            el("pre", xmlText(m, "MessageText"), "code-block"),
          );
          msgsHost.append(card);
        }
      } catch (err) {
        msgsHost.append(el("p", err.message, "muted small"));
      }
    };

    const actions = el("div", undefined, "toolbar");
    actions.append(
      btn("Enqueue Message", async () => {
        const text = msgArea.value;
        if (!text) return;
        const escaped = text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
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
      btn("Peek", peek, "btn-secondary btn-sm"),
    );

    right.append(msgArea, actions, msgsHost);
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
        li.append(el("span", name, "mono"));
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
    const out = el("pre", "Loading…", "code-block");
    const entityArea = el("textarea");
    entityArea.rows = 4;
    entityArea.value = pretty({ PartitionKey: "default", RowKey: "row-1", Value: "hello" });

    const query = async () => {
      const q = new URLSearchParams();
      if (filterInput.value.trim()) q.set("$filter", filterInput.value.trim());
      const suffix = q.toString() ? `?${q}` : "";
      try {
        const res = await exploreCall("azuifer", `${ACCOUNT}/${encodeURIComponent(table)}()${suffix}`, {
          endpoint: "table",
          headers: { Accept: "application/json;odata=nometadata" },
        });
        out.textContent = pretty(res.json?.value ?? res.text);
      } catch (err) {
        out.textContent = err.message;
      }
    };

    const bar = el("div", undefined, "toolbar");
    bar.append(filterInput, btn("Query", query, "btn-secondary btn-sm"));
    right.append(
      bar,
      out,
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
