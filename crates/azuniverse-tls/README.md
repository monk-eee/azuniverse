# azuniverse-tls

Local development CA and rustls server identity preparation, including PEM
and PFX loading. The crate does not bind listeners or modify trust stores.
File operations are synchronous; call them off async executor threads.

Licensed under either the [MIT license](LICENSE-MIT) or [Apache License 2.0](LICENSE-APACHE).
