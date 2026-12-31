# ADR-0027: Share one directory through Microsoft Graph

- **Status:** Accepted

## Context

In Azure, Entra ID, Microsoft Graph, Azure Resource Manager and Key Vault read one
directory, so every service agrees on who a caller is and which groups they belong
to. In the Azuniverse family, Azguard holds tenants, users, applications and
groups, while a product such as Azcipher only validates the tokens Azguard signs.
Azcipher grants access from token `roles` and `[[rbac]]` entries that name the
caller's own object ID. It cannot grant access to a group, because it has no view of
Azguard's memberships. Two products can therefore disagree about the caller.

The [specification](../specs/azuniverse.md) requires that products run alone,
never depend on each other's implementation, and integrate only over real Azure
protocols. A shared database, a shared crate holding directory data, or an
Azuniverse-specific API would each break that rule.

## Decision and scope

Azguard owns the directory. A product that opts in resolves callers through the
Microsoft Graph v1.0 calls Azguard serves with `--graph-shim`, exactly as an Azure
service calls Graph. This record is the contract between them.

**Configuration.** The consumer takes the directory's base URL (HTTPS unless it
is loopback, as for `--jwks-url`) and the client ID of an app registered in each
tenant it serves. The client secret comes from the environment, never a flag.
Directory resolution is off by default; without it, behaviour is unchanged.

**Calls a consumer may make.** Nothing else is part of the contract.

| Call | Use |
| --- | --- |
| `POST {base}/{tid}/oauth2/v2.0/token` with `grant_type=client_credentials` and `scope=https://graph.microsoft.com/.default` | App token in the caller's tenant |
| `GET /v1.0/directoryObjects/{id}` | Does the object exist in the tenant, and what type is it? |
| `POST /v1.0/directoryObjects/{id}/checkMemberGroups` with `{"groupIds": [...]}`, at most 20 IDs | Which of these groups is the caller in? |
| `POST /v1.0/directoryObjects/{id}/getMemberGroups` with `{"securityEnabledOnly": bool}` | Every group the caller is in |
| `POST /v1.0/users/{id}/checkMemberGroups` and `/getMemberGroups` | The same, for a user by object ID or user principal name |

Answers use Graph's shapes: an `@odata.context` and a `value` array of group
object IDs, and Graph's error object (`Request_ResourceNotFound` with `404`,
`Request_BadRequest` with `400`, `InvalidAuthenticationToken` with `401`).

**Tenant agreement.** The caller's token `tid` names the tenant to ask. The
consumer acquires its app token in that tenant, and the directory answers only
for objects in the tenant of the token it receives. A token endpoint that doesn't
hold the tenant refuses with `400`; a Graph call bearing a token whose tenant the
directory doesn't hold gets `401`. A caller can never be resolved in a tenant
other than its own.

**Failure means deny.** A consumer allows only when the directory answers `200`
with a well-formed body that grants access. Every other outcome denies with a
named reason, and is never treated as allow:

| Reason | Cause |
| --- | --- |
| `DirectoryTenantUnknown` | The token has no `tid`, or the directory refused the tenant (`400`/`401` from the token endpoint, `401` from Graph) |
| `DirectoryCallerUnknown` | The token has no object ID, the ID isn't a single path segment, or Graph answered `404` |
| `DirectoryUnavailable` | Connection failure, timeout, `5xx`, `429`, any other status, or an oversized or malformed body |

Each call is bounded by a connect timeout, a total timeout and a response size
cap. Consumers don't cache memberships, so a change in Azguard takes effect on the
next decision.

**Where the client lives.** The Graph client stays in the consumer product, not
in `azuniverse-identity`. Azcipher is its only consumer; membership is Entra
product semantics, not a platform concern; and `azuniverse-http`'s bounded
helper is GET-only. A second consumer should move the shared part into the
platform then, following [ADR-0002](0002-extract-service-independent-platform.md).

## Alternatives and consequences

- **A shared directory crate or database.** Rejected: products would depend on
  each other's data and could no longer run alone.
- **Group claims in tokens only.** Azguard already emits `groups` up to the
  overage threshold, but a consumer would then trust whatever the token says at
  issue time and couldn't resolve overage. Graph is how Azure services resolve
  overage, so the contract uses it.
- **Fail open when the directory is down.** Rejected: a test double must not grant
  access the real service would refuse.
- **Cost.** Each decision that needs group resolution makes two HTTP calls. This
  only happens when direct roles don't already allow the action, and only with the
  setting on.

## Verification criteria

- Azcipher's `tests/shared_directory.py` runs against both product binaries. The
  same Azguard-issued Key Vault token is denied, allowed and denied again as group
  membership changes in Azguard. Azcipher verifies the token with Azguard's JWKS.
- Azguard's `graph_directory` HTTP tests show that each call in the table answers
  for a user, service principal and group in the token's tenant, returns `404`
  for an unknown object or an object in another tenant, returns `400` for more
  than 20 group IDs or a malformed body, and returns `401` for a token whose
  tenant it doesn't hold.
- Azcipher's `cli` tests drive `azcipher serve --directory-url` against a stub
  directory that answers like Azguard. A group assignment allows a member;
  an unknown caller, unknown tenant, missing `tid` and unreachable directory each
  deny with `403 ForbiddenByRbac` and the named `DecisionReason`.
- With the setting off, Azcipher's existing RBAC tests pass unchanged.

The Azguard `graph_directory` tests also show the calls aren't served without
`--graph-shim`. Evidence for every criterion is under Acceptance.

## Acceptance

Accepted on 2026-12-31 as the contract between Azguard and its consumers. Every
criterion is met:

- **Azguard:** [monk-eee/azguard#44](https://github.com/monk-eee/azguard/pull/44).
- **Azcipher:** [monk-eee/azcipher#74](https://github.com/monk-eee/azcipher/pull/74), merged as
  `dc050f8`. Its `cli` directory tests and the unchanged RBAC tests passed.
- **Two binaries:** the "Shared directory (Azguard)" job of
  [run 52883548302](https://github.com/monk-eee/azcipher/actions/runs/52883548302) built
  Azguard `main` with #44 and Azcipher from #74. It then ran `tests/shared_directory.py`,
  which passed against both binaries.

Neither side is released yet. Azcipher ships it in 0.3.0, as Azcipher
[ADR-0014](https://github.com/monk-eee/azcipher/blob/main/docs/adr.d/0014-resolve-groups-through-the-shared-directory.md),
and Azguard in its Azuniverse 0.4.0 release.

## Rollout and rollback

No platform crate changes, so no Azuniverse release is needed. Azguard adds the
Graph calls and tenant agreement under `--graph-shim`; Azcipher adds the opt-in
flags. Either product ships independently. To roll back, consumers stop passing
`--directory-url`; Azguard's added routes stay harmless without callers.
