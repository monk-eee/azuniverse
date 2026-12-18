// Entra ID Explorer (Azguard): OIDC/JWKS, Token Mint & Live JWT Inspector, Key Rotation, CAE Revocation.
// Minted tokens remain strictly in memory and are never persisted to storage.

import {
  btn,
  copyText,
  decodeJwt,
  el,
  emptyState,
  exploreCall,
  kvList,
  pill,
  pretty,
  toast,
  viewHead,
} from "./api.js";

export async function renderEntra(root, ctx) {
  root.replaceChildren();
  const running = ctx.isRunning("azguard");
  root.append(
    viewHead("Entra ID Explorer", "Mint RS256 OIDC tokens, inspect JWT claims, rotate JWKS signing keys, and trigger CAE revocation on Azguard.", [
      pill(running ? "azguard online" : "azguard stopped", running ? "ok" : ""),
      btn("Refresh", () => renderEntra(root, ctx)),
    ]),
  );

  if (!running) {
    root.append(
      emptyState(
        "Azguard is not registered with this host",
        "Launch Azguard with azuniverse up --with azguard or run azguard serve.",
        "azguard serve",
      ),
    );
    return;
  }

  const split = el("div", undefined, "split");
  const left = el("div", undefined, "panel-box");
  const right = el("div", undefined, "panel-box");
  split.append(left, right);
  root.append(split);

  // ── Left: Token Mint & CAE Revocation ──
  left.append(el("h3", "Mint RS256 Token"));

  const tidIn = el("input");
  tidIn.placeholder = "Tenant ID (optional, defaults to server tenant)";
  const subIn = el("input");
  subIn.value = "dev-user";
  subIn.placeholder = "Subject / OID";
  const audIn = el("input");
  audIn.value = "00000000-0000-0000-0000-000000000001";
  audIn.placeholder = "Audience (GUID or app ID URI)";
  const idtypSel = el("select");
  for (const t of ["user", "app"]) {
    const o = el("option", `idtyp: ${t}`);
    o.value = t;
    idtypSel.append(o);
  }
  const rolesIn = el("input");
  rolesIn.value = "Reader,Writer";
  rolesIn.placeholder = "Roles (comma-separated)";
  const groupsIn = el("input");
  groupsIn.placeholder = "Groups (comma-separated, optional)";
  const ttlIn = el("input");
  ttlIn.type = "number";
  ttlIn.value = "3600";
  ttlIn.placeholder = "TTL seconds";

  const grid1 = el("div", undefined, "field-row");
  grid1.append(subIn, audIn);
  const grid2 = el("div", undefined, "field-row");
  grid2.append(idtypSel, ttlIn);
  const grid3 = el("div", undefined, "field-row");
  grid3.append(rolesIn, groupsIn);

  let lastToken = "";
  const tokenBox = el("div");

  const mintBtn = btn("Mint Token", async () => {
    const roles = rolesIn.value.split(",").map((s) => s.trim()).filter(Boolean);
    const groups = groupsIn.value.split(",").map((s) => s.trim()).filter(Boolean);
    const body = {
      sub: subIn.value.trim() || "dev-user",
      oid: subIn.value.trim() || "dev-user",
      aud: audIn.value.trim() || "00000000-0000-0000-0000-000000000001",
      idtyp: idtypSel.value,
      roles,
      ttl_secs: Number(ttlIn.value) || 3600,
    };
    if (tidIn.value.trim()) body.tid = tidIn.value.trim();
    if (groups.length) body.groups = groups;

    try {
      const res = await exploreCall("azguard", "admin/tokens/mint", {
        method: "POST",
        endpoint: "admin",
        body,
      });
      lastToken = res.json?.access_token || res.json?.token || "";
      const decoded = decodeJwt(lastToken);
      tokenBox.replaceChildren();
      if (!lastToken) {
        tokenBox.append(el("pre", pretty(res.json ?? res.text), "code-block"));
        return;
      }
      const actions = el("div", undefined, "toolbar");
      actions.append(
        btn("Copy Bearer Token", () => copyText(lastToken, "JWT"), "btn-secondary btn-sm"),
        btn("Revoke Subject (CAE)", async () => {
          try {
            await exploreCall("azguard", "admin/tokens/revoke", {
              method: "POST",
              endpoint: "admin",
              body: { sub: body.sub, oid: body.oid },
            });
            toast(`CAE revoked tokens for ${body.sub}`, "ok");
          } catch (err) {
            toast(err.message, "err");
          }
        }, "btn-danger btn-sm"),
      );
      tokenBox.append(
        actions,
        el("h4", "Decoded Header"),
        el("pre", pretty(decoded?.header ?? {}), "code-block"),
        el("h4", "Decoded Claims (in memory only)"),
        el("pre", pretty(decoded?.payload ?? {}), "code-block"),
      );
      toast("Minted RS256 token", "ok");
    } catch (err) {
      toast(err.message, "err");
    }
  }, "btn-primary");

  left.append(tidIn, grid1, grid2, grid3, mintBtn, tokenBox);

  // ── Right: OIDC Metadata, JWKS Keys & Rotation ──
  const metaOut = el("div");
  const jwksOut = el("pre", "Loading JWKS…", "code-block");
  const personasOut = el("pre", "Loading personas…", "code-block");

  const rotateBtn = btn("Rotate Signing Keys", async () => {
    try {
      await exploreCall("azguard", "admin/keys/rotate", {
        method: "POST",
        endpoint: "admin",
        body: {},
      });
      toast("Rotated active RS256 signing key", "ok");
      await loadDiscovery();
    } catch (err) {
      toast(err.message, "err");
    }
  }, "btn-secondary btn-sm");

  const rightHead = el("div", undefined, "card-head");
  rightHead.append(el("h3", "OIDC & Signing Keys"), rotateBtn);
  right.append(rightHead, metaOut, el("h4", "Active JWKS"), jwksOut, el("h4", "Personas / Principals"), personasOut);

  async function loadDiscovery() {
    metaOut.replaceChildren();
    try {
      const st = await exploreCall("azguard", "status", { endpoint: "admin" });
      const tenant = st.json?.tenant_id || st.json?.default_tenant || "common";
      const oidc = await exploreCall("azguard", `${encodeURIComponent(tenant)}/v2.0/.well-known/openid-configuration`);
      metaOut.append(
        kvList([
          ["Issuer", oidc.json?.issuer || "--"],
          ["Tenant", tenant],
          ["JWKS Path", `${tenant}/discovery/v2.0/keys`],
          ["Algs", (oidc.json?.id_token_signing_alg_values_supported || ["RS256"]).join(", ")],
        ]),
      );
      const keys = await exploreCall("azguard", `${encodeURIComponent(tenant)}/discovery/v2.0/keys`);
      const kids = (keys.json?.keys || []).map((k) => ({ kid: k.kid, kty: k.kty, alg: k.alg, use: k.use }));
      jwksOut.textContent = pretty(kids.length ? kids : keys.json ?? keys.text);
    } catch (err) {
      metaOut.append(el("p", err.message, "muted small"));
    }

    try {
      const p = await exploreCall("azguard", "admin/personas", { endpoint: "admin" });
      personasOut.textContent = pretty(p.json ?? p.text);
    } catch {
      personasOut.textContent = "Persona list not exposed by this Azguard version.";
    }
  }

  await loadDiscovery();
}
