// Service Bus Explorer (Azbus): Real AtomPub Queues, Topics, Subscriptions,
// live Active/DLQ/Scheduled counts, Send, Pop, and non-destructive Admin Peek (ADR-0013).

import {
  btn,
  confirmDel,
  downloadBytes,
  el,
  emptyState,
  exploreCall,
  fieldRow,
  fmtBytes,
  inp,
  kvList,
  pill,
  pretty,
  splitView,
  toast,
  toolbar,
  tryRun,
  viewHead,
  xmlAll,
  xmlDoc,
  xmlText,
} from "./api.js";

const enc = encodeURIComponent;
const sb = (path, opts = {}) => exploreCall("azbus", path, { endpoint: "servicebus-http", ...opts });
const ATOM_ENTRY_CT = "application/atom+xml;type=entry;charset=utf-8";
const QUEUE_CREATE_XML = '<?xml version="1.0" encoding="utf-8"?><entry><content type="application/xml"><QueueDescription/></content></entry>';

function parseAtomEntries(xmlString) {
  return xmlAll(xmlDoc(xmlString), "entry").map((e) => ({
    name: xmlText(e, "title"),
    active: Number(xmlText(e, "ActiveMessageCount") || "0"),
    dlq: Number(xmlText(e, "DeadLetterMessageCount") || "0"),
    scheduled: Number(xmlText(e, "ScheduledMessageCount") || "0"),
    transferDlq: Number(xmlText(e, "TransferDeadLetterMessageCount") || "0"),
  })).filter((e) => e.name);
}

function formatMessageBody(msg) {
  if (typeof msg.body_utf8 === "string") {
    try { return pretty(JSON.parse(msg.body_utf8)); } catch { return msg.body_utf8; }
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
    viewHead("Service Bus Explorer", "Inspect queues, topics, subscriptions, active/DLQ counts, and peek messages on Azbus.", [
      pill(running ? "azbus online" : "azbus stopped", running ? "ok" : ""),
      btn("Refresh", () => renderServiceBus(root, ctx)),
    ]),
  );

  if (!running) {
    root.append(emptyState(
      "Azbus is not registered with this host",
      "Start Azbus with AZUNIVERSE_ADMIN_URL set to this host, run azuniverse up --with azbus, or click Discover Local in Fleet.",
      `AZUNIVERSE_ADMIN_URL=${window.location.origin} azbus serve --in-memory --queue orders`,
    ));
    return;
  }

  const { split, left, right } = splitView(true);
  root.append(split);
  let timer = null;
  const stopTimer = () => { if (timer !== null) { clearInterval(timer); timer = null; } };

  const entityList = el("ul", undefined, "item-list");
  const createIn = inp("new-queue");
  left.append(
    el("h3", "Queues, Topics & Subscriptions"),
    toolbar(createIn, btn("Create Queue", () => tryRun(async () => {
      const name = createIn.value.trim();
      if (!name) return;
      await sb(`${enc(name)}?api-version=2021-05`, { method: "PUT", headers: { "content-type": ATOM_ENTRY_CT }, body: QUEUE_CREATE_XML });
      createIn.value = "";
      toast(`Created queue "${name}"`, "ok");
      await loadEntities();
    }), "btn-primary btn-sm")),
    entityList,
  );
  right.append(el("h3", "Queue / Subscription Workbench"), el("p", "Select a queue, topic, or subscription to view counts, peek active/DLQ messages, or send test messages.", "muted small"));

  async function inspectEntity(entity) {
    stopTimer();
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
    const [corrIn, labelIn] = [inp("CorrelationId (optional)"), inp("Subject / Label (optional)")];
    const msgsHost = el("div");
    let currentSubqueue = "active";

    const refreshCounts = async () => {
      try {
        const parsed = parseAtomEntries((await sb(`${entity.httpPath}?api-version=2021-05`)).text)[0];
        if (parsed) {
          activePill.textContent = `active ${parsed.active}`;
          activePill.className = parsed.active > 0 ? "pill info" : "pill";
          dlqPill.textContent = `dlq ${parsed.dlq}`;
          dlqPill.className = parsed.dlq > 0 ? "pill warn" : "pill";
          schedPill.textContent = `sched ${parsed.scheduled}`;
        }
      } catch {
        // Best-effort counts.
      }
    };

    const peek = async (subqueue = currentSubqueue) => {
      currentSubqueue = subqueue;
      await refreshCounts();
      if (!entity.canPeek) return msgsHost.replaceChildren(el("p", "Topics fan out to subscriptions — select a subscription to peek messages.", "muted small"));
      msgsHost.replaceChildren(el("p", `Peeking ${subqueue}…`, "muted small"));
      try {
        const list = (await exploreCall("azbus", `admin/peek/${entity.peekPath}?subqueue=${enc(subqueue)}&count=32`, { endpoint: "admin" })).json?.messages || [];
        msgsHost.replaceChildren();
        if (!list.length) return msgsHost.append(el("p", `No messages in ${subqueue} sub-queue.`, "muted small"));
        for (const m of list) {
          const card = el("div", undefined, "card");
          const rows = [["Seq", m.sequence_number], ["MessageId", m.message_id], ["DeliveryCount", m.delivery_count], ["Enqueued", m.enqueued_time_utc]];
          if (m.subject) rows.push(["Subject", m.subject]);
          if (m.correlation_id) rows.push(["CorrelationId", m.correlation_id]);
          if (m.session_id) rows.push(["SessionId", m.session_id]);
          if (m.dead_letter_reason) rows.push(["DLQ Reason", m.dead_letter_reason]);
          if (m.dead_letter_error_description) rows.push(["DLQ Detail", m.dead_letter_error_description]);
          const bodyText = formatMessageBody(m);
          card.append(
            kvList(rows),
            el("pre", bodyText, "code-block"),
            toolbar(btn("Download", () => downloadBytes(new TextEncoder().encode(bodyText), `${entity.label.replace(/[^a-zA-Z0-9._-]+/g, "_")}-seq${m.sequence_number ?? "msg"}.txt`, "text/plain; charset=utf-8"), "btn-secondary btn-sm")),
          );
          msgsHost.append(card);
        }
      } catch (err) {
        msgsHost.replaceChildren(el("p", err.status === 404 ? "Non-destructive /admin/peek is not exposed on this Azbus build (upgrade Azbus or use Pop Top)." : err.message, "muted small"));
      }
    };

    const autoChk = inp("", "", "checkbox");
    const autoLbl = el("label", undefined, "small muted");
    autoLbl.append(autoChk, " Auto-refresh (3s)");
    autoChk.addEventListener("change", () => {
      stopTimer();
      if (autoChk.checked) timer = setInterval(() => (!root.isConnected ? stopTimer() : peek(currentSubqueue)), 3000);
    });

    const acts = [];
    if (entity.canSend) {
      acts.push(btn("Send Message", () => tryRun(async () => {
        const props = {};
        if (corrIn.value.trim()) props.CorrelationId = corrIn.value.trim();
        if (labelIn.value.trim()) props.Label = labelIn.value.trim();
        await sb(`${entity.httpPath}/messages`, { method: "POST", headers: { "content-type": "application/json", BrokerProperties: JSON.stringify(props) }, body: bodyArea.value });
        toast(`Sent message to ${entity.label}`, "ok");
        await peek("active");
      }), "btn-primary btn-sm"));
    }
    if (entity.canPeek) {
      acts.push(
        btn("Peek Active", () => peek("active"), "btn-secondary btn-sm"),
        btn("Peek DLQ", () => peek("deadletter"), "btn-secondary btn-sm"),
        btn("Pop Top (Receive & Delete)", () => tryRun(async () => {
          const suffix = currentSubqueue === "deadletter" ? "/$deadletterqueue/messages/head" : "/messages/head";
          const res = await sb(`${entity.httpPath}${suffix}`, { method: "DELETE" });
          toast(res.status === 204 ? "Queue is empty" : "Popped 1 message", res.status === 204 ? "" : "ok");
          await peek(currentSubqueue);
        }), "btn-danger btn-sm"),
      );
    }
    acts.push(autoLbl);

    if (entity.canSend) right.append(el("h4", "Send Test Message"), fieldRow(corrIn, labelIn), bodyArea);
    right.append(toolbar(...acts), el("h4", "Messages"), msgsHost);
    await peek("active");
  }

  async function loadEntities() {
    entityList.replaceChildren();
    const items = [];
    try {
      for (const q of parseAtomEntries((await sb("$Resources/Queues?api-version=2021-05")).text)) {
        const e = enc(q.name);
        items.push({ kind: "queue", label: q.name, httpPath: e, peekPath: e, canSend: true, canPeek: true, canDelete: true, ...q });
      }
    } catch (err) {
      entityList.append(el("li", `Queues error: ${err.message}`, "muted small"));
    }
    try {
      for (const t of parseAtomEntries((await sb("$Resources/Topics?api-version=2021-05")).text)) {
        const et = enc(t.name);
        items.push({ kind: "topic", label: t.name, httpPath: et, peekPath: et, canSend: true, canPeek: false, canDelete: false, ...t });
        try {
          for (const s of parseAtomEntries((await sb(`${et}/Subscriptions?api-version=2021-05`)).text)) {
            const sp = `${et}/Subscriptions/${enc(s.name)}`;
            items.push({ kind: "subscription", label: `${t.name}/${s.name}`, httpPath: sp, peekPath: sp, canSend: false, canPeek: true, canDelete: false, ...s });
          }
        } catch { /* ignore per-topic errors */ }
      }
    } catch { /* ignore when no topics */ }

    if (!items.length) return entityList.append(el("li", "No queues or topics yet — create a queue above.", "muted small"));
    for (const item of items) {
      const li = el("li", undefined, "item-row");
      const grp = el("div", undefined, "view-actions");
      if (item.canPeek) {
        grp.append(pill(String(item.active), item.active > 0 ? "info" : ""));
        if (item.dlq > 0) grp.append(pill(`dlq ${item.dlq}`, "warn"));
      } else grp.append(pill("topic", ""));
      if (item.canDelete) {
        grp.append(btn("Del", async (e) => {
          e.stopPropagation();
          if (await confirmDel(`Delete queue "${item.label}"?`, async () => {
            await sb(`${item.httpPath}?api-version=2021-05`, { method: "DELETE" });
            toast(`Deleted queue "${item.label}"`, "ok");
          })) await loadEntities();
        }, "btn-danger btn-sm"));
      }
      li.append(el("span", item.kind === "subscription" ? `↳ ${item.label}` : item.label, "mono small"), grp);
      li.addEventListener("click", () => inspectEntity(item));
      entityList.append(li);
    }
    await inspectEntity(items[0]);
  }

  await loadEntities();
}
