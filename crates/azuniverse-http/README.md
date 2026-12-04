# Azuniverse outbound HTTP

The transport follows Azuifer's ADR-0078 wiring: `fetch` without its
default TLS features, Hyper over ring-backed rustls, and native trust
roots. It does not use proxies or follow redirects. Clients explicitly
allow both HTTP and HTTPS; callers that require TLS must reject other
schemes before dispatch.

- Use `client` for ordinary DNS dialing of trusted destinations.
  For user-influenced destinations, validate the URI and selected address
  under your outbound policy, then use `pinned_client`. The connection
  uses exactly that socket address but retains the original HTTP Host
  and TLS server name. Pinning does not decide which addresses are safe.
- Use `GetPolicy` for bounded idempotent reads. It caps the streamed body
  and applies a timeout to each attempt and to the entire operation.
  Retries are opt-in and limited to recoverable errors, HTTP 429 and
  HTTP 5xx. Status errors, including redirects, do not expose the body.
- Use `Refresh` to coalesce concurrent work keyed by resource within a
  trust domain. It does not cache completed results. The caller owns
  cache expiry, invalidation, and document validation.

The crate does not configure or migrate any product client.
