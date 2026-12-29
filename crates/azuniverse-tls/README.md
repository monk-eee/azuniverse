# azuniverse-tls

Local development CA and rustls server identity preparation, including PEM
and PFX loading. The crate does not bind listeners or modify trust stores.
File operations are synchronous; call them off async executor threads.

[`HostCertificates`](src/sni.rs) selects a leaf by the client's server name
indication for configured names under `localhost`, including one-label
wildcards such as `*.vault.example.localhost`. The local CA issues and caches
one leaf per pattern. Other names fail unless the caller supplies a fallback
identity, for example for clients that connect by IP address
([ADR-0026](../../docs/adr.d/0026-select-local-leaves-by-server-name.md)).

Licensed under either the [MIT license](LICENSE-MIT) or [Apache License 2.0](LICENSE-APACHE).
