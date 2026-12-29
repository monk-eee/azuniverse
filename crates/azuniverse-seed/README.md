# azuniverse-seed

Bounded TOML loading and contained fixture payload reads for startup seeding.
Products define the seed schema and implement the apply contract. Existing
state is reported as unchanged rather than overwritten.

Data from outside the machine goes through `import_seed_str` or
`import_seed_file` instead. The product's `ImportDeclaration` names the fields
it models, its secrets and its foreign GUIDs, and maps public-cloud hosts to
loopback origins. The `ImportReport` lists every dropped, rewritten and refused
field. Strings with credential parameters in a URL query or fragment, or in a
connection string, are refused, and so are strings that name a public-cloud
host outside a rewritable `http` or `https` URL. The host table includes the
sovereign clouds, including percent-encoded host names.
An `IdMap` keeps foreign GUIDs on the same local GUIDs across imports, also
inside longer strings. Generated local GUIDs cannot alias another declared
source GUID, and invalid maps with overlapping source and local GUIDs are
refused. `IdMapLock` serializes changes to it across processes,
and `azuniverse id-map` lists and purges it
([ADR-0029](https://github.com/monk-eee/azuniverse/blob/main/docs/adr.d/0029-import-report-and-id-map.md)).

Licensed under either the [MIT license](LICENSE-MIT) or [Apache License 2.0](LICENSE-APACHE).
