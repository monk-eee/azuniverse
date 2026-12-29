# Azuniverse family principles

These principles decide design, triage requests and review changes across the
Azuniverse family: the platform in this repository and every `az*` product
built on it. They are listed in priority order. When two principles conflict,
the lower number wins. Each principle states why it exists, when it may bend,
and one yes/no test question that a reviewer, maintainer or agent asks of a
change. [ADR-0022](adr.d/0022-adopt-family-principles.md) records their
adoption; the [specification](specs/azuniverse.md) and
[agent instructions](../AGENTS.md) hold the detailed rules that apply them.

A product's own repository may add principles below these for its service. It
does not reorder or weaken them.

## P1: Stay local by default

Every listener binds to loopback unless a person passes a flag that says
otherwise. No product or platform crate makes an outbound call, needs a cloud
account or real credential, or returns a URL that points at real Azure, unless
a person configures that target. Nothing changes outside the product's own
data directory: the host trust store, DNS and global tool configuration stay
untouched unless a person runs a command that names the change.

**Why:** A local test double that can reach production, leak a credential or
quietly change the machine is a liability.

**When it may bend:** Only by explicit opt-in that names the change, such as
`--bind`, `--ui-allow-remote`, an outbound integration target, or a remote
JWKS URI. Exporting the local CA writes a file; trusting it remains the
person's own action.

**Test:** With outbound traffic blocked and default flags, does the change
behave identically and leave the machine unchanged outside the data directory?

## P2: No telemetry leaves the machine

Family code sends no telemetry, usage data, crash reports or diagnostics to
any destination it chooses, by default or through any built-in endpoint. Logs,
traces, metrics and request logs stay on the machine, where the admin API and
Workbench show them. Log output goes only where the operator points it.

**Why:** Developers and agents feed the emulators unpublished code, data and
tokens. Privacy must not depend on every user's configuration, including CI
runs that nobody watches.

**When it may bend:** Never for a destination the project chooses. An operator
may direct log output, such as an OpenTelemetry destination, to an address
they configure; it is off until they do, and sanitizers still run first.

**Test:** With outbound traffic captured during a default run, does family code
try to send any data off the machine?

## P3: Support only proven behaviour

A product supports only behaviour that a released Azure client has been shown
to exercise successfully against it. An unsupported operation fails with an
error that names the operation; it never returns a fake success. Each
product's conformance table lists what has been observed working and cites
the evidence, such as a cassette, a differential run or a named test.
Compatibility claims stay scoped and belong to the product that makes them.

**Why:** Developers rely on their tests. A fake success hides the bug the test
exists to find; a clear failure does less harm.

**When it may bend:** Never. When full behaviour costs too much, the scope
shrinks and the conformance table says so.

**Test:** Could a client get a success response for something the product
does not actually do?

## P4: Work with the clients customers ship

Applications use released Azure SDKs, MSAL and the Azure CLI exactly as
published, configured only through documented options. No patched SDK, no
wrapped credential, no bypassed authentication flow. The family never asks an
application to change its code, and never asks for code that turns off or
weakens a security check that production keeps on, such as HTTPS enforcement,
token or certificate validation, or Key Vault's
[`DisableChallengeResourceVerification`](https://learn.microsoft.com/en-us/dotnet/api/azure.security.keyvault.secrets.secretclientoptions.disablechallengeresourceverification),
even behind a flag. A client option that only code can set counts as code. A
documented setting outside the code, such as an environment variable or
configuration file used only in the test environment, is acceptable, because
the shipped application does not change. A client the family cannot serve as
shipped is a gap, recorded in the product's conformance table.

**Why:** The emulators exist to test the customer's real code path. Code that
can turn off a security check ships with the application, flag and all.

**When it may bend:** Not for convenience. Relaxing an emulator's own
server-side checks, such as identity validation modes, is not covered here: it
leaves client code unchanged, and its documentation states the default.

**Test:** Does the application need any code, package or code-only client
option it would not ship to production, and can that code turn off or weaken a
security check?

## P5: Evidence decides

A change is done when a check that could have failed passes against the built
artifact through the interface its users use: the real binary, its wire
protocol, its exit status and persisted state. Finding expected text in
source, configuration or documentation does not prove behaviour. A merged
package, a green docs check or an agent's claim is not evidence that a
downstream integration works. A skipped or missing check stays visible as
missing; it is never reported as passed.

**Why:** Agents and people both satisfy the shape of a task without doing the
grounding work. Only checks against the real artifact catch that.

**When it may bend:** Never. A documentation-only change runs the link,
anchor and ADR audits instead, and claims no behaviour.

**Test:** Could someone say this change works, or merge it, without a check
that exercises the built artifact and could have failed?

## P6: Products run alone and opt into integration

Every product runs as a single binary with no Azuniverse process running.
Products pin exact platform releases and upgrade in a deliberate change.
Products depend on the platform, never on each other's implementation.
Cross-product calls use real Azure protocols, such as HTTP with a bearer token,
never shared memory or private APIs, and every integration is opt-in. Flags,
ports, help text and persisted data stay stable across platform upgrades.

**Why:** Separate products evolve and release independently. A hidden
dependency makes one product's release break another's users.

**When it may bend:** The optional host may launch and discover products
together, but only through the same public protocols and admin routes a
person could use.

**Test:** Does every affected product still build, start and pass its tests
alone, and does any integration use only a real Azure protocol that a person
turned on?

## P7: No service logic in the core

Platform crates know nothing about blobs, secrets, queues or any product
operation. A type, route or rule that names a service belongs in that
service's product.

**Why:** Shared code that knows one service's semantics couples every product
to it, and the platform stops being a platform.

**When it may bend:** Contracts several services share at the protocol level,
such as bearer challenges, Event Grid envelopes or request IDs, belong in the
platform when products' semantics agree.

**Test:** Does any platform change mention or depend on a specific Azure
service's resources or operations?

## P8: Tests control every input

A test controls every input that can change its outcome: its requests, its
starting state, and each ambient condition, including time, randomness,
faults, latency and identity. Time comes from an injected clock, fault rules
take a seed, and identities come from a seed file or the local issuer. Code
reads ambient values only at a startup or configuration seam, or in the
clock's system implementation.

**Why:** A test double exists to make failures reproducible.

**When it may bend:** Real elapsed time is allowed for process timeouts and
network waits, kept separate from the emulated clock.

**Test:** Can a test set every ambient condition that affects this behaviour,
and does a repeated run with the same inputs give the same result?

## P9: Extract, don't invent

Code moves into the platform only after it exists and works in a product.
Generic helpers follow the rule of three; the clock, runtime and identity
contracts are designed up front because every product needs them. Extraction
preserves product behaviour and never combines with a rewrite.

**Why:** Proven code carries its edge cases. Invented abstractions carry
guesses, and every product pays for them.

**When it may bend:** A new platform contract may start without a product
implementation when an accepted ADR names the products that need it.

**Test:** Which working product code does this platform change come from, or
which accepted ADR justifies designing it first?

## P10: Same flags, same meaning

A flag, admin route, error or default means the same thing in every product,
and behaves the way a person who knows Azure and the other products expects.

**Why:** A surprise costs attention and leads to wrong conclusions, especially
when several products run together.

**When it may bend:** When the expected behaviour would break a higher
principle, such as a fake success, the higher principle wins and the error or
documentation states the difference.

**Test:** Would a person who knows another family product predict this
behaviour without reading this product's documentation?

## P11: Maintainable code

Code is easy to read, test and change: focused functions, small interfaces,
separate parsing, domain rules, persistence and HTTP mapping, few dependencies
each with a stated purpose, and one implementation per concept where semantics
agree. The mechanical rules live in the [agent instructions](../AGENTS.md).

**Why:** Every abstraction and dependency is something to review, patch and
audit, in this repository and in every product that pins it.

**When it may bend:** Fidelity that
[Support only proven behaviour](#p3-support-only-proven-behaviour) or
[Work with the clients customers ship](#p4-work-with-the-clients-customers-ship)
requires may add code, with the reason stated in the change.

**Test:** Can a maintainer explain why each dependency and abstraction is
there, and does any concept now have two implementations?

## P12: Fix causes, not symptoms

When something fails, find out why and change the cause. A retry, extra check
or workaround that stops the failure from showing does not fix it.

**Why:** Workarounds pile up on each other, and the defect stays underneath.

**When it may bend:** A safeguard may land first when a failure blocks other
work. Its change links the issue for the real fix, which stays open until the
cause is fixed.

**Test:** After this change, does the failure still happen, with a safeguard
catching it each time?

## Example conflicts and resolutions

| Conflict | Resolution |
| --- | --- |
| The .NET Key Vault clients check that a challenge's resource matches the vault host, and fail against a local address. `DisableChallengeResourceVerification` turns the check off, but only code can set it ([P4](#p4-work-with-the-clients-customers-ship) against convenience). | P4 wins. No sample, test or documentation sets the option, even behind a flag. The product makes the check pass with the client as shipped, for example by serving the vault at a host name covered by a local CA certificate, and records any client it cannot serve in its conformance table. |
| SQLite persistence keeps data across restarts ([P6](#p6-products-run-alone-and-opt-into-integration)), while tests want a fast, clean reset ([P8](#p8-tests-control-every-input)). | Both modes stay. `--in-memory` gives disposable state for tests, `reset` clears state, and disk persistence remains the default for development. Persisted data is a compatibility contract, so speed never drops it; reset time is measured with `azuniverse-bench`. |
| Outbound integrations, such as remote JWKS, event delivery or cross-product calls ([P6](#p6-products-run-alone-and-opt-into-integration)), against staying local ([P1](#p1-stay-local-by-default)). | P1 wins by default. Each integration is off until a person names its target, and uses a real Azure protocol. |
| Operators want logs in their own collector ([P2](#p2-no-telemetry-leaves-the-machine)). | Log destinations are off by default and only the operator chooses one. The family ships no built-in endpoint, and sanitizers run before any write. |
| Running products side by side against one shared test time ([P6](#p6-products-run-alone-and-opt-into-integration) and [P8](#p8-tests-control-every-input)). | Products keep their own clocks. The host forwards clock changes only to registered products; a test that needs shared time sets each product's clock explicitly. |
| Full service fidelity ([P3](#p3-support-only-proven-behaviour)) against small, maintainable products ([P11](#p11-maintainable-code)). | Fidelity covers the operations in the conformance table. Everything else returns a named unsupported error. |
| A lenient identity validation mode, such as `basic`, against working with shipped clients ([P4](#p4-work-with-the-clients-customers-ship)). | No conflict: the client code is unchanged. The mode is documented with its default, and `jwks` validation remains available for tests that need it. |
