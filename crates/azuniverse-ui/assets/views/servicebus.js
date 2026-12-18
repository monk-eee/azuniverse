// Service Bus Explorer (Azbus): Real AtomPub Queues, Topics, Subscriptions,
// live Active/DLQ/Scheduled counts, Send, Pop, and non-destructive Admin Peek (ADR-0013).

import {
  btn,
  downloadBytes,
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

const ATOM_ENTRY_CT = "application/atom+xml;type=entry;charset=utf-8";
const QUEUE_CREATE_XML =
  '<?xml version="1.0" encoding="utf-8"?>' +
  '<entry><content type="application/xml"><QueueDescription/></content></entry>';

function parseAtomEntries(xmlString) {
  return xmlAll(xmlDoc(xmlString), "entry").map((entry) => ({
    name: xmlText(entry, "title"),
    active: Number(xmlText(entry, "ActiveMessageCount") || "0"),
    dlq: Number(xmlText(entry, "DeadLetterMessageCount") || "0"),
    scheduled: Number(xmlText(entry, "ScheduledMessageCount") || "0"),
    transferDlq: Number(xmlText(entry, "TransferDeadLetterMessageCount") || "0"),
  })).filter((e) => e.name);
}

function formatMessageBody(msg) {
  if (typeof msg.body_utf8 === "string") {
    try {
      return pretty(JSON.parse(msg.body_utf8));
    } catch {
      return msg.body_utf8;
    }
  }
  if (typeof msg.body_base64 === "string") {
    return `<binary base64 (${fmtBytes(msg.body_bytes ?? 0)}): ${msg.body_base64.slice(0, 256)}>`;
  }
  return pretty(msg);
}

export async function renderServiceBus(root, ctx) {
  root.replaceChildren();
  const running = ctx.isRunning("azbus");
  root.append(
    viewHead(
      "Service Bus Explorer",
      "Inspect queues, topics, subscriptions, active/DLQ counts, and peek messages on Azbus.",
      [
        pill(running ? "azbus online" : "azbus stopped", running ? "ok" : ""),
        btn("Refresh", () => renderServiceBus(root, ctx)),
      ],
    ),
  );

  if (!running) {
    root.append(
      emptyState(
        "Azbus is not registered with this host",
        "Start Azbus with AZUNIVERSE_ADMIN_URL set to this host, run azuniverse up --with azbus, or click Discover Local in Fleet.",
        `AZUNIVERSE_ADMIN_URL=${window.location.origin} azbus serve --in-memory --queue orders`,
      ),
    );
    return;
  }

  const split = el("div", undefined, "split-narrow");
  const left = el("div", undefined, "panel-box");
  const right = el("div", undefined, "panel-box");
  split.append(left, right);
  root.append(split);

  let autoRefreshTimer = null;
  const stopAutoRefresh = () => {
    if (autoRefreshTimer !== null) {
      clearInterval(autoRefreshTimer);
      autoRefreshTimer = null;
    }
  };

  const entityList = el("ul", undefined, "item-list");
  const createInput = el("input");
  createInput.placeholder = "new-queue";
  const createBar = el("div", undefined, "toolbar");
  createBar.append(
    createInput,
    btn("Create Queue", async () => {
      const name = createInput.value.trim();
      if (!name) return;
      try {
        await exploreCall("azbus", `${encodeURIComponent(name)}?api-version=2021-05`, {
          method: "PUT",
          endpoint: "servicebus-http",
          headers: { "content-type": ATOM_ENTRY_CT },
          body: QUEUE_CREATE_XML,
        });
        createInput.value = "";
        toast(`Created queue "${name}"`, "ok");
        await loadEntities();
      } catch (err) {
        toast(err.message, "err");
      }
    }, "btn-primary btn-sm"),
  );
  left.append(el("h3", "Queues, Topics & Subscriptions"), createBar, entityList);
  right.append(
    el("h3", "Queue / Subscription Workbench"),
    el("p", "Select a queue, topic, or subscription to view counts, peek active/DLQ messages, or send test messages.", "muted small"),
  );

  async function inspectEntity(entity) {
    stopAutoRefresh();
    right.replaceChildren();
    const activePill = pill(`active ${entity.active}`, entity.active > 0 ? "info" : "");
    const dlqPill = pill(`dlq ${entity.dlq}`, entity.dlq > 0 ? "warn" : "");
    const schedPill = pill(`sched ${entity.scheduled}`, "");
    const head = el("div", undefined, "card-head");
    const badges = el("div", undefined, "view-actions");
    badges.append(activePill, dlqPill, schedPill);
    head.append(el("h3", `${entity.kind}: ${entity.label}`), badges);
    right.append(head);

    const bodyArea = el("textarea");
    bodyArea.rows = 3;
    bodyArea.value = pretty({ event: "order.created", orderId: "ord-1001" });
    const corrIn = el("input");
    corrIn.placeholder = "CorrelationId (optional)";
    const labelIn = el("input");
    labelIn.placeholder = "Subject / Label (optional)";
    const sendRow = el("div", undefined, "field-row");
    sendRow.append(corrIn, labelIn);

    const msgsHost = el("div");
    let currentSubqueue = "active";

    const refreshCounts = async () => {
      try {
        const res = await exploreCall("azbus", `${entity.httpPath}?api-version=2021-05`, { endpoint: "servicebus-http" });
        const parsed = parseAtomEntries(res.text)[0];
        if (parsed) {
          activePill.textContent = `active ${parsed.active}`;
          activePill.className = parsed.active > 0 ? "pill info" : "pill";
          dlqPill.textContent = `dlq ${parsed.dlq}`;
          dlqPill.className = parsed.dlq > 0 ? "pill warn" : "pill";
          schedPill.textContent = `sched ${parsed.scheduled}`;
        }
      } catch {
        // Counts remain best-effort.
      }
    };

    const peek = async (subqueue = currentSubqueue) => {
      currentSubqueue = subqueue;
      await refreshCounts();
      if (!entity.canPeek) {
        msgsHost.replaceChildren(el("p", "Topics fan out to subscriptions — select a subscription to peek messages.", "muted small"));
        return;
      }
      msgsHost.replaceChildren(el("p", `Peeking ${subqueue}…`, "muted small"));
      try {
        const res = await exploreCall(
          "azbus",
          `admin/peek/${entity.peekPath}?subqueue=${encodeURIComponent(subqueue)}&count=32`,
          { endpoint: "admin" },
        );
        const list = Array.isArray(res.json?.messages) ? res.json.messages : [];
        msgsHost.replaceChildren();
        if (!list.length) {
          msgsHost.append(el("p", `No messages in ${subqueue} sub-queue.`, "muted small"));
          return;
        }
        for (const m of list) {
          const card = el("div", undefined, "card");
          const rows = [
            ["Seq", m.sequence_number],
            ["MessageId", m.message_id],
            ["DeliveryCount", m.delivery_count],
            ["Enqueued", m.enqueued_time_utc],
          ];
          if (m.subject) rows.push(["Subject", m.subject]);
          if (m.correlation_id) rows.push(["CorrelationId", m.correlation_id]);
          if (m.session_id) rows.push(["SessionId", m.session_id]);
          if (m.dead_letter_reason) rows.push(["DLQ Reason", m.dead_letter_reason]);
          if (m.dead_letter_error_description) rows.push(["DLQ Detail", m.dead_letter_error_description]);
          const bodyText = formatMessageBody(m);
          const msgBar = el("div", undefined, "toolbar");
          msgBar.append(
            btn("Download", () => {
              const safeName = entity.label.replace(/[^a-zA-Z0-9._-]+/g, "_");
              downloadBytes(
                new TextEncoder().encode(bodyText),
                `${safeName}-seq${m.sequence_number ?? "msg"}.txt`,
                "text/plain; charset=utf-8",
              );
            }, "btn-secondary btn-sm"),
          );
          card.append(kvList(rows), el("pre", bodyText, "code-block"), msgBar);
          msgsHost.append(card);
        }
      } catch (err) {
        msgsHost.replaceChildren(
          el(
            "p",
            err.status === 404
              ? "Non-destructive /admin/peek is not exposed on this Azbus build (upgrade Azbus or use Pop Top)."
              : err.message,
            "muted small",
          ),
        );
      }
    };

    const autoChk = el("input");
    autoChk.type = "checkbox";
    const autoLbl = el("label", undefined, "small muted");
    autoLbl.append(autoChk, " Auto-refresh (3s)");
    autoChk.addEventListener("change", () => {
      stopAutoRefresh();
      if (autoChk.checked) {
        autoRefreshTimer = setInterval(() => {
          if (!root.isConnected) {
            stopAutoRefresh();
            return;
          }
          peek(currentSubqueue);
        }, 3000);
      }
    });

    const actions = el("div", undefined, "toolbar");
    if (entity.canSend) {
      actions.append(
        btn("Send Message", async () => {
          try {
            const props = {};
            if (corrIn.value.trim()) props.CorrelationId = corrIn.value.trim();
            if (labelIn.value.trim()) props.Label = labelIn.value.trim();
            await exploreCall("azbus", `${entity.httpPath}/messages`, {
              method: "POST",
              endpoint: "servicebus-http",
              headers: {
                "content-type": "application/json",
                BrokerProperties: JSON.stringify(props),
              },
              body: bodyArea.value,
            });
            toast(`Sent message to ${entity.label}`, "ok");
            await peek("active");
          } catch (err) {
            toast(err.message, "err");
          }
        }, "btn-primary btn-sm"),
      );
    }
    if (entity.canPeek) {
      actions.append(
        btn("Peek Active", () => peek("active"), "btn-secondary btn-sm"),
        btn("Peek DLQ", () => peek("deadletter"), "btn-secondary btn-sm"),
        btn("Pop Top (Receive & Delete)", async () => {
          const suffix = currentSubqueue === "deadletter" ? "/$deadletterqueue/messages/head" : "/messages/head";
          try {
            const res = await exploreCall("azbus", `${entity.httpPath}${suffix}`, {
              method: "DELETE",
              endpoint: "servicebus-http",
            });
            toast(res.status === 204 ? "Queue is empty" : "Popped 1 message", res.status === 204 ? "" : "ok");
            await peek(currentSubqueue);
          } catch (err) {
            toast(err.message, "err");
          }
        }, "btn-danger btn-sm"),
      );
    }
    actions.append(autoLbl);

    if (entity.canSend) {
      right.append(el("h4", "Send Test Message"), sendRow, bodyArea);
    }
    right.append(actions, el("h4", "Messages"), msgsHost);
    await peek("active");
  }

  async function loadEntities() {
    entityList.replaceChildren();
    const items = [];
    try {
      const qRes = await exploreCall("azbus", "$Resources/Queues?api-version=2021-05", { endpoint: "servicebus-http" });
      for (const q of parseAtomEntries(qRes.text)) {
        const enc = encodeURIComponent(q.name);
        items.push({
          kind: "queue",
          label: q.name,
          httpPath: enc,
          peekPath: enc,
          canSend: true,
          canPeek: true,
          canDelete: true,
          ...q,
        });
      }
    } catch (err) {
      entityList.append(el("li", `Queues error: ${err.message}`, "muted small"));
    }

    try {
      const tRes = await exploreCall("azbus", "$Resources/Topics?api-version=2021-05", { endpoint: "servicebus-http" });
      for (const t of parseAtomEntries(tRes.text)) {
        const encT = encodeURIComponent(t.name);
        items.push({
          kind: "topic",
          label: t.name,
          httpPath: encT,
          peekPath: encT,
          canSend: true,
          canPeek: false,
          canDelete: false,
          ...t,
        });
        try {
          const sRes = await exploreCall("azbus", `${encT}/Subscriptions?api-version=2021-05`, { endpoint: "servicebus-http" });
          for (const s of parseAtomEntries(sRes.text)) {
            const subPath = `${encT}/Subscriptions/${encodeURIComponent(s.name)}`;
            items.push({
              kind: "subscription",
              label: `${t.name}/${s.name}`,
              httpPath: subPath,
              peekPath: subPath,
              canSend: false,
              canPeek: true,
              canDelete: false,
              ...s,
            });
          }
        } catch {
          // Ignore subscription listing errors per topic.
        }
      }
    } catch {
      // Ignore topic listing error if none configured.
    }

    if (!items.length) {
      entityList.append(el("li", "No queues or topics yet — create a queue above.", "muted small"));
      return;
    }

    for (const item of items) {
      const li = el("li", undefined, "item-row");
      const rightGroup = el("div", undefined, "view-actions");
      if (item.canPeek) {
        rightGroup.append(pill(String(item.active), item.active > 0 ? "info" : ""));
        if (item.dlq > 0) rightGroup.append(pill(`dlq ${item.dlq}`, "warn"));
      } else {
        rightGroup.append(pill("topic", ""));
      }
      if (item.canDelete) {
        rightGroup.append(
          btn("Del", async (e) => {
            e.stopPropagation();
            if (!window.confirm(`Delete queue "${item.label}"?`)) return;
            try {
              await exploreCall("azbus", `${item.httpPath}?api-version=2021-05`, {
                method: "DELETE",
                endpoint: "servicebus-http",
              });
              toast(`Deleted queue "${item.label}"`, "ok");
              await loadEntities();
            } catch (err) {
              toast(err.message, "err");
            }
          }, "btn-danger btn-sm"),
        );
      }
      li.append(el("span", item.kind === "subscription" ? `↳ ${item.label}` : item.label, "mono small"), rightGroup);
      li.addEventListener("click", () => inspectEntity(item));
      entityList.append(li);
    }
    await inspectEntity(items[0]);
  }

  await loadEntities();
}
