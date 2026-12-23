// Key Vault Explorer (Azcipher): Secrets, Keys, and Certificates via /ui/api/explore/azcipher.
// Secret values are masked by default, revealed only on explicit click, and never persisted.

import {
  btn,
  confirmDel,
  copyText,
  el,
  emptyState,
  exploreCall,
  inp,
  kvList,
  makeTabs,
  pill,
  pretty,
  sel,
  splitView,
  toast,
  toolbar,
  tryRun,
  viewHead,
} from "./api.js";

const API_VER = "api-version=7.4";
const enc = encodeURIComponent;
const kv = (path, opts = {}) => exploreCall("azcipher", `${path}${path.includes("?") ? "&" : "?"}${API_VER}`, opts);
const tailSegment = (id) => String(id || "").split("/").filter(Boolean).pop() || id;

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
    root.append(emptyState("Azcipher is not registered with this host", "Start Azcipher separately. Use this POSIX command only on loopback: it serves plain HTTP without sign-in.", `AZUNIVERSE_ADMIN_URL=${window.location.origin} azcipher serve --in-memory --insecure-http --auth off`));
    return;
  }

  await makeTabs(root, [
    ["secrets", "Secrets", renderSecrets],
    ["keys", "Keys", renderKeys],
    ["certs", "Certificates", renderCerts],
  ]);
}

async function renderSecrets(host) {
  host.replaceChildren();
  const { split, left, right } = splitView(false);
  host.append(split);

  const [nameIn, valIn] = [inp("secret-name"), inp("secret value", "", "password")];
  const list = el("ul", undefined, "item-list");
  left.append(
    el("h3", "Secrets"),
    toolbar(nameIn, valIn, btn("Set Secret", () => tryRun(async () => {
      const name = nameIn.value.trim();
      if (!name) return;
      await kv(`secrets/${enc(name)}`, { method: "PUT", body: { value: valIn.value } });
      nameIn.value = "";
      valIn.value = "";
      toast(`Saved secret "${name}"`, "ok");
      await loadList();
    }), "btn-primary btn-sm")),
    list,
  );
  right.append(el("h3", "Secret Inspector"), el("p", "Select a secret to inspect versions or reveal its value.", "muted small"));

  async function inspectSecret(name) {
    right.replaceChildren(el("h3", `Secret: ${name}`));
    let revealed = false;
    let secretValue = null;
    const valueDisplay = el("pre", "•••••••••••• (click Reveal to fetch value)", "code-block");
    const revealBtn = btn("Reveal Value", () => tryRun(async () => {
      if (revealed) {
        revealed = false;
        secretValue = null;
        valueDisplay.textContent = "•••••••••••• (masked)";
        revealBtn.textContent = "Reveal Value";
        return;
      }
      secretValue = (await kv(`secrets/${enc(name)}`)).json?.value ?? "";
      revealed = true;
      valueDisplay.textContent = secretValue;
      revealBtn.textContent = "Hide Value";
    }), "btn-primary btn-sm");

    const versionsPre = el("pre", "Loading versions…", "code-block");
    right.append(
      toolbar(
        revealBtn,
        btn("Copy Value", () => (!revealed || secretValue === null ? toast("Reveal the secret first before copying", "err") : copyText(secretValue, "secret value")), "btn-secondary btn-sm"),
        btn("Soft-Delete", async () => {
          if (await confirmDel(`Delete secret "${name}"?`, async () => {
            await kv(`secrets/${enc(name)}`, { method: "DELETE" });
            toast(`Deleted secret "${name}"`, "ok");
          })) {
            right.replaceChildren(el("p", "Secret deleted.", "muted small"));
            await loadList();
          }
        }, "btn-danger btn-sm"),
      ),
      valueDisplay,
      el("h4", "Versions"),
      versionsPre,
    );

    try {
      const vers = await kv(`secrets/${enc(name)}/versions`);
      versionsPre.textContent = pretty(vers.json?.value ?? vers.text);
    } catch (err) {
      versionsPre.textContent = err.message;
    }
  }

  async function loadList() {
    list.replaceChildren();
    try {
      const items = (await kv("secrets")).json?.value || [];
      if (!items.length) return list.append(el("li", "No secrets in vault.", "muted small"));
      for (const item of items) {
        const name = tailSegment(item.id);
        const li = el("li", undefined, "item-row");
        li.append(el("span", name, "mono"), pill(item.attributes?.enabled === false ? "disabled" : "enabled", item.attributes?.enabled === false ? "warn" : "ok"));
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
  const { split, left, right } = splitView(false);
  host.append(split);

  const keyName = inp("signing-key");
  const ktySel = sel(["RSA", "EC"]);
  const list = el("ul", undefined, "item-list");
  left.append(
    el("h3", "Keys"),
    toolbar(keyName, ktySel, btn("Create Key", () => tryRun(async () => {
      const name = keyName.value.trim();
      if (!name) return;
      await kv(`keys/${enc(name)}/create`, { method: "POST", body: { kty: ktySel.value } });
      keyName.value = "";
      toast(`Created ${ktySel.value} key "${name}"`, "ok");
      await load();
    }), "btn-primary btn-sm")),
    list,
  );
  right.append(el("h3", "Key Details"), el("p", "Select a key to view its public JWK.", "muted small"));

  async function load() {
    list.replaceChildren();
    try {
      const items = (await kv("keys")).json?.value || [];
      if (!items.length) return list.append(el("li", "No keys in vault.", "muted small"));
      for (const item of items) {
        const name = tailSegment(item.kid);
        const li = el("li", undefined, "item-row");
        li.append(el("span", name, "mono"));
        li.addEventListener("click", () => tryRun(async () => {
          const detail = await kv(`keys/${enc(name)}`);
          right.replaceChildren(
            el("h3", `Key: ${name}`),
            kvList([["kty", detail.json?.key?.kty], ["kid", detail.json?.key?.kid]]),
            el("pre", pretty(detail.json ?? detail.text), "code-block"),
          );
        }));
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
    const items = (await kv("certificates")).json?.value || [];
    box.append(el("h3", `Certificates (${items.length})`));
    if (!items.length) return box.append(el("p", "No certificates stored in vault.", "muted small"));
    box.append(el("pre", pretty(items), "code-block"));
  } catch (err) {
    box.append(el("p", err.message, "muted small"));
  }
}
