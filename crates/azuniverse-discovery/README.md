# Azuniverse discovery

This workspace library implements the announcement registry and environment
formatting described in the platform specification. It does not expose a server
or implement the `azuniverse env` CLI.

Use `ServiceAnnouncement` as the private JSON input for
`POST /discovery/register`, `ServicesSnapshot` as the public JSON response for
`GET /discovery/services`, and `ServiceRegistry::deregister` for
`DELETE /discovery/register/{name}`. The host must authenticate or otherwise
restrict registration, limit HTTP request bodies before deserializing, and keep
secret export local. Announcements list actual ports, including overrides;
the provided port blocks document defaults but don't reserve sockets.
Public URLs must not contain credentials (including secrets in URL paths).
Snapshots list connection-string variable names, not values.

Environment variable names are uppercase and restricted to `*_CONNECTION_STRING`, `AZ{UIFER,CIPHER,BUS,GUARD,CRATE,UNIVERSE}_*`, `AZURE_*`, `IDENTITY_ENDPOINT`, `IDENTITY_HEADER`, and `SSL_CERT_FILE` (rejecting generic shell/OS variables such as `PATH` or `BASH_ENV`).
This prevents an announcement from setting shell or loader control variables.
Duplicate variable names across products are rejected. Identity and CA
exports come from the host, not product announcements.

Exports contain plaintext credentials only when explicitly exposed by the
caller. Don't log or publish the result. Bash and PowerShell output is for
sourcing in the corresponding shell. CMD output is for interactive `cmd /V:OFF`
and rejects percent expansion and oversized lines; use another format for
such values. Dotenv output is compatible with `dotenvy`, not a shell script.
