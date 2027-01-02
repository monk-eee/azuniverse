# Changelog

Changes follow Semantic Versioning. While `0.x`, a minor release may break APIs;
a patch release never does. Release dates are in UTC.

## Unreleased

`azuniverse.exe` carries a Windows version resource with its product name,
version, description and copyright, which code signing and Windows security
tools read. See [Host binary distribution](docs/releases.md#host-binary-distribution).

`azuniverse up` now starts Azcipher and Azcrate over HTTPS on loopback, and the
Workbench opens them. The host issues each a 7-day certificate from its local
CA, renewed on every `up`, and keeps the CA key in its own folder
([ADR-0033](docs/adr.d/0033-issue-product-certificates-from-the-host-ca.md)).
`--product-setting PRODUCT.KEY=VALUE` passes a product setting, such as
`azcrate.registry=<origin>`, and `--tls-name PRODUCT=NAME` adds a
`.localhost` certificate name. `up` sets Azcipher to check tokens against
the host's issuer, and the Workbench answers a standard `Bearer` challenge
from a product `up` started with one token from that issuer, so the Key Vault
page opens with sign-in on. Without its registry, `up` skips Azcrate with a message
instead of stopping the stack. `up` now passes every product
`--location <data>/<name>`, with `--in-memory` when the host runs in memory.
`azuniverse-tls` adds `LocalCa::issue_server_for`, which takes a leaf lifetime,
and `azuniverse-discovery` adds the launch entries.

Azredit 0.2.0 adds an image that emulates Azure Managed Redis, the service new
Azure customers get, beside the Azure Cache for Redis image. The family table,
architecture diagram and
[local stack guide](docs/local-stack.md#optional-azure-redis-with-azredit)
describe both.

## [0.4.2] - 2027-01-02

**Upgrading from 0.4.1:** replace the `azuniverse` binary, or move a product's
`azuniverse-*` pins from `=0.4.0` or `=0.4.1` to `=0.4.2`; flags, ports, data
and APIs are unchanged. The workspace now builds with Rust 1.101.0, which is
also the new minimum supported Rust version, as it is across the family. A
product using remote JWKS validation now learns why its signing keys couldn't
be refreshed (see Fixed below); the only visible difference is that such a
token is refused as `KeysUnavailable` rather than as an unknown key.

Azredit, the family's Azure Cache for Redis emulator, joins the
[family table](README.md#the-az-family), the architecture diagram and the
[local stack guide](docs/local-stack.md#optional-azure-redis-with-azredit).
It is a Redis 6.0.20 fork in a container, so `docs/family.toml` can now name a
product's `manifest` when its Azuniverse pins aren't in a root `Cargo.toml`.

[ADR-0032](docs/adr.d/0032-replay-documented-commands-in-every-product.md) is
Accepted: all six Rust products replay their documented commands in CI.

Fixed: a product using remote JWKS validation now says why it can't refresh its
signing keys ([#125](https://github.com/monk-eee/azuniverse/issues/125)).
Previously a token signed with a new key was refused as an unknown key, and the
reason was dropped. Now the token is refused with `Rejected::KeysUnavailable`
("the signing keys could not be refreshed"), `JwksCache::last_refresh_error`
returns the structured reason (too large, HTTP status, transport failure,
timeout or invalid document) until a refresh succeeds, and the cache logs a
warning with the issuer's origin and the reason at most once per miss interval.
A key list over 1 MiB now says to remove old signing keys at the issuer. These
additions are semver-compatible.

## [0.4.1] - 2027-01-02

**Upgrading from 0.4.0:** Stop the host, replace the `azuniverse` binary and
restart it with the same options; nothing else changes. This patch lets the
Workbench open products registered under `*.localhost` names, such as Azcipher
0.3.0's vault hosts, which 0.4.0 refused with `403 refusing non-loopback
explorer target`. Products keep their `=0.4.0` pins; the libraries have no
behaviour change.

The [family table](README.md#the-az-family) now reports tagged product releases
and their Azuniverse pins from one checked data file.

Products can now replay their documented commands with Azuniverse's
[docs replay](CONTRIBUTING.md#replaying-a-products-pages): a `replay.toml` names
the program, package and ports, and a pinned composite action runs it in CI.
Azuniverse's own replay is unchanged.

Fixed: the Workbench explorer reaches products registered under `*.localhost`
names, such as Azcipher 0.3.0's vault hosts. It dials loopback for these names
instead of asking the system resolver, and still verifies TLS against the name.

The docs replay now treats a product host as ready once it has announced its
ports, or at an optional `ready` line from `replay.toml`. It also accepts a
relative `--binary` and matches `.exe` program names in any case. On Windows it
removes the read-only files Git leaves in a block's directory.

The README's [Workbench commands](README.md#the-az-family) now share the host's
admin token through `AZUNIVERSE_ADMIN_TOKEN_FILE`. Since 0.4.0 the host refuses
product registration without it, so Azcipher and Azcrate started that way ran
standalone and the Workbench couldn't open them.

## [0.4.0] - 2026-12-30

**Upgrading from 0.3.9:** This minor release changes the admin API and the
runtime's public dependencies. Stop the host, replace the `azuniverse` binary
and restart it, then:

- Send `Authorization: Bearer <token>` on every admin call except `/healthz`
  and `/readyz`. The host writes the token to a private `admin-token` file;
  `azuniverse env`, `azuniverse up` and the test kit read it, and Workbench
  asks for it. Scripts and CI jobs that call the admin API need it too.
- With a non-loopback `--bind`, choose `--admin-bind loopback|same` and pass
  `--no-identity`. The admin API no longer follows `--bind` on its own.
- Product owners: update `rusqlite` 0.44, `anyspawn` 0.14, `arty` 0.9 and
  `rallocator` 0.6 together with Azuniverse, add the new `TlsError` arms if you
  match every variant, and handle `ErrorKind::TimedOut` from
  `LogWriter::drain()` and `drain_log()`.
- With a 0.4.0 host, use product releases that adopt the authenticated
  registration contract ([Workbench guide](docs/workbench-container.md)).

It also fixes containers that mount only the CA file, refused starts that
locked out the first user, advice for data folders that belong to another user
(including rootless Podman), and relative certificate paths on Windows. New:
a certificate per local host name, seed import reports and the `id-map`
commands, store conditional writes, operation names with coverage ledgers, and
a request log that follows the test clock.

**Breaking: the admin API needs a bearer token**
([ADR-0031](docs/adr.d/0031-authenticate-the-admin-api.md)). Every admin route
needs `Authorization: Bearer <token>`, including `/status`, `/metrics`,
discovery, the clock, faults, `/id-map` and Workbench API calls. `/healthz` and
`/readyz` stay open. Without `AZUNIVERSE_ADMIN_TOKEN`,
`AZUNIVERSE_ADMIN_TOKEN_FILE` or `--admin-token-file`, the host generates a
private `admin-token` file in its data folder (a temporary one with
`--in-memory`) and prints its path, never the token. The test kit, `azuniverse
env` and `azuniverse up` read it automatically. Workbench asks for the token
and keeps it only in memory. `CREDENTIAL_NAMES` gains `admin_token`,
`admin-token` and `x-azuniverse-upstream-authorization`, so recordings redact
them and seed imports refuse them.

**Breaking: a non-loopback `--bind` keeps the admin API on loopback**
([ADR-0018](docs/adr.d/0018-give-the-admin-listener-its-own-address.md)). The
new `--admin-bind loopback|same` (or `AZUNIVERSE_ADMIN_BIND`) chooses where the
admin listener goes. Without it, a non-loopback `--bind` moves the admin
listener to `127.0.0.1`, and the host refuses to start ambiguously; choose an
`--admin-bind` and pass `--no-identity`, because the host issuer still needs
loopback. Products change only when they adopt the new runtime API.

**New: products can serve local host names with their own certificate each.**
`azuniverse_tls::HostCertificates` picks a certificate by the name the client asks for,
for names under `localhost` such as `*.vault.example.localhost`, and issues it from the
local certificate authority. Products use it so SDKs can keep their security checks on
(ADR-0026). `TlsError` gains `NonLocalName` and `TooManyHostPatterns`, so a `match` that
lists every variant needs a new arm; this ships in a minor release.

**Containers that get only the certificate as a file of the host start again.** With 0.3.9,
a product stopped with "Device or resource busy" if you mounted only `<product>-ca.pem`
and the file was empty or held something else. The certificate is written into that file
again.

**A refused start doesn't lock out the other user any more.** If all files in the data
folder were open to everybody and a second user started the product, for example in a second
container, that user was refused, as intended. But the first user couldn't open the database
afterwards either. If that happened to you, let the first user start the new version; the
data is still there.

**Better advice for a data folder that belongs to somebody else.** On Linux and macOS, the
warning "other users of this computer can add and rename files in ..." gave a `chmod`
command that locked the product out of such a folder. Now it says how to change the owner
as well. If that happened to you, run `chown <user> <folder>` with the user that the product
runs as. With rootless Podman, user numbers differ on the host, so a plain `chown` locks the
product out too. As the user who starts the container, run
`podman unshare chown <user> <folder>` instead. If you already ran the plain one, first give
the folder back with `sudo chown $(id -u) <folder>`. If you set up Docker to map user
numbers or use a custom Podman mapping, check the container's actual user mapping
before changing the owner. With the default rootless Podman mapping, the warning's
`chmod` alone needs `podman unshare` too if the folder belongs to a user other than 0
in the container. The warning also quotes folder names containing an apostrophe.

On Windows, if the database can't be opened for writing, startup fails without
changing its SQLite side files. A dangling link is no longer treated as private.

**For product owners: update these crates together with Azuniverse.** They are part of
its API, so a product that names an older version itself won't compile:

- `rusqlite` 0.44 (`azuniverse-store`)
- `anyspawn` 0.14 (`azuniverse-runtime` and `azuniverse-store`)
- `arty` 0.9 and `rallocator` 0.6 (`azuniverse-runtime`)

**The request log follows the test clock.** With `--test-clock`, `azuniverse` stamped the
identity requests in its log with the computer's time. They now carry the test clock's time,
like everything else the host serves. `azuniverse serve` and `azuniverse up` read
`AZUIFER_ACCOUNT_KEY` once when they start, and a new check in CI makes sure no code reads
the computer's clock, randomness or environment where it should take them from the caller
([ADR-0023](docs/adr.d/0023-enforce-injected-time-randomness-and-configuration.md)).

**For product authors: name operations and generate coverage ledgers**
([ADR-0024](docs/adr.d/0024-name-operations-and-generate-coverage-ledgers.md)).
`azuniverse-runtime` adds `OperationId` and `Unsupported`, and
`UnmatchedFallback` answers a request no route matches with 501, or another
4xx or 5xx status, and a body in the product's own error format that names the
operation. It never answers 2xx. `azuniverse-testkit` adds `Ledger`, which
builds an operation ledger from a pinned list, the product's operation table and
`// covers:` markers on tests, and finds a stale checked-in ledger. Nothing
changes until a product adopts them.

- `azuniverse-store`: opt-in entry versions and conditional writes. Add
  `versions_migration` to a schema, then use `Store::write_if` and
  `Store::delete_if` with a `Precondition` (`If-Match` and `If-None-Match`,
  by version or `*`); a failed precondition returns `PreconditionFailed`
  and changes nothing. `Store::versions` lists every entry's version
  ([ADR-0025](docs/adr.d/0025-store-entry-versions-and-conditional-writes.md)).

**On Windows, a relative `--location` gives an absolute certificate path.** `azuniverse env`
printed `SSL_CERT_FILE` and `/status` showed the CA as a path relative to the folder the host
started in, so a client started from another folder couldn't find it. Now both show the full
path, as on Linux and macOS.

- `azuniverse-seed` imports data from outside the machine and reports every
  dropped, rewritten and refused field. It rewrites public-cloud URLs to local
  origins, refuses secrets, and maps foreign GUIDs consistently through a
  private, purgeable ID map
  ([ADR-0029](docs/adr.d/0029-import-report-and-id-map.md)). It refuses strings
  with credential parameters, such as `sig`, `code` or `AccountKey`, in a URL
  query or fragment or a connection string, refuses strings that name a
  public-cloud host outside a rewritable URL, such as an `sb://` endpoint, and
  maps known GUIDs inside longer strings. Encoded cloud hosts are refused,
  and generated local GUIDs cannot alias another declared source GUID.
  `IdMapLock` serializes changes to an ID map across processes and rejects
  invalid locations. Existing seed loading is unchanged.
  The crate now depends on `azuniverse-runtime` and `azuniverse-discovery`.
- `azuniverse id-map list`, `purge <source>` and `purge --all`, with
  `--json`, and the loopback-only admin routes `GET`/`DELETE /id-map` and
  `DELETE /id-map/{source}` list and purge a seed-import ID map. The routes
  need the admin token like every other admin route.
- `PUBLIC_CLOUD_HOSTS` moves to `azuniverse-discovery` and gains the Azure
  Government, Azure operated by 21Vianet and Azure Germany hosts, with the
  matchers `match_public_cloud_host` and `find_public_cloud_host`.
  `CREDENTIAL_NAMES` there is the family's one list of credential names. The
  `azuniverse-testkit` sanitizer keeps no host or credential list of its own:
  it also redacts bare and sovereign hosts, cloud hosts in any text, the
  login, management, Graph and storage service hosts, a query `code`, and
  names such as `api-key`, `id_token` and `SharedAccessKey`.
  `azuniverse-testkit` now depends on `azuniverse-discovery` and publishes
  in stage 2.

**Log drains now report timeouts.** `LogWriter::drain()` and `drain_log()` now
return `io::Result<()>`. Handle `ErrorKind::TimedOut` when draining before a
custom exit; the writer still has pending output and some lines may be lost.

## [0.3.9] - 2026-12-24

**Upgrading from 0.3.8:** Stop the host, replace the `azuniverse` binary and
restart it with the same options.

**Security: keys and databases are now private to you.** You are affected only if
other people have an account on the same computer; on Windows, only if the data
folder is outside your own user folder, for example on `D:`.

- On Windows, those people could read and change everything in such a folder,
  including the private key of the local certificate authority.
- On Linux and macOS, they could read databases, such as the secrets in Azcipher and
  Azguard, but not change them.

The next start tightens existing files. If it can't, a warning names the file and
the reason. On Windows, a data folder that a product creates from now on is private
too. Products get this when they update; Azuifer and Azforge need changes of their
own.

**If you see "other users of this computer can add and rename files in ...",** run the
command in that warning. Or stop the product, copy the folder into your user folder, use
the copy and delete the old one. Don't move it, because a moved folder keeps its old
permissions. If you don't trust the other users, start with a new, empty folder there
instead, because a copy keeps anything they changed. Until then, someone could put their
own files there. Your existing folder isn't changed without you.
In the default log format, the command has extra backslashes. To copy it, start the
product with `--log-format text`, or use the command below.

**To protect a data folder yourself, also before you update,** stop the product and run
one of these. Other accounts then lose access, except administrators, the system and,
on Windows, accounts that the folder itself names. So don't use it if another user or a
container with another user ID needs the folder.

- Linux and macOS: `chmod 700 <data folder>`
- Windows, PowerShell:

  ```powershell
  icacls "D:\data" /inheritance:r /remove:g "*S-1-1-0" "*S-1-5-11" "*S-1-5-32-545" /grant:r "$env:USERDOMAIN\${env:USERNAME}:(OI)(CI)F" "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F"
  ```

**If someone you don't trust could already have read the files,** stop the product and
replace what was in them:

- Certificate authority: delete `local-ca.pem` in the data folder and start the
  product. Remove the old certificate wherever you trusted it, and trust the new one.
  The old one must go: its key can still sign certificates.
- Token signing key of the host: delete `identity-key.p8`. Existing tokens stop working.
- Azguard's signing key: rotating it isn't enough, because the old key stays valid.
  Delete the old key too, or start over with `azguard reset --yes`.
- Secrets in Azcipher: a new version leaves the old one in place. Delete and purge the
  old secret, or start over with `azcipher reset --yes`.
- Change every secret that is also used outside the emulators.

**If another user or container reads a database directly on Linux or macOS**, run it
as the same user from now on. Public certificates stay readable.

**On Windows, another account can't read the public certificate** in a folder that a
product creates from now on. Create the folder first, or copy the certificate.

**For product owners:** pass the real time to `azuniverse-tls`, never a test clock.
With a clock in the future, clients refuse the certificate, and the next start with
the real time fails. Write `<product>-ca.pem` with the new `write_public_file`, so
that others can't put in their own. Also new in `azuniverse-runtime`:
`prepare_data_dir`, `create_private_temp_dir`, `write_private_file`, `write_new_private_file`, `keep_private`,
`keep_private_or_warn` and `keep_database_private`. See
[ADR-0021](docs/adr.d/0021-keep-keys-and-databases-private.md).

**Requests no longer fail by chance with `--in-memory`.** When two requests overlapped, one
of them could fail with a 500. The log said "database is deadlocked" or "database table is
locked". In our test with Azbus that hit up to 2 of 100 lookups and 1 of 100 publishes.
Data stored with `--location` was never affected. The fault is in the shared store, and
Azbus is the product it hits. Azbus needs its own update to get the fix.

**Many short jobs are fast again on Linux.** With 0.3.7, products with several busy
clients could get slower there, because each short database call woke another
thread. Short jobs now share a warm thread, and a slow job still holds up no other.
Products that start with `boot` get this when they update, without code changes.

**The Workbench's -1h button works.** It always failed before. It now sets the test
clock one hour back, whether the clock stands still or runs.

**A clearer refusal in the Workbench.** If you open `/ui` under a name other than
`localhost`, the page now says which options you need. Two are needed on purpose, and the
README explains why ([#95](https://github.com/monk-eee/azuniverse/issues/95)).

**A failing `/metrics` says so.** If the code that writes the metrics panicked, the
answer was an empty page with status 200. Now it's a 500.

**Clearer errors from the host's `/clock` routes.** A missing or repeated `at` or `by`
gives a JSON error, like every other bad request there.

**For product owners:** with `Location::Memory`, a write now waits for the reads that are
running and then runs alone. Never wait for another call to the same store inside a
read or write.

**For product owners: shared test clock routes.** `TestClockRoutes` in
`azuniverse-runtime` answers the five `/clock` requests that the host sends, so that
its clock can move your product too. It works with and without `axum`. Azbus 0.2.0
already answers all five; other products follow once they use these routes. See
[ADR-0020](docs/adr.d/0020-share-one-set-of-test-clock-routes.md).

**For product owners: the admin listener can survive a panic too.**
`serve_admin_guarded` is `serve_admin` with a `PanicGuard`. Pass a clone of the
guard your other listener uses, and both share one count.
A panic in the work of `azuniverse-store` is now reported with its request and counted
as well. The store depends on `azuniverse-runtime` for that.

**Fault rules, the request log and the list of registered products keep working after a
panic.** If code ever panicked while it held one of their locks, every later call would
fail until a restart. No such panic is known. Products need this before they can turn on
the panic guard
([ADR-0019](docs/adr.d/0019-survive-panics-in-single-requests.md)).

**Dependencies** are updated, such as Tokio to 1.55.

## [0.3.8] - 2026-12-23

**Upgrading from 0.3.7:** Stop the host, replace the `azuniverse` binary and
restart it with the same options.

**Discover Local finds Azbus.** The Workbench noticed a running Azbus but left it out
of the list. An Azbus that registers itself with `AZUNIVERSE_ADMIN_URL` always worked.

**Instructions that work again:** the order example starts with the Workbench
(`up.py --with-ui`). The README and guides name the current product versions. A
nightly test now follows these instructions with the released products.

**Release pages** link to the preview that built and tested their files.

## [0.3.7] - 2026-12-23

**Upgrading from 0.3.6:** Stop the host, replace the `azuniverse` binary and
restart it with the same options.

**A slow job no longer holds up all others.** Under `boot`, work such as database
calls and file writes started on a single thread, and a second one came only when
more than five jobs were waiting. One large upload could make every small request
wait. A thread now starts whenever none is idle, up to the same limit as before,
and ends after ten idle seconds. Products that start with `boot` get this when
they update, without code changes. Azcipher doesn't gain yet, because it starts its
own threads.

**For product owners:** more of your blocking work now overlaps. If you flush
several files at once (`sync_all`), first let the flushes take turns on Windows,
SQLite commits included, and update after that. There, overlapping flushes are
several times slower than one after another. Azuifer does this from v0.6.0, and
`azuniverse-store` already writes on one thread.

**For product owners: surviving a panic in one request.** A panic in any task
still stops the process. `serve_arty_guarded` and `PanicGuard` let a product fail
only the request or connection that panicked, once its locks and clean-up are
safe. See [ADR-0019](docs/adr.d/0019-survive-panics-in-single-requests.md).

**A log file that can't be opened now says why**, for example because its folder
doesn't exist. For product owners: `LoggingError` includes the reason in its text,
so remove your own `source()` from that message or it appears twice.

## [0.3.6] - 2026-12-23

**Upgrading from 0.3.5:** Stop the host, replace the `azuniverse` binary and
restart it with the same options.

**HTTPS connections no longer hold each other up:** `azuniverse-runtime` has a
new `TlsListener`, behind the `tls` feature. A slow or silent client no longer
delays the next one, and a dropped connection, such as a WebSocket, ends cleanly
for the client. Products get this when they replace their own TLS listener with
it (#108).

**Dropped stores close:** a `Store` that was dropped without `close()` kept its
writer thread, memory and database until the process ended. This mostly affected
test suites that open many stores. Dropping the last clone now closes it and waits
up to 5 seconds for queued writes. Later ones are still saved if the process keeps
running, and the directory stays locked until they are. Products get this when they
update, without code changes. `close()` is still the better choice: it doesn't block
the thread, and it reports a failed writer (#109).

**A log that nobody reads no longer stops a server:** if a script started
`azuniverse`, or a product that uses `init_logging`, with a pipe for standard error
and never read it, the server stopped answering once the pipe was full. Lines
that nobody takes are now dropped, errors last, and the log says how many.
Products get this when they update to this version, without code changes. Lines
are written up to 20 ms later, so a killed process can lose the last 20 ms;
errors are written at once.

**A log file that can't be written** no longer loses lines without a trace, for
example on a full disk. They are counted in the log, and standard error says once
that writing fails and once when it works again.

**For product owners:** one change is needed in your code. Replace `eprintln!`
with the new `azuniverse_runtime::print_error` where you say why a start failed
or the process ends; `eprintln!` still waits for ever when nobody reads. Azguard,
Azcrate and Azbus do this after `boot` returns. If you call `std::process::exit`,
call `drain_log` first. `LogWriter` does all this without `tracing` (#103).

## [0.3.5] - 2026-12-23

**Upgrading from 0.3.4:** Stop the host, replace the `azuniverse` binary and
restart it with the same options.

**Linux on Arm:** the arm64 download starts on Ubuntu 22.04, Debian 12 and other
systems with glibc 2.35 or newer. In 0.3.4 it needed glibc 2.39, for example
Ubuntu 24.04. The x86-64 download already worked on those systems.

**Faster replies over plain HTTP on Linux:** a reply sent in several small writes
no longer waits about 40 ms. In our tests, Azcrate answered two to four times as
many small requests a second. Products get this when they update to this version,
without code changes. Listeners with their own accept loop or TLS wrapper must
set `TCP_NODELAY` themselves (#105).

**Refusals arrive on Windows:** when the admin listener refused a POST because of
its host name or `Origin`, or because the host's required header was missing, the
caller could get a dropped connection instead of the 403 that explains it. The
body is now read first, for up to two seconds and 1 MiB. Products that use
`serve_admin` get this when they update. Products that check requests themselves
can call the new `azuniverse_runtime::discard_body` before they refuse (#104).

**Release files:** every download, and the container image, is now the exact file
we tested before tagging, including on an Apple silicon Mac.
`gh attestation verify` works as before.

**Azcipher and Azcrate in the Workbench:** the start commands shown in the Workbench
and the README now work. Before, both products registered but their pages failed
to load.

## [0.3.4] - 2026-12-23

**Upgrading from 0.3.3:** Stop the host, replace the `azuniverse` binary and
restart it with the same options. Names you added with `--allow-admin-host`
still work. Admin refusals are now JSON instead of plain text.

**Security:** Products that serve their admin API with `serve_admin` now
refuse requests from other websites, as the `azuniverse` host does from
v0.3.3. Azguard, Azbus and Azcrate get this when they update to this version.
Azcipher, Azuifer and Azforge run their own admin server, so updating isn't
enough: each has to add the check itself. Read each product's release notes
and upgrade the ones you run.

**Most scripts and containers need no change.** What the admin listener
answers depends on where it listens:

- On loopback, the default: `localhost`, `127.0.0.1` and `[::1]`.
- On any other address, as in a container: those, plus IP addresses,
  single-label names such as `http://azguard:10051`, and names ending in
  `.localhost`, `.internal`, `.local`, `.invalid` or `.test`.

Any published port works. For another name, start that product with
`--allow-admin-host NAME`, without a port, and repeat the flag for each name.
You need it, for example, when a container calls a product running outside
containers as `host.docker.internal`. Refusals are 403 with a JSON body. If the
name was the problem, the body names the flag. `/healthz` and `/readyz` answer
any name when the request has no `Origin` header, as container probes don't.

This isn't a login. Anyone who can reach a listener that isn't on loopback can
use its whole admin API, so publish container ports on `127.0.0.1` only.

The `azuniverse` host follows the same rules but still requires its own port.
Its `/ui` pages keep a stricter check of their own. A name added with
`--allow-admin-host` reaches the API, but the pages answer it only with
`--ui-allow-remote` as well.

For product authors: `serve_admin` applies the new `AdminAccess` policy.
Flatten `AdminAccessArgs` into `serve` and pass the result to
`Admin::with_access`. Add routes with `Admin::with_routes`: routes added to the
router that `Admin::into_router` returns are not checked. If you call
`into_router` yourself, use `AdminAccess::for_listener`. Servers that don't use
`axum` call `AdminAccess::check`. `DataHosts` offers the same private names,
plus names you add, for data listeners. `PageOrigin` says which web page sent a
request, and `azuniverse_tls::Settings::certificate_names` returns the names in
a supplied certificate. Nothing applies these until a product calls them.

- Package the host and explorer as a non-root Linux image for amd64 and
  arm64. The optional `--workbench-listen` socket keeps registration and
  environment export on private loopback. [Run the Workbench beside product
  containers](docs/workbench-container.md); publish only on `127.0.0.1`.

`azuniverse up` now checks that every product accepts the clock and fault
options you asked for before it starts anything. If one doesn't, `up` names the
product and the option and exits. Before, it started the stack and then shut it
down. Azcipher and Azcrate still need options that `up` can't pass. If one of
them fails to start, `up` now suggests the option it probably needs.

**Certificates:** `azuniverse-tls` no longer stops at 64 names on a generated
certificate. It stops when the certificate would be larger than 32 KiB, which is
the most Windows clients accept. That's room for about 800 names of 35 characters.

Explorer pages show the reason when a product refuses a request.

## [0.3.3] - 2026-12-23

**Upgrading from 0.3.2:** Stop the host, replace the `azuniverse` binary and
restart it with the admin options below. Existing products need no changes.
Git Explorer requires [Azforge v0.1.0](https://github.com/monk-eee/azforge/releases/tag/v0.1.0).

The admin API now refuses requests from other websites. Upgrade if you
use v0.3.2 or earlier. If you use `--ui-allow-remote` or your product
containers register with a host outside the container under another name,
add `--allow-admin-host NAME` for each name, for example
`azuniverse serve --allow-admin-host host.docker.internal`.
Omit the port from the flag, but use the host's
actual admin port in `AZUNIVERSE_ADMIN_URL`, `Host` and `Origin`.
This version refuses requests through a proxy or port mapping that changes
the admin port. Loopback needs no extra flag.

Run `azuniverse up --with azforge --in-memory` with Git and `azforge` on your `PATH`.
In [Git Explorer](http://127.0.0.1:10010/ui/#azforge), type part of a GitHub or Azure Repos path to find a local repository, then browse branches, commits, files and diffs.

Storage Explorer streams files of any size the service supports.
Failed uploads leave the original intact in Blob Storage, Data Lake and Azure Files.
Data Lake replacements keep the file's owner and permissions.
If the browser is killed during an upload, a `.upload-*` file can remain
in the destination folder. Delete it once the upload has stopped.

On Linux, products started with `azuniverse up` could use only one CPU core in every release from v0.1.0 through v0.3.2.
They can now use all the cores available to the host.

Use `--request-capacity` and `--checkpoint-capacity` to change the defaults
of 1,000 request records and 32 checkpoints. `GET /checkpoints` now returns
32 names per page by default. Use `offset` and `limit` to read up to `total`.

`azuniverse-ui` deprecates `MAX_ASSET_BUDGET_BYTES`. If your build treats
warnings as errors, use `ASSETS` and `BINARY_ASSETS` to measure the payload.

## [0.3.2] - 2026-12-20

- **4-tab Entra ID Workbench & full Data Lake (DFS) + Azure Files Storage Explorer (`#78`):**
  - **Entra ID Workbench (`crates/azuniverse-ui/assets/views/entra.js`):** Upgraded to a 4-tab workbench (**Mint & Verify**, **Directory**, **Keys & CAE**, **Device Codes & OIDC**) backed by Azguard `v0.2.0`'s `/admin/directory`, live CRUD for Tenants/Apps/Users/Assignments, `/admin/tokens/verify` live JWT inspector, key rotation & retirement, CAE revocations, and pending device code approve/deny.
  - **Full Data Lake (DFS) & Azure Files UI (`crates/azuniverse-ui/assets/views/storage.js`, `crates/azuniverse/src/explore.rs`):** Added DFS directory filter + recursive toggle, Create Directory, 3-step file upload (`create` -> `append` -> `flush`, text/JSON & binary `<= 1 MiB`), Rename/Move (`x-ms-rename-source`), recursive Delete, and **POSIX ACL / Permissions inspector & editor** (`getAccessControl` / `setAccessControl`); added Azure Files Create Directory, 2-step FileREST upload (`x-ms-type: file` -> `?comp=range`), and file/directory Delete; expanded explorer proxy header allowlists for DFS rename & POSIX ACL headers.
  - **Net-negative UI asset footprint:** Extracted shared DOM helpers into `crates/azuniverse-ui/assets/views/api.js`, reducing total uncompressed embedded UI assets to `150,326 / 153,600` bytes (`<= 150 KiB` ADR-0012 budget) and trimming `storage.js` from 1,161 lines to 629 lines.

## [0.3.1] - 2026-12-18

- **Live Authenticated Storage Explorer, Queue Visibility, File Downloads & Universal Discovery ([ADR-0013](docs/adr.d/0013-live-storage-explorer-and-queue-visibility.md) — `Accepted`, `#76`):**
  - **Host-side loopback Azure Storage `SharedKey` / `SharedKeyLite` signing (`crates/azuniverse/src/storage_auth.rs`):** Signs unsigned `/ui/api/explore/azuifer/...` calls server-side using `ring` HMAC-SHA256 and `host.clock.now()` (`TestClock`-aligned `x-ms-date`) so Storage Explorer works live against default authenticated `azuifer serve` without exposing keys to the browser or logs.
  - **5-service Storage Explorer & file downloads (`crates/azuniverse-ui/assets/views/storage.js`):** Added full **Blobs**, **Queues**, **Tables**, **Data Lake (DFS)**, and **Azure Files** tabs with binary **Download** across Blobs, DFS, and Files; `<input type="file">` blob uploads (`<= 1 MiB`); live Storage Queue approximate message counts (`x-ms-approximate-messages-count`), non-destructive peek (32), auto-Base64 decode + pretty JSON, message download, enqueue/dequeue/clear/delete, and 3 s auto-refresh.
  - **Real Service Bus Queue / Topic / Subscription Explorer (`crates/azuniverse-ui/assets/views/servicebus.js`):** Wired directly to `azbus`'s AtomPub REST API (`servicebus-http`: `/$Resources/Queues`, `/$Resources/Topics`, `/{topic}/Subscriptions`, live `<CountDetails>` active/DLQ/scheduled badges), non-destructive `/admin/peek/{entity}` active/DLQ message inspection, message download, send/pop, and 3 s auto-refresh.
  - **Universal discovery & one-click local probe (`POST /ui/api/fleet/discover` + `azuniverse-discovery` env allowlist):** Added opt-in **Discover Local** Fleet button (`x-azuniverse-ui: 1`) and relaxed `ServiceRegistry::register` to accept scoped `az*` / `AZURE_*` / `IDENTITY_*` / `SSL_CERT_FILE` env vars alongside `*_CONNECTION_STRING` while still rejecting generic OS variables (`PATH`, `BASH_ENV`).
- **One-command dual-mode local stack launcher (`#66`, `#68`, `#71`, `#73`):** Added stdlib-only `examples/local-stack/up.py` supporting `--mode light` and `--mode azguard`, `--with-ui`, and `--with-azcrate`.
- **Packaging & documentation (`#70`, `#74`, `#75`):** Updated `packaging/homebrew.py` and `crates/azuniverse/Cargo.toml` for strict `brew audit` compliance (no redundant `version`, `<= 80`-char `desc`), and expanded `README.md` with standalone host usage and GitHub Actions + Azure DevOps Pipelines CI snippets.

## [0.3.0] - 2026-12-18

- **Lightweight Modern Azuniverse UI & Full-Family Resource Explorers ([ADR-0012](docs/adr.d/0012-modern-lightweight-azuniverse-ui.md) — `Accepted`, `#60`, `#62`, `#63`, `#64`):**
  - **`azuniverse` host explorer proxy & control-plane APIs (`#62`):** Added loopback-only HTTP/HTTPS explorer proxy (`/ui/api/explore/{service}/{*path}`, trusting `HostState.ca_bundle` via `rustls`/`ring`), enforcing registry-only targets (`404`), loopback-only destinations (`403`), path-traversal rejection (`400`), `x-azuniverse-ui` header on mutations (`403`), upstream `3xx` redirect refusal (`502`), `1 MiB` response preview cap (`413`), header allowlists, and zero secret/`Authorization` logging; added `GET /ui/api/fleet` (live health probes + 5-product family catalog with launch hints + clock/fault/checkpoint summaries) and `GET /ui/api/traces` (merged, filtered redacted trace stream).
  - **`azuniverse-ui` modern dark/light workbench & 5 product explorers (`#63`, `#64`):** Replaced the legacy 5-tab panel with pure vanilla ES modules (`115.1 KiB` total embedded payload <= `150 KiB` `MAX_ASSET_BUDGET_BYTES` budget, zero Node/npm/bundlers, strict CSP, `textContent`-only DOM, zero secret persistence), featuring a dark/light theme shell, collapsible left rail, persistent UTC ISO-8601 `TestClock` bar, `Ctrl/Cmd+K` command palette, Fleet Overview, Unified Trace Stream, Fault Studio (`RuleSpec` presets + builder), Checkpoints, embedded `96×96` transparent PNG Azuniverse octopus mascot logo & favicon (`/ui/logo.png` via `BinaryAsset` / `BINARY_ASSETS` / `binary_asset()`), and protocol explorers for **Storage** (`azuifer`), **Key Vault** (`azcipher`, masked click-to-reveal secrets), **Service Bus** (`azbus`, send/peek/DLQ), **Entra ID** (`azguard`, RS256 token mint, in-memory JWT decode, JWKS rotation, CAE revocation), and **Container Registry** (`azcrate`, OCI v2 catalog/tags/manifests).
- **Microsoft Oxidizer & dependency lockstep upgrades (`#51`, `#52`, `#54`, `#61`):** Upgraded workspace Oxidizer crates to `arty 0.8`, `arty_tokio 0.4`, `anyspawn 0.13`, `seismograph 0.7`, `tick 0.11`, `bytesbuf 0.16`, `fetch 0.23`, `fetch_hyper 0.14`, `seatbelt 0.14`, `seatbelt_http 0.15`, `templated_uri 0.8`, and `uniflight 0.11`, plus `rustls`, `p12-keystore`, `rcgen`, and `sysinfo 0.40`.
- **Full 5-emulator family documentation & port registry (`#50`, `#57`, `#58`, `#59`):** Reserved port blocks for Azbus (`10040`–`10042`), Azguard (`10050`–`10051`), and Azcrate (`10060`–`10061`), refreshed the high-level architecture diagram, and added dual-mode local stack examples.

## [0.2.1] - 2026-12-08

- **`azuniverse-trace` redactor & `RequestLog` hardening (`#43`):** Closed `%`-prefixed parameter/header leaks (`%token=SECRET`) and chained sensitive name/scheme assignment leaks (`accountkey= :-SharedKeyLite SECRET`, `sig\t=cachebust:\tSECRET`, `pop%72eceipt=%bearer SECRET`), added `RequestLog::record_redacted` for pre-redacted entries, made `Filter::accepts` public, and surfaced structured `FilterQueryError` diagnostics (`valid_services`, `1xx..5xx`, invalid UTF-8 parameter names).
- **`azuniverse-testkit` projected envelopes, prose-safe backstop & conformance (`#44`):** Added `RecordingSource::Azure` (`is_live()`), `PROJECTED_SCHEMA_VERSIONS` (`1` and `2`), optional `scope`/`sdk_*`, top-level `api_version`/`case`/`scenario`, and `exchanges`/`responses`/`response` decoding (decoding 187/187 Azuifer live-Azure cassettes); eliminated `"bearer token"` prose and CPK XML-path false positives while scrubbing bare non-zero GUIDs, `*.storage.azure.net` hosts, and `objectId`/`tenantId`/`account`/`copySourceAuthorization` keys; added `compare_projected`, `compare_exchanges`, `Matcher::Custom`, and `VerifiedLiveEvidence::verify_projected`.
- **`azuniverse-store` deferred reader-generation hooks & `azuniverse-tls` flexible loading (`#45`):** Added monotonic commit-generation + active reader-generation tracking with `Store::write_then_deferred` / `drain_deferred` / `commit_generation` (panic-isolated off-writer execution that never starves behind post-commit readers), plus opt-in `FileLoadPolicy::AllowLinksAndParentComponents`, `LoadOptions`, `Identity::load_{pem,pfx}_with_options`, `Settings::build_with_options`, and `SelfSignedLeaf::load_or_create_split`.
- **Distribution, 5-SDK managed-identity verification & fuzzing (`#38`, `#39`, `#40`, `#41`, `#42`):** Added 6-target native `azuniverse` host binary packaging (`binstall` metadata + `azuniverse.rb` Homebrew formula), verified all 5 official Azure SDKs (`.NET`, `Python`, `JavaScript`, `Java`, `Go`) against `azuniverse serve --in-memory --managed-identity` ([ADR-0007](docs/adr.d/0007-identity-crate.md)), added 6 nightly Bolero parser fuzz targets + `serde_json 1.0.157` (`RUSTSEC-2026-0649`/`0650`), accepted `ADR-0002`, and disabled push-event cancellation in `ci.yml` so back-to-back merges to `main` keep the CI badge green.

## [0.2.0] - 2026-12-07

- **Security hardening (`azuniverse-trace`, `azuniverse-testkit`, `azuniverse-identity`):** Fixed `Redactor` scheme-boundary (`&`, `<`, `>`) and chained-scheme masking leaks, closed `Sanitizer` backstop gaps (`skoid`/`sktid`, double-percent-encoded `sig`, bare base64 keys, real Azure cloud hostnames, `x-ms-copy-source-authorization`), and added explicit `AllowedAlgorithms` (including `RS256`-only enforcement) plus per-request `now` validation with pre-1970 refusal and typed errors.
- **RFC 5280 strict TLS & flexible loading (`azuniverse-tls`, fixes `#29`):** Emitted full RFC 5280 extensions (critical `BasicConstraints`, critical `KeyUsage` including CA `cRLSign`, `ExtendedKeyUsage`, SKI, and AKI matching issuer SKI) passing Python 3.13+ `ssl.VERIFY_X509_STRICT`, plus reusable `SelfSignedLeaf` generation and `SelectionPolicy::FirstValid` for multi-key PEM / multi-identity PFX bundles.
- **Thread-per-core `arty` runtime & `axum` decoupling (`azuniverse-runtime`, `azuniverse-ui`, `azuniverse`, `#30`):** Upgraded `boot`/`exec` to `WorkersPolicy::all()` on `arty` with opt-in `--seismograph-monitor` (`MonitorPolicy::disabled()` default), 1-thread passive Tokio reactor, `ArtyExecutor` + Hyper accept loop preserving `ConnectInfo<Peer>`, and optional `axum` feature gates on both `azuniverse-runtime` and `azuniverse-ui` (with transport-agnostic UI asset/header/host helpers).
- **Spawner-agnostic store & `ADR-0080` hooks (`azuniverse-store`, `azuniverse-http`, `azuniverse-testkit`):** Removed Tokio channels from `Store` in favor of pure-`std` spawner-agnostic async primitives, added incremental `blob_open` I/O, `write_then` off-writer post-commit hooks, `reopen_readers`, public `is_link`/`sync_directory`/`DirectoryLock`/`lock_directory`, `inspect_with_options`, `GetPolicy::with_exponential_backoff`, 1,024-char/multi-filter `RequestLog`, and `ProjectedCassette<E>` ([ADR-0011](docs/adr.d/0011-v020-downstream-adoption-contracts.md)).

## [0.1.0] - 2026-12-07

- Initial `0.1.0` release of all 15 workspace packages (fourteen `azuniverse-*` platform libraries and the optional `azuniverse` host binary), published on crates.io under `MIT OR Apache-2.0`.
- Aligned runtime, clock, privacy, observability, and outbound HTTP plumbing with the Microsoft Oxidizer stack verified in Azuifer `v0.4.0` (`arty`/`anyspawn`, `tick`, `data_privacy`, `observed`, `rallocator`, `seismograph`, ring-only `fetch`/`seatbelt`/`uniflight`, `ohno`, `fundle`).
- Shipped 3-OS CI (`fmt`, `clippy -D warnings`, `cargo test`, `cargo-deny`, LLVM coverage), nightly scoped `cargo-mutants` testing, OIDC crates.io publishing, and tagged release bundles with verified Cargo SPDX 2.3 SBOMs, `SHA256SUMS`, and signed build provenance.
- Scope note: Azuifer and Azcipher do not yet consume these crates or register with the host, and the five-SDK `DefaultAzureCredential` managed-identity spike ([ADR-0007](docs/adr.d/0007-identity-crate.md)) remains open.

### Platform packages
- `azuniverse-clock`: `Clock` trait, `SystemClock`, `TestClock` (`set`, `advance`, `freeze`, `resume`, `reset`), Unix-millisecond conversions, and RFC 3339 / ISO-8601 duration parsers ([ADR-0003](docs/adr.d/0003-workspace-and-clock-crate.md)).
- `azuniverse-runtime`: shared `clap` CLI flags & subcommand skeleton, loopback bind-safety guard, `axum` admin server (`/healthz`, `/readyz`, `/status`, optional `/metrics`, non-shadowing product routes), watch-based shutdown latch, logging initializer, and std-only admin client ([ADR-0004](docs/adr.d/0004-runtime-crate.md)).
- `azuniverse-seed`: bounded TOML loader with byte-offset-only errors, symlink-safe contained payload reader with per-item/total budgets, and `SeedApplier` idempotent apply contract ([ADR-0005](docs/adr.d/0005-seed-crate.md)).
- `azuniverse-trace`: credential `Redactor`, `RequestId`/`ClientRequestId`/W3C `Traceparent` types, and bounded redacted `RequestLog`.
- `azuniverse-store`: guarded SQLite WAL store with exclusive file locking, symlink & newer-schema refusal, dedicated writer thread, and WAL reader pool ([ADR-0006](docs/adr.d/0006-store-crate.md)).
- `azuniverse-faults`: bounded FIFO fault rules, hit-count auto-expiry, seeded deterministic probability, latency & reset decisions, and resumable snapshots.
- `azuniverse-testkit`: sanitized cassette recording, structural replay comparison, and scoped conformance evidence.
- `azuniverse-http`: ring-only outbound HTTP over `fetch`, bounded `GetPolicy` (body cap, timeouts, opt-in retries) and coalesced `Refresh` ([ADR-0008](docs/adr.d/0008-adopt-microsoft-oxidizer-platform.md)).
- `azuniverse-identity`: bearer challenges, `off`/`basic`/`jwks` validation, remote JWKS over `azuniverse-http`, local ES256 issuer, experimental managed-identity endpoint and optional RBAC. The five-SDK `DefaultAzureCredential` spike remains open ([ADR-0007](docs/adr.d/0007-identity-crate.md)).
- `azuniverse-tls`: local development CA and rustls server identity loading.
- `azuniverse-bench`: bounded parallel workload runner, latency percentiles, startup/RSS measurements, and baseline comparison reports.
- `azuniverse-discovery`: local service registry and shell environment formatters used by the host.
- `azuniverse-events`: Event Grid and CloudEvents 1.0 envelopes, opt-in HTTP publishing with bounded retries, and metadata-only dead letters ([ADR-0009](docs/adr.d/0009-events-crate.md)).
- `azuniverse-ui`: embedded assets for a feature-gated `/ui` on a loopback admin server.
- `azuniverse`: optional host with `serve`, `env`, and `ca export` for local shared services, plus `up` to launch compatible executables from `PATH`. Product launch and clock fan-out were tested with a stand-in, not a downstream emulator ([ADR-0010](docs/adr.d/0010-host-binary.md)).
- Microsoft Oxidizer platform alignment with Azuifer `v0.4.0`: `tick` clock, `arty`/`anyspawn` runtime spine, component health, `data_privacy`/`observed` privacy and events ([ADR-0008](docs/adr.d/0008-adopt-microsoft-oxidizer-platform.md)).

### CI, governance & releases
- Cross-platform `Repository checks` workflow (docs, source-size and package audits plus their tests), reusable 3-OS `Rust checks` + `cargo-deny`, and LLVM coverage (`coverage.lcov`).
- The package audit checks that all fifteen workspace packages have a package-local README and both license texts.
- `Release` workflow (`v*` tags + manual `workflow_dispatch` preview) with Cargo SPDX 2.3 SBOM verification against `Cargo.lock`, `SHA256SUMS`, and signed GitHub build provenance.
- Manual `Publish crates` workflow (`publish-crates.yml`, `dry_run: true` default) supporting GitHub OIDC Trusted Publishing and 3-stage topological publishing; documented in [crates.io publishing](docs/releases.md#cratesio-publishing). All 15 workspace packages are published at `0.1.0` on crates.io.
- `Nightly quality` workflow running scoped `cargo-mutants` with the fixed 0-indexed `--shard 0/1` flag.
- Contributor rules, ADR index, dual `MIT OR Apache-2.0` licensing, Dependabot, and multi-agent governor extension.
