# ADR-0015: Serve the Workbench from an official container image

- **Status:** Accepted
- **Decision:** Approved by the user on 23 December 2026.

## Context

Some managed PCs can run containers but block downloaded executables.
Publishing Azuniverse's loopback port isn't enough: the container runtime
forwards traffic to the container's network interface, not its loopback
socket. With Podman on Windows, `/ui/` returned 200 inside the container
and an empty reply on the host.

## Decision and scope

Publish a non-root Linux image for amd64 and arm64 from the checksummed
release archives. Run `serve --in-memory --no-identity --workbench-listen
0.0.0.0:18010` in the image. Publish **only** `127.0.0.1:10010:18010`.
The existing admin socket stays on loopback inside the shared network
namespace. Leave the native defaults alone.

The extra listener serves only the UI and the APIs its screens use.
Use the [shared Host and Origin checks](0017-check-host-and-origin-on-admin-listeners.md).
The browser port can be remapped, but it accepts only loopback names
and addresses. Only the private admin listener accepts extra names from
`--allow-admin-host`. It checks its bound port except for the runtime's
health probes without an Origin.

Keep the mutation header and loopback-only explorer targets. Keep
registration, environment export, the token issuer and other admin
routes off the browser listener. Reject requests that would proxy back
to either host listener, even via a product alias.

The container can't enforce the host's port mapping. Ship a loopback-only
[Compose example](../workbench-container.md) and use a private network with
trusted containers only. A Host header isn't authentication. A process
sharing the namespace can access the full admin API.

## Alternatives and consequences

`--ui-allow-remote` permits a non-loopback UI bind and relaxes the UI
assets' own Host check. It does not disable the shared admin Host or
Origin checks. Pairing it with `--bind 0.0.0.0` would put the entire admin
API on the container network, not just the routes the browser needs.
The [Compose proxy](../../examples/git-explorer/README.md) works
but needs another image and a second list of routes to maintain.
An official image makes us responsible for rebuilding and signing it.

## Verification criteria

Verify both image architectures, provenance and archive checksums. On
Docker and Podman, open the UI from the host, push a local commit and
read its diff. Check that a foreign Host, an unmarked write, a remote
explorer target, `/env` and `/discovery/register` all fail. Confirm
registration still works inside the shared namespace and that the host
publishes no port on a LAN address.

## Rollout and rollback

Keep the proxy option until the image passes those checks. Pin the verified
image digest in Compose. To roll back, restore the proxy and previous host
archive without deleting product volumes. A manual Release run checks both
architectures but never publishes. Only a stable tag promotes the tested
digest to `latest`, after the GitHub Release succeeds. Registry publication
and signed image provenance cannot be verified by a preview.
