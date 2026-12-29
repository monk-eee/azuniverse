# ADR-0029: Report every change when a seed is imported from outside the machine

- **Status:** Accepted

## Context

[ADR-0005](0005-seed-crate.md) gave the family a seed loader for files a
person writes for this machine. People also want to start from data that
came from Azure: an exported app registration, a resource listing, settings
copied from a real deployment. That data carries real tenant IDs, real
public-cloud URLs and sometimes secrets.

Today a product either refuses such a document, because its schema uses
`#[serde(deny_unknown_fields)]`, or it accepts unknown fields silently. Real
URLs then point a local client at Azure, and a secret copied into a seed file
lives on in the product's database. Azuifer, Azcipher and Azguard each load
seeds through `load_seed_file` and `parse_seed_str`; none rewrites URLs or
maps foreign identifiers.

Azure Double, under the MIT license, resolves the same conflict between
fidelity and staying on the machine: an import keeps every modelled field,
rewrites each real-cloud URL to its local equivalent, refuses secret values,
reports every rewrite and dropped field, and maps each foreign GUID to a
local GUID that stays the same on every later import, with a view to list
and purge the mappings. This record takes that idea, not its code.

## Decision and scope

`azuniverse-seed` gains an import path beside the existing loader. Existing
functions, types and seed files behave as before.

- **Declaration.** A product builds an `ImportDeclaration` of field patterns:
  `.modelled(..)`, `.secret(..)` and `.foreign_id(..)`. A pattern is a
  `.`-separated key path, with `*` for any key and `[]` for any array
  element, such as `apps[].tenant`. Declaring a table declares everything
  beneath it. The platform knows paths only, never what a field means.
  A declaration holds at most `MAX_DECLARED_FIELDS` (1,024) patterns.
- **Import.** `import_seed_str` and `import_seed_file` parse the TOML into a
  document tree, change it as below, and then deserialize what is left into
  the product's schema. They return `Imported { seed, report }`. The
  product applies `seed` with the unchanged `apply_all` and returns the
  `ImportReport` alongside its `ApplyReport`.
- **Report.** `ImportReport` lists, in document order, at most
  `MAX_REPORT_ENTRIES` (4,096) entries and counts the rest:
  - `Dropped(path, reason)` for an undeclared field, or a scalar where fields
    are declared beneath it
  - `Rewritten(path, from, to)` for a URL, with the public-cloud host and the
    loopback origin, or for a foreign GUID, with the local GUID and whether
    it was new
  - `Refused(path, reason)` for a declared secret, a public-cloud URL without
    a local rewrite, a public-cloud URL with user information, a URL with a
    credential parameter, or an unmapped GUID the declaration refuses
  - `Unmapped(path, position)` for a GUID-shaped substring that is kept but
    is not a known foreign identifier.

  Paths use source-document array positions. No entry holds a refused value,
  a source GUID, a parameter value or the rest of a rewritten URL, such as
  its query string. The crate logs nothing; products log the report.
- **Credentials in URLs and connection strings.** A modelled string is split
  into tokens at white space and quotes, whether or not it is rewritten. A
  token that holds `?`, `#`, `&` or `;`, as written or after each of up to
  eight rounds of percent-decoding, is split there into parameters, so a URL
  query or fragment, a bare SAS such as `sv=..&sig=..` and a connection
  string are all checked, and an encoded `?`, `&` or `=` is caught too. Each
  parameter name is trimmed and compared case-insensitively. A name in the
  platform's credential list or declared with `.secret_parameter(..)`
  refuses the field when its value is not empty. The report names the
  parameter, never its value.
  - The platform list is `CREDENTIAL_NAMES` in `azuniverse-discovery`, the
    family's only list of credential names. It holds names that are
    credentials anywhere, such as `sig`, `signature`, `token`,
    `access_token`, `id_token`, `refresh_token`, `client_secret`, `password`,
    `pwd`, `key`, `api-key`, `apikey`, `ocp-apim-subscription-key`,
    `authorization`, and the connection-string names `AccountKey`,
    `SharedAccessKey` and `SharedAccessSignature`.
    `CREDENTIAL_QUERY_PARAMETERS` adds `code`, an OAuth authorization code
    in a query, which is ordinary data as the `code` of an error response.
  - The whole field is refused rather than the parameter stripped, so the
    seed never holds a URL that looks usable but no longer authenticates. A
    token still changing after eight rounds is refused as over-encoded.
    Other parameters, such as `api-version` or `AccountName`, pass. A lone
    `name=value` with no separator is not a parameter list; a product
    declares such a field a secret.
- **GUIDs inside strings.** Every modelled string, not only foreign-ID fields,
  is searched for hyphenated GUIDs in any case, braced or not, that are not
  part of a longer word. A GUID is known when the map holds it or a declared
  foreign-ID field in the same document holds it as its whole value. A known
  GUID is replaced with the same local GUID as the standalone field and
  reported as `Rewritten` with the path only. A GUID that is already a local
  GUID stays. For any other GUID, `.unmapped_guids(pattern, UnmappedGuids)`
  chooses `Refuse` or `Report`; the last matching pattern wins. Without one,
  foreign-ID fields refuse and other fields report. A refused field leaves
  the map unchanged. So `/subscriptions/<g>/resourceGroups/rg`,
  `https://login.microsoftonline.com/<t>/v2.0` and `api://<a>/.default` carry
  the same local GUIDs as the fields that declare `<g>`, `<t>` and `<a>`.
- **URLs.** `PUBLIC_CLOUD_HOSTS` is the single table of Azure public-cloud
  host names. It lives in `azuniverse-discovery`, and `azuniverse-seed`
  re-exports it. A product maps an entry to a loopback origin with
  `UrlRewrite::new(host, origin)`, optionally moving the subdomain, such as an
  account name, into the first path segment. Every `http` and `https` URL in
  a modelled string is checked, including URLs inside connection strings.
  The longest matching host wins. An origin that is not loopback, and a host
  that is not in the table, are refused when the declaration is built.
  - The table covers the public cloud, Azure Government, Azure operated by
    21Vianet, and Azure Germany. Azure Germany closed in 2021, but exported
    data can still name its hosts, and an import must not keep them.
  - After URLs are checked, a string that still names a host in the table
    anywhere, such as `sb://ns.servicebus.windows.net`,
    `EndpointSuffix=core.windows.net`, a bare `acct.vault.azure.net` or a
    percent-encoded URL, is refused as `CloudHost` with that host. The check
    decodes up to eight layers, including an encoded host name. Only whole
    `http` and `https` URLs are rewritten, because only for them is the
    loopback equivalent known. The refusal comes before any GUID mapping, so
    a refused field leaves the map unchanged.
- **Foreign GUIDs.** `IdMap` maps a source GUID to a local version 4 GUID.
  The first import to see a source generates one from an injected
  `IdSource`; later imports reuse it. `SeededIds` is a deterministic source
  from a 64-bit seed, which products seed at their startup seam. A value that
  is already a local GUID from the map, or is not a GUID, stays unchanged.
  `list`, `get`, `purge` and `purge_all` are the mapping view.
  - `IdMap::load(path, limit)` reads a bounded file and refuses one that is
    too large, malformed, maps two sources to one local GUID, or uses a
    source GUID as a local GUID. Generated local GUIDs also exclude every
    source GUID declared in the current document. A missing
    file is an empty map. The default limit is `DEFAULT_MAX_ID_MAPPINGS`
    (65,536); a full map refuses new sources instead of evicting old ones,
    which would break consistency. The capacity error names the commands
    that free space, with the map's data directory:
    `azuniverse --location "<dir>" id-map purge <source-guid>` and
    `azuniverse --location "<dir>" id-map purge --all`.
  - A product keeps its map at `id_map_path(dir)`, the file `id-map.toml` in
    its data directory, so one command reaches every map.
  - Each read-change-write of a map file holds `IdMapLock`, an exclusive
    operating-system lock on `id-map.lock` beside the map, which the CLI, the
    admin routes and an importing product all take. It excludes other
    processes as well as other threads, so a purge can't race an import and
    lose either change. A missing directory needs no lock and creates none.
  - `IdMap::save` writes with `azuniverse_runtime::write_private_file`, so the
    file is private to the user as [ADR-0021](0021-keep-keys-and-databases-private.md)
    requires. `Debug` shows only the count.
- **Mapping view in the host.** `azuniverse id-map list [--json]`,
  `azuniverse id-map purge <source> [--json]` and
  `azuniverse id-map purge --all [--json]` read the map in `--location`. The
  default output is one `source -> local` line per mapping and a count;
  `--json` prints one object: `{path, limit, count, full, mappings}` for
  `list`, `{purged, remaining}` for `purge`. Purging an unknown source exits
  with a failure; `--in-memory` is refused, because it keeps no map. The
  admin API serves the same code: `GET /id-map`, `DELETE /id-map` and
  `DELETE /id-map/{source}`, with the same JSON and `404` for an unknown
  source. The host imports no seeds
  itself, so these routes manage the map in its own data directory; the CLI
  reaches a product's map through that product's data directory.
  - The routes follow the admin API's rules from
    [ADR-0017](0017-check-host-and-origin-on-admin-listeners.md) and
    [ADR-0018](0018-give-the-admin-listener-its-own-address.md): host and
    origin checks, and the `x-azuniverse-ui` header on `DELETE`. They also
    return `403` when the admin listener is not on a loopback address.
  - Listing shows source and local GUIDs. They are identifiers, not
    credentials: a tenant or object ID grants nothing on its own. These
    routes join the existing admin router and inherit its access policy,
    including the admin bearer token that
    [ADR-0031](0031-authenticate-the-admin-api.md) requires on every admin
    route except the probes. They do not add
    a separate authentication mechanism. Loopback alone does not isolate
    other local users; the [security policy](../../SECURITY.md) governs who
    may reach the listener. Secrets never enter the map, because a secret
    field is refused before any mapping, and the additional loopback-only
    rule keeps the listing off a network listener.
- **One host table.** The table moves to `azuniverse-discovery`, the lowest
  existing crate that fits: it is in the first publishing stage, depends
  only on `http` and `serde`, and already holds the family's network
  constants. `azuniverse-trace` was the other candidate, but it would bring
  OpenTelemetry into the test kit. No new crate is needed.
  - `match_public_cloud_host` and `find_public_cloud_host` are the only
    matchers for the table: the first matches one host name, the second
    finds a whole host name inside any text. The seed crate and the test kit
    both use them.
  - The test kit's sanitizer, which redacts real Azure host names and
    credentials from captured output, now keeps no host or credential list of
    its own. It reads `PUBLIC_CLOUD_HOSTS` through `find_public_cloud_host`,
    matching a bare host as well as its subdomains in any text, and redacts
    a value under any name in `CREDENTIAL_NAMES`, or `code` as a query
    parameter. It keeps only its own identifier names, such as `objectId`
    and `AccountName`, which the seed import maps or keeps rather than
    refuses. The two lists differed. Fourteen hosts only the
    sanitizer had are merged in: `core.usgovcloudapi.net`,
    `core.chinacloudapi.cn`, `core.cloudapi.de`, `storage.azure.net`,
    `storage.usgovcloudapi.net`, `storage.chinacloudapi.cn`,
    `vault.usgovcloudapi.net`, `vault.azure.cn`, `azurecr.us`, `azurecr.cn`,
    `servicebus.usgovcloudapi.net`, `servicebus.chinacloudapi.cn`,
    `documents.azure.us` and `documents.azure.cn`. Eleven hosts only the seed
    had now reach the sanitizer: `storage.azure.com`,
    `login.microsoftonline.com`, `sts.windows.net`, `management.azure.com`,
    `graph.microsoft.com`, and the six storage service hosts under
    `core.windows.net` (`blob`, `dfs`, `file`, `queue`, `table`, `web`),
    which the sanitizer already caught through `core.windows.net`.
  - `azuniverse-testkit` moves from publishing stage 1 to stage 2, after
    `azuniverse-discovery`. `azuniverse-seed` moves from stage 1 to stage 3,
    after the runtime. The host depends on `azuniverse-seed`.
- `SeedError` gains a `Schema` variant for a cleaned document that doesn't fit
  the schema. It carries no parser message, which could quote a value.

Out of scope: the product declarations themselves. Each product adopts the
import through its own ADR.

## Alternatives and consequences

- **Map every GUID-shaped string.** Simpler for products, but it would remap
  public constants such as well-known client and role IDs, which clients send
  unchanged. Rejected: only GUIDs that a declared foreign-ID field or the map
  makes known are mapped; every other GUID inside a string is reported or
  refused, never silently kept.
- **Derive the local GUID by hashing the source.** Deterministic without a
  file, but anyone with the source could compute it, and purging could not
  give a new one. Rejected for a persisted map.
- **Evict old mappings when full.** Keeps imports working, but a later import
  of the same tenant would land elsewhere. Rejected.
- **Leave unmapped public-cloud URLs in place.** A local client would then
  call Azure. Rejected: the value is refused and reported.
- **Use `uuid` and `rand`.** Both are already in the lockfile, but the
  generator only needs 16 bytes, and a global generator would break
  determinism. A 20-line `SplitMix64` and formatter avoid both.
- **Keep the seed crate free of `azuniverse-runtime`.** Writing a private file
  correctly on Windows is the runtime's job; a second implementation would
  diverge. `azuniverse-seed` now depends on `azuniverse-runtime` without
  default features, as the store, TLS and identity crates do. The publishing
  order puts the runtime before the seed crate.
- **Check only the query of a rewritten URL.** Less work, but a SAS URL to a
  host without a rewrite, or a token in a fragment, would reach the seed.
  Rejected: every URL's query and fragment are checked.
- **A new crate for the host table.** Rejected: `azuniverse-discovery`
  already fits, and a crate for one constant adds a publishing step.
- **Strip a credential parameter and keep the rest of the URL.** The seed
  would hold a SAS URL that no longer authenticates and looks as if it
  should. Rejected: the field is refused and the report names the parameter.
- **Rewrite cloud hosts outside `http` and `https` URLs.** A connection
  string's `EndpointSuffix` or an `sb://` endpoint has no one loopback
  equivalent; guessing one would point a client at a port nothing serves.
  Rejected: such a field is refused and reported.
- **Leave out retired or sovereign clouds.** Smaller table, but exported data
  from those clouds would keep real hosts. Rejected: Azure Government, Azure
  operated by 21Vianet and Azure Germany are in the table.
- **Lock the map inside the host process only.** Simpler, but the CLI and a
  product run as other processes and could still lose a change. Rejected: a
  file lock beside the map covers every process.
- **Give the mapping routes their own authentication scheme.** Rejected:
  use the existing admin router's access policy, with an additional
  loopback-only restriction, rather than a parallel security mechanism.

Products that adopt the import declare fields they did not have to name
before, and must keep the declaration in step with their schema; an
undeclared field is dropped and reported, not silently kept. A seed with a
SAS URL or a token in a query now loses that field, and a seed with GUIDs
inside strings gets `Unmapped` entries or refusals until the product
declares those IDs. The test kit's sanitizer redacts more hosts than before,
including bare host names and sovereign-cloud hosts, and more credential
names, such as `api-key` and a query `code`, so a captured output that showed
one now shows the redaction. A seed string that names a cloud host outside a
rewritable URL loses that field.

## Verification criteria

- The four Cargo gates pass in [repository CI](../../.github/workflows/ci.yml)
  on Linux and Windows, and nightly on macOS.
- Tests in `crates/azuniverse-seed/src/import_tests.rs` show:
  - undeclared fields, including quoted keys, are dropped and reported, and a
    `deny_unknown_fields` schema then parses; a scalar where fields are
    declared is reported as the wrong shape
  - a declared secret is absent from the seed, reported as refused, and
    absent from the report's `Display` and `Debug` output and from the saved
    ID map; the source GUID is absent from the report too
  - public-cloud URLs in strings, arrays and connection strings are rewritten
    to the mapped loopback origin, with and without the subdomain in the path,
    case-insensitively; each rewrite is reported without the query; other
    hosts are untouched
  - a public-cloud URL without a rewrite, or with user information, is refused;
    an Azure Government URL is rewritten like a public one, and an unmapped
    Azure operated by 21Vianet URL is refused
  - a cloud host in an `sb://` or `amqps://` endpoint, an `EndpointSuffix`,
    a bare host or a percent-encoded URL, including an encoded host name,
    is refused as `CloudHost`, and the
    map stays empty; `core.windows.net.example` is kept
  - a second `IdMapLock` waits until the first is dropped, and a missing
    directory gets no lock file, while a non-directory location fails
  - non-loopback origins, unknown hosts, invalid patterns and duplicate
    rewrites are refused when the declaration is built
  - the same source GUID, in any case, maps to the same local version 4 GUID
    within one import, across two imports, and after saving and loading the
    map again; a local GUID imported again stays unchanged; a non-GUID stays
    unchanged
  - purge removes a mapping, also from the saved file, and the next import
    generates a different GUID; `purge_all` empties the map
  - a generated local GUID never aliases another declared source GUID;
    a full map, a malformed file, a file mapping two sources to one GUID,
    a file using source GUIDs as local GUIDs, and
    a file over its size bound are refused; the full-map error names both
    purge commands with the data directory
  - the report keeps at most 4,096 entries and counts the rest
  - on Unix, the saved map grants nothing to group or others
  - a SAS URL with `sig=` is refused, rewritten or not, and the value appears
    nowhere in the report's entries, `Debug` or `Display` output; `%73ig`,
    an encoded `?`, a credential in the fragment and a declared parameter are
    caught too; every listed parameter is caught in upper case and once or
    twice percent-encoded, in the query and the fragment, and `AccountKey`,
    `SharedAccessKey`, `SharedAccessSignature` and a bare `sig` are caught in
    connection strings and parameter lists (`scan.rs`); a
    URL with only `api-version` passes and is rewritten
  - GUIDs inside `/subscriptions/<g>/resourceGroups/rg`,
    `https://login.microsoftonline.com/<t>/v2.0` and `api://<a>/.default`,
    braced or in any case, map to the same local GUIDs as the standalone
    fields, the same across two imports and after reloading the map; an
    unknown GUID inside a string is reported by default, refused in a
    foreign-ID field, and handled as `.unmapped_guids(..)` declares.
- `backstop_scrubs_every_shared_public_cloud_host` in
  `crates/azuniverse-testkit/tests/projected.rs` shows the sanitizer redacts
  every host in `PUBLIC_CLOUD_HOSTS`, bare and as a subdomain, and
  `backstop_uses_the_shared_credential_names_and_cloud_host_matcher` shows it
  redacts a query `code`, `SharedAccessKey`, an `amqps://` host, an
  `EndpointSuffix`, and the `api-key`, `ocp-apim-subscription-key` and
  `id_token` headers, while keeping an error response's `code`.
  `backstop_redacts_every_shared_query_credential_even_when_encoded` covers
  every shared credential name in queries and fragments, including twice
  percent-encoded names.
- Tests in `azuniverse-discovery` show the matchers ignore case and one
  trailing dot, prefer the longest entry, and don't match inside a longer
  label, and that the credential names are unique and lowercase.
- Tests in `crates/azuniverse/tests/id_map.rs` run the real binary and show:
  - the admin routes list and purge one or all mappings, need the
    `x-azuniverse-ui` header, refuse a foreign `Host` or `Origin` with `403`,
    answer `404` for an unknown source, and the purge survives a restart
  - `id-map list` and `purge` exit with success, print text by default and
    the documented JSON with `--json`; an unknown source, a bare `purge` and
    `--in-memory` fail
  - a full map refuses an import with the purge command, `list --json` shows
    it full, and after `id-map purge` the next import succeeds and is listed.
- No public type or table entry names a product field, and no new code calls
  `Uuid::new_v4`, a global random generator or the system clock.

## Rollout and rollback

Ships in the next platform release. Nothing changes for products until they
call the import functions; their exact pins keep them on the previous
behavior. A product adopts it through its own ADR: it declares its fields,
seeds `SeededIds` at startup and keeps the map at `id_map_path` in its data
folder, where `azuniverse id-map` reaches it. Roll back by reverting this
change; no
existing seed file or persisted product data depends on it. Saved ID maps
are plain TOML that a person can read or delete.
