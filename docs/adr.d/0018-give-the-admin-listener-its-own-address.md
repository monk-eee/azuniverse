# ADR-0018: Give the admin listener its own address

- **Status:** Accepted
- **Decider:** Maintainer

## Context

Every product has a data listener for clients and an admin listener for
status, tests and the Workbench. The admin listener has no login.
`RuntimeArgs` has one `--bind` for both, so someone who starts a product with
`--bind 0.0.0.0` to share its data also shares its admin API with the network.
[ADR-0017](0017-check-host-and-origin-on-admin-listeners.md) stops web pages,
not other machines. The question was first raised for one product in
[azcrate#21](https://github.com/monk-eee/azcrate/issues/21).

This is what each product's code did on 2026-12-23:

| Product | Admin port and address | Official image | What the network can reach |
| --- | --- | --- | --- |
| Azuniverse 0.3.4 | 10010, follows `--bind` | Admin on loopback; a separate Workbench listener is published | Request log, checkpoints, service registration, `/env`. The UI needs `--ui-allow-remote` |
| Azguard 0.2.1 | 10051, follows `--bind` | `--bind 0.0.0.0` and `--allow-remote-admin-mint` | Reads of the directory and of pending device codes. In the image, or with that flag, also minting tokens and changing keys, tenants, apps and users |
| Azcrate 0.1.3 | 10061, follows `--bind` | `--bind 0.0.0.0` | Status, metrics and request log |
| Azcipher 0.2.3 | 10021, follows `--bind` | `--bind 0.0.0.0`, which starts only with `--auth jwks`; the default command stops with an error | Status, metrics, and the names and metadata of vault items, never their values. With `--managed-identity`, also the token endpoint, which needs its header secret |
| Azbus 0.1.3 | 10042, follows `--bind` | `--bind 0.0.0.0` | Status, metrics and the contents of queued messages |
| Azuifer 0.5.3 | 10005, follows `--bind`, except in its `azurite` command, where it stays on loopback | No `--bind`, so loopback until the user sets one | Status. With opt-in flags, also the request log, metrics, checkpoint restore and reset |
| Azforge 0.1.1 | 10071, always `127.0.0.1` | `AZFORGE_BIND=0.0.0.0`; admin stays on loopback | Nothing |

Fault injection and the test clock need loopback on every listener, so they
are never reachable this way.

Some setups need the admin port from outside:

- READMEs and CI examples publish it from containers and wait for `/readyz`.
  GitHub service containers can set variables but can't change the command.
- Tests in other containers mint tokens at `http://azguard:10051`.
- Azcipher's managed identity endpoint is on its admin port, and apps in other
  containers call it. FSTOP's Azcipher pack offers it as a contract.

A product started with `--bind 0.0.0.0` also can't register with the
Azuniverse host today. It announces the address it bound, and the host accepts
only loopback admin URLs.

Image health checks and the readiness commands in FSTOP's own packs run inside
the container, so loopback is enough for them. The FSTOP pack in Azcrate's
repository checks and offers the admin port from outside.

## Decision and scope

`azuniverse-runtime` adds one flag to `RuntimeArgs`:

`--admin-bind <loopback|same>`

| `--bind` | `--admin-bind` | Admin listener |
| --- | --- | --- |
| Not given, or a loopback address | Anything, or not given | Same address as `--bind`, as today |
| Any other address | Not given, or `loopback` | **`127.0.0.1`** (changed) |
| Any other address | `same` | Same address as `--bind` |

The admin listener can never be open to more machines than the data listener.
The default is `127.0.0.1` for an IPv6 `--bind` too, including `::`, because
`status` and the images' health checks look there.

- **Environment variable.** Each product reads `<PRODUCT>_ADMIN_BIND`, for
  example `AZCRATE_ADMIN_BIND`, with the same values. The flag wins.
- **Images.** Each official image that shares its admin port today sets
  `ENV <PRODUCT>_ADMIN_BIND=same`. Containers then behave exactly as before,
  including when the user replaces the command. The Azuniverse and Azforge
  images don't set it, because their admin port is private today.
- **Contradictions stop the start.** Some options are pointless if only this
  machine can reach the admin port. With a non-loopback `--bind` and no choice
  of `--admin-bind`, these refuse to start, and the error names both
  `--admin-bind same` and `--admin-bind loopback`:
  - Azguard with `--allow-remote-admin-mint`;
  - Azcipher with `--managed-identity`;
  - the Azuniverse host. Its token issuer already refuses such a `--bind`, so
    the admin port is the only thing the address could open.
- **Otherwise the start log says it.** When the default moves the admin
  listener to loopback, one line gives its address and names
  `--admin-bind same`. If the user chose `loopback`, that line is left out, and
  Azguard logs that `--allow-remote-admin-mint` has no effect.
- **`RuntimeConfig` says whether the address was chosen or is the default**, so
  that products can apply the two rules above.
- **Azguard's rule for remote changes** looks at `--bind` today. It must look at
  the admin address, or changes from the same machine would be refused for no
  reason. `validate_bind_safety` and `AdminAccess` already get that address.
- **Every command finds the same address.** `status`, and any other command
  that looks for the admin port itself, works out the address from the same
  flags and variable as `serve`. Without them it asks `127.0.0.1`. As today,
  that misses an admin listener that shares one specific address.

Azcipher and Azuifer run their own admin server but follow the same table.
Azforge already has the new default and needs no flag until someone asks.
Azuifer has three rules of its own:

- Its `azurite` command keeps the admin listener on loopback whatever the
  variable says, as today. Its image sets the variable, so this must be explicit.
- Its configuration file can set `bind`, so it gets `admin_bind` too, with the
  same values. The order stays flag, variable, file. In the official image the
  variable therefore wins over the file, and its documentation must say so.
- `doctor` decides from the admin address whether published ports can be
  reached. It must look at the data listeners instead.

This isn't authentication. Any program on the machine can still call the admin
API, and so can other containers when an image uses `same`.

## Alternatives and consequences

- **Add the flag, with `--bind` as its default.** This was the first proposal
  in azcrate#21. Nothing breaks, but only people who already know about the
  problem are protected. Kept as the fallback if the changed default turns out
  to cost too much.
- **Accept any address.** Not now: nobody has asked for one, and it would allow
  an admin listener that is wider than the data listener. It can be added later
  without breaking anyone.
- **Refuse every non-loopback `--bind` until `--admin-bind` is chosen.**
  Rejected: it also stops people who only share the data port, and the default
  already keeps them safe. Refusing is right only where the default would
  break something the user asked for.
- **Only document it.** Rejected: Azcrate's README has said it since 0.1.3, and
  the unsafe setup is still the one you get by default.
- **Always loopback, as in Azforge.** Rejected: it breaks published admin
  ports, tests that mint tokens and the managed identity endpoint.
- **Set `0.0.0.0` in the images.** Rejected: people also run the images with
  a loopback `--bind` in a shared network. Azcipher's README does so with
  `--network host --auth off`, and the Workbench Compose file runs Azuifer that
  way. A fixed address would open an admin port that is private today.
- **Put `--admin-bind same` in the image's default command.** Rejected: it is
  lost when the user replaces the command, as most examples do.
- **Detect a container and choose for the user.** Rejected: detection is
  unreliable, and the same command would behave differently in two places.
- **Require a login on the admin port.** Not now: it would change every client,
  the Workbench and every example. It is the only option that also protects
  against other containers and local programs, and this decision doesn't
  prevent it.

What gets better besides the exposure: a native product that shares its data
port can register with the Azuniverse host, because its admin URL is loopback.

What breaks:

- **Native users** who set a non-loopback `--bind` and call the admin port from
  another machine or a container, for example through `host.docker.internal`.
  The connection is refused until they add `--admin-bind same`.
- **Native users of the three combinations above** get a start error until they
  choose.
- **Containers that run only our binary**, in someone else's image or in one
  they build themselves, don't get our image's variable. FSTOP's Azcipher and
  Azguard images are built that way, and both pass an option that now refuses
  to start without a choice. Azcrate's own CI mounts the binary into a plain
  Ubuntu container and calls the admin port from another one. Each has to set
  the variable in the change that updates the version. Setting it earlier is
  harmless, because older versions ignore it.
- **Machines without IPv4** can't use the default with `--bind ::`. They need
  `--bind ::1` or `--admin-bind same`.
- **Rust code** that builds `RuntimeArgs` field by field needs the new field.

Accepted risk: containers keep today's exposure. Publishing on `127.0.0.1`
keeps other machines out but not other containers. Azguard's image also keeps
`--allow-remote-admin-mint`; changing that needs its own decision.

## Verification criteria

The decision fails if any of these is false:

- A unit test covers each row of the table for IPv4 and IPv6, including `::`,
  and an invalid value stops the start with an error that names the flag or the
  variable.
- For each product with the flag, a test starts the real binary with
  `--bind 0.0.0.0` and whatever else it needs to start. On a non-loopback
  address of the machine, the data port answers and the admin port refuses the
  connection. On `127.0.0.1`, both answer. The host has no data port and is
  covered by the next check.
- Each of the three contradictions exits with an error that names both choices,
  and starts with either choice, given as the flag or as the variable.
- With `--admin-bind same`, and again with only the variable set, the admin port
  answers on the non-loopback address.
- With no flags, or with `--bind 127.0.0.1` or `--bind ::1`, the addresses are
  the same as in the previous release, also when the variable is `same`.
- `--fault-injection` and `--test-clock` refuse to start if either address
  isn't loopback.
- Azguard with `--bind 0.0.0.0 --admin-bind loopback` accepts changes from the
  same machine. With `same` it refuses them without
  `--allow-remote-admin-mint`.
- `status --ready` succeeds without flags when the admin listener is on
  `127.0.0.1` or on all IPv4 addresses. The same holds for every other command
  that finds the admin port itself.
- For each image that sets the variable, a hosted job publishes both ports on
  `127.0.0.1`, starts the image with a replaced command that has
  `--bind 0.0.0.0`, and gets `/readyz` from the host. It repeats this with the
  default command where that already works from outside; Azcipher's stops
  without `--auth jwks`, and Azuifer's listens on loopback. The health check
  passes wherever the image has one.
- Azuifer's image with `azurite --blobHost 0.0.0.0` answers on the Blob port
  from outside the container and refuses the admin port.
- Azuifer's `doctor`, in a container with `--bind 0.0.0.0` and admin on
  loopback, doesn't say that published ports can't be reached.
- With `--network host` and a loopback `--bind`, the image's admin port isn't
  reachable on the machine's other addresses.
- A second container gets a token from Azcipher's managed identity endpoint and
  mints one from Azguard, using the official images.
- The Workbench image, its documented Compose file and the Git explorer example
  start unchanged and without the variable. None of them gives the host a
  non-loopback `--bind` today.
- A native product with `--bind 0.0.0.0` registers with a local Azuniverse host.
- The start log has the line only when the default moved the admin listener.

## Rollout and rollback

1. Release the flag and the new default in `azuniverse-runtime` as a minor
   version (0.4.0), not a patch: the default changes and public structs get a
   field. The host gets its rule in the same release. Products pin exact
   versions, so nothing changes for them until they update.
2. Each product updates its pin, environment variable, image, checks, CI and
   README in one change, and releases it as a minor version. Azguard goes first, because its admin
   API can do the most.
3. The release notes of the host and of each product start with this change:
   who gets a start error or loses remote access to the admin port, and the
   exact flag or variable to add.
4. FSTOP sets the variables in its Azcipher and Azguard packs before taking
   those versions.

Users can go back with `--admin-bind same`. A product can go back by pinning
the previous runtime. No stored data is involved.
