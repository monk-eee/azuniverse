// Entra ID Explorer (Azguard): Mint & Verify, Directory, Keys & CAE, Device Codes & OIDC.
// Minted tokens stay strictly in memory and are never persisted to storage.

import {
  addRow,
  btn,
  confirmDel,
  copyText,
  csv,
  decodeJwt,
  downloadBytes,
  el,
  emptyRow,
  emptyState,
  exploreCall,
  fieldRow,
  fmtUnix,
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
  tryRun,
  viewHead,
} from "./api.js";

const enc = encodeURIComponent;
const ENC = new TextEncoder();
const adm = (path, opts = {}) => exploreCall("azguard", path, { ...opts, endpoint: "admin" });
const oidc = (path, opts = {}) => exploreCall("azguard", path, { ...opts, endpoint: "entra-oidc" });

function admDel(label, msg, path, doneMsg, after) {
  return btn(label, async () => {
    if (await confirmDel(msg, async () => {
      await adm(path, { method: "DELETE" });
      toast(doneMsg, "ok");
    })) await after();
  }, "btn-danger btn-sm");
}

async function loadDirectory() {
  try {
    const d = (await adm("admin/directory")).json || {};
    return {
      tenants: d.tenants || [],
      apps: d.applications || d.apps || [],
      users: d.users || d.personas || [],
      assignments: d.assignments || d.role_assignments || [],
      supported: true,
    };
  } catch {
    try {
      const j = (await adm("admin/personas")).json;
      const users = Array.isArray(j) ? j : (j?.personas || j?.users || []);
      return { tenants: [], apps: [], users, assignments: [], supported: false };
    } catch {
      return { tenants: [], apps: [], users: [], assignments: [], supported: false };
    }
  }
}

export async function renderEntra(root, ctx) {
  root.replaceChildren();
  const running = ctx.isRunning("azguard");
  root.append(
    viewHead(
      "Entra ID Explorer",
      "Mint & verify RS256 tokens, manage directory entities, rotate signing keys, trigger CAE revocations, and approve device codes on Azguard.",
      [
        pill(running ? "azguard online" : "azguard stopped", running ? "ok" : ""),
        btn("Refresh", () => renderEntra(root, ctx)),
      ],
    ),
  );

  if (!running) {
    root.append(
      emptyState(
        "Azguard is not registered with this host",
        "Start Azguard with AZUNIVERSE_ADMIN_URL set to this host, run azuniverse up --with azguard, or click Discover Local in Fleet.",
        `AZUNIVERSE_ADMIN_URL=${window.location.origin} azguard serve --in-memory`,
      ),
    );
    return;
  }

  await makeTabs(root, [
    ["mint", "Mint & Verify", renderMint],
    ["directory", "Directory", renderDirectory],
    ["keys", "Keys & CAE", renderKeysCae],
    ["device", "Device Codes & OIDC", renderDeviceOidc],
  ]);
}

// ── Tab 1: Mint & Verify ─────────────────────────────────────────────────────

function jwtBlocks(header, claims, claimsTitle = "Decoded Claims") {
  return [
    el("h4", "Decoded Header"),
    el("pre", pretty(header ?? {}), "code-block"),
    el("h4", claimsTitle),
    el("pre", pretty(claims ?? {}), "code-block"),
  ];
}

async function renderMint(host) {
  host.replaceChildren();
  const { split, left, right } = splitView(false);
  host.append(split);
  const dir = await loadDirectory();

  left.append(el("h3", "Mint RS256 Token"));
  const tenantSel = sel([["", "Default / custom tenant"], ...dir.tenants.map((t) => [t.tenant_id, `${t.name || t.tenant_id} (${t.domain || t.tenant_id})`])], dir.tenants[0]?.tenant_id || "");
  const appSel = sel([["", "Custom audience…"], ...dir.apps.map((a) => [a.client_id, `${a.display_name || a.client_id} (${a.client_id})`])], dir.apps[0]?.client_id || "");
  const callerSel = sel([
    ["", "Custom caller / persona…"],
    ...dir.users.map((u) => [`u:${u.oid || u.upn}`, `User: ${u.display_name || u.upn} (${u.upn || u.oid})`]),
    ...dir.apps.map((a) => [`a:${a.client_id}`, `App: ${a.display_name || a.client_id}`]),
  ], "");

  const [tenantIn, audIn, clientIn, oidIn, upnIn, rolesIn, groupsIn, ttlIn] = [
    inp("Tenant ID (optional)", dir.tenants[0]?.tenant_id || ""),
    inp("Audience (GUID or app ID URI)", dir.apps[0]?.client_id || "00000000-0000-0000-0000-000000000001"),
    inp("Client ID (optional)"),
    inp("Subject / OID", dir.users[0]?.oid || "dev-user"),
    inp("UPN (optional)", dir.users[0]?.upn || ""),
    inp("Roles (comma-separated)", "Reader,Writer"),
    inp("Groups (comma-separated)", (dir.users[0]?.groups || []).join(", ")),
    inp("TTL seconds", "3600", "number"),
  ];
  const idtypSel = sel([["user", "idtyp: user"], ["app", "idtyp: app"]], "user");

  const syncAssignments = () => {
    const hit = dir.assignments.find(
      (r) => (r.resource_client_id || r.resource) === audIn.value.trim() && (r.principal_oid || r.principal) === oidIn.value.trim(),
    );
    if (hit?.roles?.length) rolesIn.value = hit.roles.join(", ");
  };

  tenantSel.addEventListener("change", () => { if (tenantSel.value) tenantIn.value = tenantSel.value; });
  appSel.addEventListener("change", () => {
    if (!appSel.value) return;
    audIn.value = appSel.value;
    const app = dir.apps.find((a) => a.client_id === appSel.value);
    if (app?.app_roles?.length) rolesIn.value = app.app_roles.join(", ");
    syncAssignments();
  });
  callerSel.addEventListener("change", () => {
    const v = callerSel.value;
    if (v.startsWith("u:")) {
      const u = dir.users.find((x) => (x.oid || x.upn) === v.slice(2));
      if (!u) return;
      oidIn.value = u.oid || "";
      upnIn.value = u.upn || "";
      idtypSel.value = "user";
      groupsIn.value = (u.groups || []).join(", ");
      if (u.tenant_id) tenantIn.value = u.tenant_id;
      syncAssignments();
    } else if (v.startsWith("a:")) {
      const a = dir.apps.find((x) => x.client_id === v.slice(2));
      if (!a) return;
      clientIn.value = a.client_id || "";
      oidIn.value = a.object_id || a.client_id || "";
      upnIn.value = "";
      idtypSel.value = "app";
      groupsIn.value = "";
      if (a.tenant_id) tenantIn.value = a.tenant_id;
      syncAssignments();
    }
  });

  // Right: Live JWT Verifier
  right.append(el("h3", "Live JWT Verifier"));
  const verifyArea = el("textarea");
  verifyArea.rows = 5;
  verifyArea.placeholder = "Paste any RS256 JWT here to verify signature, clock, and CAE revocation…";
  const verifyOut = el("div");

  async function runVerify() {
    const token = verifyArea.value.trim();
    if (!token) return;
    verifyOut.replaceChildren(el("p", "Verifying…", "muted small"));
    const local = decodeJwt(token);
    try {
      const v = (await adm("admin/tokens/verify", { method: "POST", body: { token } })).json || {};
      const valid = Boolean(v.valid);
      const sigOk = v.signature_valid ?? v.signature_ok ?? valid;
      const clockOk = v.clock_valid ?? v.time_valid ?? (v.expired !== undefined ? !v.expired : (v.not_expired ?? valid));
      const revoked = v.revoked ?? v.cae_revoked ?? (v.not_revoked !== undefined ? !v.not_revoked : false);
      verifyOut.replaceChildren(toolbar(
        pill(valid ? "Valid" : "Invalid", valid ? "ok" : "err"),
        pill(sigOk ? "Signature OK" : "Signature Fail", sigOk ? "ok" : "err"),
        pill(clockOk ? "Clock OK" : "Expired", clockOk ? "ok" : "err"),
        pill(revoked ? "CAE Revoked" : "Not Revoked", revoked ? "err" : "ok"),
      ));
      const detail = v.error || v.reason || (Array.isArray(v.errors) ? v.errors.join("; ") : "");
      if (detail) verifyOut.append(el("p", detail, "muted small"));
      verifyOut.append(...jwtBlocks(v.header ?? local?.header, v.claims ?? v.payload ?? local?.payload));
    } catch (err) {
      verifyOut.replaceChildren(
        el("p", err.status === 404 ? "Server /admin/tokens/verify not exposed by this Azguard build (showing local decode)." : err.message, "muted small"),
        ...jwtBlocks(local?.header, local?.payload),
      );
    }
  }

  right.append(
    verifyArea,
    toolbar(
      btn("Verify JWT", runVerify, "btn-primary btn-sm"),
      btn("Clear", () => { verifyArea.value = ""; verifyOut.replaceChildren(); }, "btn-secondary btn-sm"),
    ),
    verifyOut,
  );

  const tokenBox = el("div");
  const mintBtn = btn("Mint Token", () => tryRun(async () => {
    const body = {
      audience: audIn.value.trim() || "00000000-0000-0000-0000-000000000001",
      oid: oidIn.value.trim() || "dev-user",
      idtyp: idtypSel.value,
      roles: csv(rolesIn.value),
      groups: csv(groupsIn.value),
      ttl_secs: Number(ttlIn.value) || 3600,
    };
    if (tenantIn.value.trim()) body.tenant = tenantIn.value.trim();
    if (clientIn.value.trim()) body.client_id = clientIn.value.trim();
    if (upnIn.value.trim()) body.upn = upnIn.value.trim();

    const res = await adm("admin/tokens/mint", { method: "POST", body });
    const tok = res.json?.access_token || res.json?.token || "";
    const decoded = decodeJwt(tok);
    tokenBox.replaceChildren();
    if (!tok) return tokenBox.append(el("pre", pretty(res.json ?? res.text), "code-block"));
    const effTenant = res.json?.tid || body.tenant;
    const effOid = res.json?.oid || body.oid;
    tokenBox.append(
      toolbar(
        btn("Copy Bearer Token", () => copyText(tok, "JWT"), "btn-secondary btn-sm"),
        btn("Download JWT", () => downloadBytes(ENC.encode(tok), "token.jwt", "text/plain; charset=utf-8"), "btn-secondary btn-sm"),
        btn("Verify JWT", () => { verifyArea.value = tok; runVerify(); }, "btn-secondary btn-sm"),
        btn("Revoke Subject (CAE)", () => tryRun(async () => {
          const revBody = { subject_kind: "oid", subject_id: effOid };
          if (effTenant) revBody.tenant = effTenant;
          await adm("admin/tokens/revoke", { method: "POST", body: revBody });
          toast(`CAE revoked oid ${effOid}`, "ok");
        }), "btn-danger btn-sm"),
      ),
      ...jwtBlocks(decoded?.header, decoded?.payload, "Decoded Claims (in memory only)"),
    );
    toast("Minted RS256 token", "ok");
  }), "btn-primary");

  left.append(
    fieldRow(tenantSel, appSel, callerSel),
    fieldRow(tenantIn, audIn),
    fieldRow(clientIn, oidIn),
    fieldRow(upnIn, idtypSel),
    fieldRow(rolesIn, groupsIn),
    fieldRow(ttlIn, mintBtn),
    tokenBox,
  );
}

// ── Tab 2: Directory (Tenants, Apps, Personas, Assignments) ──────────────────

function dirSection(title, headers, emptyMsg, items, renderItem, formNodes, createLabel, onCreate) {
  const box = el("div", undefined, "panel-box");
  const { wrap, tbody } = makeTable(headers);
  if (!items.length) emptyRow(tbody, headers.length, emptyMsg);
  else for (const item of items) renderItem(tbody, item);
  box.append(
    el("h3", `${title} (${items.length})`),
    wrap,
    toolbar(...formNodes, btn(createLabel, () => tryRun(onCreate), "btn-primary btn-sm")),
  );
  return box;
}

async function renderDirectory(host) {
  host.replaceChildren(el("p", "Loading directory…", "muted small"));
  const dir = await loadDirectory();
  host.replaceChildren();
  if (!dir.supported) {
    host.append(el("p", "GET /admin/directory is not exposed on this Azguard build; directory mutations require ADR-0004.", "muted small"));
  }

  const tOpts = [["", "default tenant"], ...dir.tenants.map((t) => [t.tenant_id, t.name || t.tenant_id])];
  const mkTen = () => sel(tOpts, dir.tenants[0]?.tenant_id || "");
  const reload = () => renderDirectory(host);

  // 1. Tenants
  const [tName, tDom, tId, tTtl] = [inp("name (e.g. fabrikam)"), inp("domain (e.g. fabrikam.local)"), inp("tenant_id (optional)"), inp("TTL", "3600", "number")];
  const tBox = dirSection(
    "Tenants",
    ["Tenant ID", "Name", "Domain", "TTL"],
    "No tenants listed.",
    dir.tenants,
    (tb, t) => addRow(tb, [t.tenant_id, [t.name || "--", "small"], t.domain, `${t.access_token_ttl_secs ?? "--"}s`]),
    [tName, tDom, tId, tTtl],
    "Create Tenant",
    async () => {
      const body = { name: tName.value.trim(), domain: tDom.value.trim(), access_token_ttl_secs: Number(tTtl.value) || 3600 };
      if (!body.name || !body.domain) return toast("Name and domain are required", "err");
      if (tId.value.trim()) body.tenant_id = tId.value.trim();
      await adm("admin/tenants", { method: "POST", body });
      toast(`Created tenant "${body.name}"`, "ok");
      await reload();
    },
  );

  // 2. Applications
  const [aTen, aName, aCid, aSec, aRoles] = [mkTen(), inp("display_name"), inp("client_id (optional)"), inp("client_secret (optional)", "", "password"), inp("app_roles (csv)")];
  const aBox = dirSection(
    "Applications",
    ["Display Name", "Client ID", "Roles", "Secret", ""],
    "No applications listed.",
    dir.apps,
    (tb, a) => addRow(tb, [
      [a.display_name || "--", "small"],
      a.client_id,
      (a.app_roles || a.roles || []).join(", ") || "--",
      pill(a.has_client_secret ? "secret" : "public", a.has_client_secret ? "ok" : ""),
      admDel("Delete", `Delete application "${a.display_name || a.client_id}"?`, `admin/apps/${enc(a.client_id)}${a.tenant_id ? `?tenant=${enc(a.tenant_id)}` : ""}`, `Deleted app "${a.client_id}"`, reload),
    ]),
    [aTen, aName, aCid, aSec, aRoles],
    "Create App",
    async () => {
      const body = { display_name: aName.value.trim(), app_roles: csv(aRoles.value) };
      if (!body.display_name) return toast("display_name is required", "err");
      if (aTen.value) body.tenant = aTen.value;
      if (aCid.value.trim()) body.client_id = aCid.value.trim();
      if (aSec.value) body.client_secret = aSec.value;
      await adm("admin/apps", { method: "POST", body });
      toast(`Created app "${body.display_name}"`, "ok");
      await reload();
    },
  );

  // 3. Users / Personas
  const [uTen, uName, uUpn, uOid, uGrps] = [mkTen(), inp("display_name"), inp("upn (alice@contoso.local)"), inp("oid (optional)"), inp("groups (csv)")];
  const uBox = dirSection(
    "Users / Personas",
    ["Display Name", "UPN", "OID", "Groups", ""],
    "No users / personas listed.",
    dir.users,
    (tb, u) => addRow(tb, [
      [u.display_name || "--", "small"],
      u.upn,
      u.oid,
      (u.groups || []).join(", ") || "--",
      admDel("Delete", `Delete user "${u.upn || u.oid}"?`, `admin/users/${enc(u.oid)}${u.tenant_id ? `?tenant=${enc(u.tenant_id)}` : ""}`, `Deleted user "${u.upn || u.oid}"`, reload),
    ]),
    [uTen, uName, uUpn, uOid, uGrps],
    "Create User",
    async () => {
      const body = { display_name: uName.value.trim(), upn: uUpn.value.trim(), groups: csv(uGrps.value) };
      if (!body.display_name || !body.upn) return toast("display_name and upn are required", "err");
      if (uTen.value) body.tenant = uTen.value;
      if (uOid.value.trim()) body.oid = uOid.value.trim();
      await adm("admin/users", { method: "POST", body });
      toast(`Created user "${body.upn}"`, "ok");
      await reload();
    },
  );

  // 4. Role Assignments
  const [rTen, rRes, rPrin, rRoles, rScopes] = [mkTen(), inp("resource client_id"), inp("principal oid"), inp("roles (csv)"), inp("scopes (csv)")];
  const rBox = dirSection(
    "Role Assignments",
    ["Resource", "Principal", "Roles", "Scopes", ""],
    "No role assignments listed.",
    dir.assignments,
    (tb, r) => {
      const resId = r.resource_client_id || r.resource || "";
      const prinId = r.principal_oid || r.principal || "";
      addRow(tb, [
        resId,
        prinId,
        (r.roles || []).join(", ") || "--",
        (r.scopes || []).join(", ") || "--",
        admDel("Delete", `Delete assignment ${prinId} -> ${resId}?`, `admin/assignments?${new URLSearchParams({ tenant: r.tenant_id || "", resource: resId, principal: prinId })}`, "Deleted role assignment", reload),
      ]);
    },
    [rTen, rRes, rPrin, rRoles, rScopes],
    "Create Assignment",
    async () => {
      const body = { resource: rRes.value.trim(), principal: rPrin.value.trim(), roles: csv(rRoles.value), scopes: csv(rScopes.value) };
      if (!body.resource || !body.principal) return toast("resource and principal are required", "err");
      if (rTen.value) body.tenant = rTen.value;
      await adm("admin/assignments", { method: "POST", body });
      toast("Saved role assignment", "ok");
      await reload();
    },
  );

  host.append(tBox, aBox, uBox, rBox);
}

// ── Tab 3: Keys & CAE ────────────────────────────────────────────────────────

async function renderKeysCae(host) {
  host.replaceChildren();
  const { split, left, right } = splitView(false);
  host.append(split);

  const kWrapHost = el("div");
  const kHead = el("div", undefined, "card-head");
  kHead.append(
    el("h3", "Signing Keys"),
    btn("Rotate Signing Key", () => tryRun(async () => {
      await adm("admin/keys/rotate", { method: "POST", body: {} });
      toast("Rotated active RS256 signing key", "ok");
      await loadKeys();
    }), "btn-primary btn-sm"),
  );
  left.append(kHead, kWrapHost);

  async function loadKeys() {
    kWrapHost.replaceChildren(el("p", "Loading keys…", "muted small"));
    try {
      const j = (await adm("admin/keys")).json;
      const list = Array.isArray(j) ? j : (j?.keys || []);
      const { wrap, tbody } = makeTable(["KID", "x5t", "State", ""]);
      if (!list.length) emptyRow(tbody, 4, "No signing keys returned.");
      for (const k of list) {
        const state = String(k.state || "verify_only").toLowerCase();
        const isActive = state === "active";
        addRow(tbody, [
          k.kid,
          k.x5t,
          pill(state, isActive ? "ok" : "warn"),
          isActive ? ["", ""] : admDel("Retire / Delete", `Retire signing key "${k.kid}"?`, `admin/keys/${enc(k.kid)}`, `Retired key "${k.kid}"`, loadKeys),
        ]);
      }
      kWrapHost.replaceChildren(wrap);
    } catch (err) {
      kWrapHost.replaceChildren(el("p", err.message, "muted small"));
    }
  }

  right.append(el("h3", "CAE Revocations"));
  const kindSel = sel(["oid", "appid", "uti"], "oid");
  const [subjIn, reasonIn] = [inp("subject_id (OID, appid, or uti)"), inp("reason (optional)")];
  const revHost = el("div");

  async function loadRevocations() {
    revHost.replaceChildren(el("p", "Loading revocations…", "muted small"));
    try {
      const j = (await adm("admin/tokens/revocations")).json;
      const list = Array.isArray(j) ? j : (j?.revocations || []);
      const { wrap, tbody } = makeTable(["Kind", "Subject ID", "Not Before", "Reason"]);
      if (!list.length) emptyRow(tbody, 4, "No active CAE revocations.");
      for (const r of list) addRow(tbody, [r.subject_kind, r.subject_id, fmtUnix(r.not_before_secs), [r.reason || "--", "small muted"]]);
      revHost.replaceChildren(wrap);
    } catch (err) {
      revHost.replaceChildren(el("p", err.message, "muted small"));
    }
  }

  right.append(
    toolbar(
      kindSel,
      subjIn,
      reasonIn,
      btn("Revoke Subject", () => tryRun(async () => {
        const sid = subjIn.value.trim();
        if (!sid) return toast("subject_id is required", "err");
        const body = { subject_kind: kindSel.value, subject_id: sid };
        if (reasonIn.value.trim()) body.reason = reasonIn.value.trim();
        await adm("admin/tokens/revoke", { method: "POST", body });
        subjIn.value = "";
        reasonIn.value = "";
        toast(`Revoked ${body.subject_kind} ${sid}`, "ok");
        await loadRevocations();
      }), "btn-danger btn-sm"),
    ),
    revHost,
  );

  await Promise.all([loadKeys(), loadRevocations()]);
}

// ── Tab 4: Device Codes & OIDC ───────────────────────────────────────────────

async function renderDeviceOidc(host) {
  host.replaceChildren();
  const { split, left, right } = splitView(false);
  host.append(split);
  const dir = await loadDirectory();

  const pOpts = dir.users.map((u) => [u.upn || u.oid, `${u.display_name || u.upn} (${u.upn || u.oid})`]);
  const personaSel = sel(pOpts.length ? pOpts : [["", "No personas listed"]]);
  const manualUserIn = inp("Override user (UPN/OID, optional)");
  const devHost = el("div");

  async function loadPending() {
    devHost.replaceChildren(el("p", "Loading pending device codes…", "muted small"));
    try {
      const j = (await adm("admin/device/pending")).json;
      const items = Array.isArray(j) ? j : (j?.pending || j?.device_codes || []);
      const { wrap, tbody } = makeTable(["User Code", "Client ID", "Scope", ""]);
      if (!items.length) emptyRow(tbody, 4, "No pending device codes.");
      for (const item of items) {
        addRow(tbody, [
          item.user_code,
          item.client_id,
          item.scope,
          [
            btn("Approve", () => tryRun(async () => {
              const user = manualUserIn.value.trim() || personaSel.value;
              if (!user) return toast("Select or enter a persona to approve", "err");
              const body = { user_code: item.user_code, user };
              if (item.tenant_id) body.tenant = item.tenant_id;
              await adm("admin/device/approve", { method: "POST", body });
              toast(`Approved device code ${item.user_code}`, "ok");
              await loadPending();
            }), "btn-primary btn-sm"),
            document.createTextNode(" "),
            btn("Deny", () => tryRun(async () => {
              await adm("admin/device/deny", { method: "POST", body: { user_code: item.user_code } });
              toast(`Denied device code ${item.user_code}`, "ok");
              await loadPending();
            }), "btn-danger btn-sm"),
          ],
        ]);
      }
      devHost.replaceChildren(wrap);
    } catch (err) {
      devHost.replaceChildren(el("p", err.message, "muted small"));
    }
  }

  const dHead = el("div", undefined, "card-head");
  dHead.append(el("h3", "Pending Device Codes"), btn("Refresh", loadPending, "btn-secondary btn-sm"));
  left.append(dHead, toolbar(personaSel, manualUserIn), devHost);

  const metaOut = el("div");
  const jwksHost = el("div");
  right.append(el("h3", "OIDC Discovery & JWKS"), metaOut, el("h4", "Active JWKS"), jwksHost);

  async function loadOidc() {
    metaOut.replaceChildren();
    jwksHost.replaceChildren(el("p", "Loading JWKS…", "muted small"));
    try {
      let tenant = dir.tenants[0]?.tenant_id || "common";
      try {
        const st = (await adm("status")).json;
        tenant = st?.tenant_id || st?.default_tenant || tenant;
      } catch {
        // Fallback to directory/common.
      }
      const o = (await oidc(`${enc(tenant)}/v2.0/.well-known/openid-configuration`)).json || {};
      metaOut.append(
        kvList([
          ["Tenant", tenant],
          ["Issuer", o.issuer || "--"],
          ["UserInfo Endpoint", o.userinfo_endpoint || "--"],
          ["JWKS URI", o.jwks_uri || "--"],
          ["Supported Algs", (o.id_token_signing_alg_values_supported || ["RS256"]).join(", ")],
        ]),
      );
      const keys = (await oidc(`${enc(tenant)}/discovery/v2.0/keys`)).json?.keys || [];
      const { wrap, tbody } = makeTable(["KID", "kty", "alg", "use", "x5t"]);
      if (!keys.length) emptyRow(tbody, 5, "No keys published in JWKS.");
      for (const k of keys) addRow(tbody, [k.kid, k.kty, k.alg, k.use, k.x5t]);
      jwksHost.replaceChildren(wrap);
    } catch (err) {
      metaOut.append(el("p", err.message, "muted small"));
      jwksHost.replaceChildren();
    }
  }

  await Promise.all([loadPending(), loadOidc()]);
}

