// Service Bus Explorer (Azbus): Queues, Topics, Subscriptions, Send, Peek, and DLQ Inspector.

import {
  btn,
  el,
  emptyState,
  exploreCall,
  kvList,
  pill,
  pretty,
  toast,
  viewHead,
} from "./api.js";

export async function renderServiceBus(root, ctx) {
  root.replaceChildren();
  const running = ctx.isRunning("azbus");
  root.append(
    viewHead("Service Bus Explorer", "Inspect queues, topics, subscriptions, active messages, and dead-letter queues on Azbus.", [
      pill(running ? "azbus online" : "azbus stopped", running ? "ok" : ""),
      btn("Refresh", () => renderServiceBus(root, ctx)),
    ]),
  );

  if (!running) {
    root.append(
      emptyState(
        "Azbus is not registered with this host",
        "Start Azbus with azuniverse up --with azbus or launch it standalone.",
        "azbus serve",
      ),
    );
    return;
  }

  const split = el("div", undefined, "split-narrow");
  const left = el("div", undefined, "panel-box");
  const right = el("div", undefined, "panel-box");
  split.append(left, right);
  root.append(split);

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
        await exploreCall("azbus", `admin/queues/${encodeURIComponent(name)}`, {
          method: "PUT",
          endpoint: "admin",
          body: {},
        });
        createInput.value = "";
        toast(`Created queue "${name}"`, "ok");
        await loadEntities();
      } catch (err) {
        toast(err.message, "err");
      }
    }, "btn-primary btn-sm"),
  );
  left.append(el("h3", "Entities"), createBar, entityList);
  right.append(el("h3", "Queue / Topic Workbench"), el("p", "Select a queue or topic to send or peek messages.", "muted small"));

  async function inspectEntity(kind, name, meta) {
    right.replaceChildren();
    const head = el("div", undefined, "card-head");
    head.append(
      el("h3", `${kind}: ${name}`),
      pill(`active ${meta.active_message_count ?? meta.active ?? 0}`, "info"),
      pill(`dlq ${meta.dead_letter_message_count ?? meta.dead_letter ?? 0}`, "warn"),
    );
    right.append(head);

    // Send Test Message form
    const bodyArea = el("textarea");
    bodyArea.rows = 3;
    bodyArea.value = pretty({ event: "order.created", orderId: "ord-1001" });
    const corrIn = el("input");
    corrIn.placeholder = "CorrelationId (optional)";
    const labelIn = el("input");
    labelIn.placeholder = "Subject / Label (optional)";
    const sendRow = el("div", undefined, "field-row");
    sendRow.append(corrIn, labelIn);

    const msgsOut = el("pre", "Click Peek Active or Peek DLQ to inspect messages.", "code-block");

    const peek = async (subpath) => {
      msgsOut.textContent = "Peeking…";
      try {
        const res = await exploreCall("azbus", `admin/${kind}/${encodeURIComponent(name)}/${subpath}`, {
          endpoint: "admin",
        });
        msgsOut.textContent = pretty(res.json ?? res.text);
      } catch (err) {
        msgsOut.textContent = err.message;
      }
    };

    const actions = el("div", undefined, "toolbar");
    actions.append(
      btn("Send Message", async () => {
        try {
          const props = {};
          if (corrIn.value.trim()) props.CorrelationId = corrIn.value.trim();
          if (labelIn.value.trim()) props.Label = labelIn.value.trim();
          await exploreCall("azbus", `${encodeURIComponent(name)}/messages`, {
            method: "POST",
            headers: {
              "content-type": "application/json",
              BrokerProperties: JSON.stringify(props),
            },
            body: bodyArea.value,
          });
          toast(`Sent message to ${name}`, "ok");
          await peek("peek");
        } catch (err) {
          toast(err.message, "err");
        }
      }, "btn-primary btn-sm"),
      btn("Peek Active", () => peek("peek"), "btn-secondary btn-sm"),
      btn("Peek DLQ", () => peek("deadletter/peek"), "btn-secondary btn-sm"),
      btn("Requeue DLQ", async () => {
        try {
          await exploreCall("azbus", `admin/${kind}/${encodeURIComponent(name)}/deadletter/requeue`, {
            method: "POST",
            endpoint: "admin",
            body: {},
          });
          toast(`Requeued DLQ messages for ${name}`, "ok");
          await peek("peek");
        } catch (err) {
          toast(err.message, "err");
        }
      }, "btn-secondary btn-sm"),
    );

    right.append(
      el("h4", "Send Test Message"),
      sendRow,
      bodyArea,
      actions,
      el("h4", "Messages"),
      msgsOut,
    );
  }

  async function loadEntities() {
    entityList.replaceChildren();
    let found = 0;
    for (const kind of ["queues", "topics"]) {
      try {
        const res = await exploreCall("azbus", `admin/${kind}`, { endpoint: "admin" });
        const list = Array.isArray(res.json) ? res.json : res.json?.[kind] || res.json?.value || [];
        for (const item of list) {
          const name = typeof item === "string" ? item : item.name || item.id;
          if (!name) continue;
          found += 1;
          const li = el("li", undefined, "item-row");
          const dlq = item.dead_letter_message_count ?? item.dead_letter ?? 0;
          li.append(
            el("span", name, "mono"),
            pill(dlq > 0 ? `dlq ${dlq}` : kind.slice(0, -1), dlq > 0 ? "warn" : ""),
          );
          li.addEventListener("click", () => inspectEntity(kind, name, typeof item === "object" ? item : {}));
          entityList.append(li);
        }
      } catch {
        // Ignore absent endpoint kinds on older azbus versions.
      }
    }
    if (!found) {
      entityList.append(el("li", "No queues or topics found yet.", "muted small"));
      try {
        const st = await exploreCall("azbus", "status", { endpoint: "admin" });
        right.append(kvList([["Admin status", pretty(st.json ?? st.text)]]));
      } catch {
        // Skip status fallback if unavailable.
      }
    }
  }

  await loadEntities();
}
