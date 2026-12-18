// Key Vault Explorer (Azcipher): Secrets, Keys, and Certificates via /ui/api/explore/azcipher.
// Secret values are masked by default, revealed only on explicit click, and never persisted.

import {
  btn,
  copyText,
  el,
  emptyState,
  exploreCall,
  kvList,
  pill,
  pretty,
  toast,
  viewHead,
} from "./api.js";

const API_VER = "api-version=7.4";

function tailSegment(id) {
  const parts = String(id || "").split("/").filter(Boolean);
  return parts[parts.length - 1] || id;
}

export async function renderKeyVault(root, ctx) {
  root.replaceChildren();
  const running = ctx.isRunning("azcipher");
  root.append(
    viewHead("Key Vault Explorer", "Inspect Secrets (click-to-reveal, never cached), Keys, and Certificates on Azcipher.", [
      pill(running ? "azcipher online" : "azcipher stopped", running ? "ok" : ""),
      btn("Refresh", () => renderKeyVault(root, ctx)),
    ]),
  );

  if (!running) {
    root.append(
      emptyState(
        "Azcipher is not registered with this host",
        "Launch Azcipher with azuniverse up --with azcipher or start it standalone.",
        "azcipher serve",
      ),
    );
    return;
  }

  const tabs = el("div", undefined, "subtabs");
  const body = el("div");
  const modes = [
    ["secrets", "Secrets", renderSecrets],
    ["keys", "Keys", renderKeys],
    ["certs", "Certificates", renderCerts],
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
    b.setAttribute("aria-selected", String(id === "secrets"));
    b.addEventListener("click", () => selectTab(id, fn));
    tabBtns.push(b);
    tabs.append(b);
  }

  root.append(tabs, body);
  await selectTab("secrets", renderSecrets);
}

async function renderSecrets(host) {
  host.replaceChildren();
  const split = el("div", undefined, "split");
  const left = el("div", undefined, "panel-box");
  const right = el("div", undefined, "panel-box");
  split.append(left, right);
  host.append(split);

  const nameIn = el("input");
  nameIn.placeholder = "secret-name";
  const valIn = el("input");
  valIn.type = "password";
  valIn.placeholder = "secret value";
  const createRow = el("div", undefined, "toolbar");
  createRow.append(
    nameIn,
    valIn,
    btn("Set Secret", async () => {
      const name = nameIn.value.trim();
      if (!name) return;
      try {
        await exploreCall("azcipher", `secrets/${encodeURIComponent(name)}?${API_VER}`, {
          method: "PUT",
          body: { value: valIn.value },
        });
        nameIn.value = "";
        valIn.value = "";
        toast(`Saved secret "${name}"`, "ok");
        await loadList();
      } catch (err) {
        toast(err.message, "err");
      }
    }, "btn-primary btn-sm"),
  );

  const list = el("ul", undefined, "item-list");
  left.append(el("h3", "Secrets"), createRow, list);
  right.append(el("h3", "Secret Inspector"), el("p", "Select a secret to inspect versions or reveal its value.", "muted small"));

  async function inspectSecret(name) {
    right.replaceChildren(el("h3", `Secret: ${name}`));
    let revealed = false;
    let secretValue = null;

    const valueDisplay = el("pre", "•••••••••••• (click Reveal to fetch value)", "code-block");
    const revealBtn = btn("Reveal Value", async () => {
      if (revealed) {
        revealed = false;
        secretValue = null;
        valueDisplay.textContent = "•••••••••••• (masked)";
        revealBtn.textContent = "Reveal Value";
        return;
      }
      try {
        const res = await exploreCall("azcipher", `secrets/${encodeURIComponent(name)}?${API_VER}`);
        secretValue = res.json?.value ?? "";
        revealed = true;
        valueDisplay.textContent = secretValue;
        revealBtn.textContent = "Hide Value";
      } catch (err) {
        toast(err.message, "err");
      }
    }, "btn-primary btn-sm");

    const actions = el("div", undefined, "toolbar");
    actions.append(
      revealBtn,
      btn("Copy Value", async () => {
        if (!revealed || secretValue === null) {
          toast("Reveal the secret first before copying", "err");
          return;
        }
        await copyText(secretValue, "secret value");
      }, "btn-secondary btn-sm"),
      btn("Soft-Delete", async () => {
        if (!window.confirm(`Delete secret "${name}"?`)) return;
        try {
          await exploreCall("azcipher", `secrets/${encodeURIComponent(name)}?${API_VER}`, {
            method: "DELETE",
          });
          toast(`Deleted secret "${name}"`, "ok");
          right.replaceChildren(el("p", "Secret deleted.", "muted small"));
          await loadList();
        } catch (err) {
          toast(err.message, "err");
        }
      }, "btn-danger btn-sm"),
    );

    const versionsPre = el("pre", "Loading versions…", "code-block");
    right.append(actions, valueDisplay, el("h4", "Versions"), versionsPre);

    try {
      const vers = await exploreCall("azcipher", `secrets/${encodeURIComponent(name)}/versions?${API_VER}`);
      versionsPre.textContent = pretty(vers.json?.value ?? vers.text);
    } catch (err) {
      versionsPre.textContent = err.message;
    }
  }

  async function loadList() {
    list.replaceChildren();
    try {
      const res = await exploreCall("azcipher", `secrets?${API_VER}`);
      const items = res.json?.value || [];
      if (!items.length) {
        list.append(el("li", "No secrets in vault.", "muted small"));
        return;
      }
      for (const item of items) {
        const name = tailSegment(item.id);
        const li = el("li", undefined, "item-row");
        li.append(
          el("span", name, "mono"),
          pill(item.attributes?.enabled === false ? "disabled" : "enabled", item.attributes?.enabled === false ? "warn" : "ok"),
        );
        li.addEventListener("click", () => inspectSecret(name));
        list.append(li);
      }
    } catch (err) {
      list.append(el("li", err.message, "muted small"));
    }
  }

  await loadList();
}

async function renderKeys(host) {
  host.replaceChildren();
  const split = el("div", undefined, "split");
  const left = el("div", undefined, "panel-box");
  const right = el("div", undefined, "panel-box");
  split.append(left, right);
  host.append(split);

  const keyName = el("input");
  keyName.placeholder = "signing-key";
  const ktySel = el("select");
  for (const k of ["RSA", "EC"]) {
    const o = el("option", k);
    o.value = k;
    ktySel.append(o);
  }
  const bar = el("div", undefined, "toolbar");
  bar.append(
    keyName,
    ktySel,
    btn("Create Key", async () => {
      const name = keyName.value.trim();
      if (!name) return;
      try {
        await exploreCall("azcipher", `keys/${encodeURIComponent(name)}/create?${API_VER}`, {
          method: "POST",
          body: { kty: ktySel.value },
        });
        keyName.value = "";
        toast(`Created ${ktySel.value} key "${name}"`, "ok");
        await load();
      } catch (err) {
        toast(err.message, "err");
      }
    }, "btn-primary btn-sm"),
  );

  const list = el("ul", undefined, "item-list");
  left.append(el("h3", "Keys"), bar, list);
  right.append(el("h3", "Key Details"), el("p", "Select a key to view its public JWK.", "muted small"));

  async function load() {
    list.replaceChildren();
    try {
      const res = await exploreCall("azcipher", `keys?${API_VER}`);
      const items = res.json?.value || [];
      if (!items.length) {
        list.append(el("li", "No keys in vault.", "muted small"));
        return;
      }
      for (const item of items) {
        const name = tailSegment(item.kid);
        const li = el("li", undefined, "item-row");
        li.append(el("span", name, "mono"));
        li.addEventListener("click", async () => {
          try {
            const detail = await exploreCall("azcipher", `keys/${encodeURIComponent(name)}?${API_VER}`);
            right.replaceChildren(
              el("h3", `Key: ${name}`),
              kvList([
                ["kty", detail.json?.key?.kty],
                ["kid", detail.json?.key?.kid],
              ]),
              el("pre", pretty(detail.json ?? detail.text), "code-block"),
            );
          } catch (err) {
            toast(err.message, "err");
          }
        });
        list.append(li);
      }
    } catch (err) {
      list.append(el("li", err.message, "muted small"));
    }
  }

  await load();
}

async function renderCerts(host) {
  host.replaceChildren();
  const box = el("div", undefined, "panel-box");
  host.append(box);
  try {
    const res = await exploreCall("azcipher", `certificates?${API_VER}`);
    const items = res.json?.value || [];
    box.append(el("h3", `Certificates (${items.length})`));
    if (!items.length) {
      box.append(el("p", "No certificates stored in vault.", "muted small"));
      return;
    }
    box.append(el("pre", pretty(items), "code-block"));
  } catch (err) {
    box.append(el("p", err.message, "muted small"));
  }
}
