# ADR-0032: Replay documented commands in every product

- **Status:** Accepted

## Context

[ADR-0028](0028-replay-documented-commands.md) replays the commands Azuniverse's
own pages show against its build. It doesn't reach the products. A 2026-12-31
audit found that none of the six replays its docs: their 139 shell examples have
no recorded output, and nothing compares them with the product. The drift that
ADR-0028 found in Azuniverse shows up in the products too. That day alone:
- Azforge's guide said it wasn't on Homebrew, although the family tap had served
  it since 0.1.4.
- Azbus and Azcrate told maintainers to publish with a token that no longer
  existed.
- Two of Azcipher's accepted ADRs still tell users to turn off the SDK's
  challenge check.

[`scripts/replay-docs.py`](../../scripts/replay-docs.py) can't serve a product as
it stands. It builds only the `azuniverse` binary, runs only `azuniverse` and
`curl`, and learns ports only from the host's `admin:` and `identity:` lines,
which it maps to `10010` and `10011`.

## Decision and scope

Each product replays the commands its pages show against its own workspace build,
in its own CI, on every operating system it checks. ADR-0028's contract applies
unchanged:
- the `<!-- replay -->` marker before a `console` block;
- the `$ ` command grammar with `[..]` and `...`;
- loopback-only `curl` with no shell;
- a fresh directory and environment for each block;
- the fixed list of normalisations;
- a unified diff and exit 1 for any mismatch.

**One implementation.** Azuniverse's script stays the only copy. It reads an
optional `replay.toml` from the repository root (stdlib `tomllib`). The file names
the product binary and its Cargo package. It also maps each port the product
announces to the registered port the page shows, using a pattern for the line
that announces it. The script also removes that product's environment prefix.
Without the file, the script behaves exactly as it does now for Azuniverse.

**Distribution.** Products run it from Azuniverse pinned to a full commit SHA, not
a branch:
- in CI, through a composite action at `.github/actions/replay-docs`;
- locally, with `uv run` on the pinned raw URL.

A product never copies the script, so a fix lands once and each product takes it
by moving its pin.

**Scope.** A product marks at least its version, help, and an in-memory `serve`
with its readiness probe. It marks more as reviewers choose. Blocks that install
software, use a shell, reach the network or need another product stay unmarked,
as in ADR-0028. A product bug that a replay exposes is fixed on its own merits;
pages are corrected, never the product bent to a page.

## Alternatives and consequences

- **Amend ADR-0028.** Rejected: ADR-0028 is Accepted for Azuniverse's own pages,
  and extending a record after acceptance blurs what was decided and verified when.
- **Copy the script into each product.** It would be simpler to run, but six copies
  drift apart. That is the problem this record exists to stop.
- **A Rust crate or binary.** It would add a published package and an MSRV for
  docs tooling, which the family keeps in stdlib Python.
- **Cost.** Each product's CI gains a few seconds after its build. Product CI now
  depends on a pinned Azuniverse commit for tooling only, never for runtime code.

## Verification criteria

- `scripts/test_replay_docs.py` covers the configuration offline. A `replay.toml`
  naming another program runs only that program and `curl`. Its announced ports map
  to the registered ports it lists, and an unlisted port stays unchanged. An unknown
  key or a missing binary is an error with exit 2. Without the file, every existing
  case passes unchanged.
- `python scripts/replay-docs.py` still exits 0 on Azuniverse `main`.
- In each product that adopts this, the CI step replays at least the three required
  blocks on Linux, macOS and Windows. Changing one expected line, for example the
  version, makes that step fail with a diff naming the page and line.
- No product repository contains a copy of `replay-docs.py`.

## Acceptance

Accepted on 2027-01-02. Every criterion is met:

- **One implementation:** `scripts/test_replay_docs.py` covers `replay.toml` offline,
  Azuniverse's own replay is unchanged, and on 2027-01-02 no product repository
  contained a copy of `replay-docs.py`.
- **Every product:** each replays its version, help and in-memory `serve` blocks
  with the composite action pinned to `242d415` on Linux, macOS and Windows:
  Azcipher ([monk-eee/azcipher#76](https://github.com/monk-eee/azcipher/pull/76), the pilot),
  Azbus ([monk-eee/azbus#57](https://github.com/monk-eee/azbus/pull/57)),
  Azguard ([monk-eee/azguard#49](https://github.com/monk-eee/azguard/pull/49)),
  Azuifer ([monk-eee/azuifer#341](https://github.com/monk-eee/azuifer/pull/341)),
  Azforge ([monk-eee/azforge#87](https://github.com/monk-eee/azforge/pull/87)) and
  Azcrate ([monk-eee/azcrate#40](https://github.com/monk-eee/azcrate/pull/40)).
  Azcrate's `serve` block checks only `/healthz`, because `/readyz` reports 503
  without an upstream registry.
- **A changed line fails:** the first Azguard and Azcrate runs failed with a diff
  naming the page and line, because their listeners printed to standard error
  rather than the standard output the pages showed. The products were fixed
  ([monk-eee/azguard#49](https://github.com/monk-eee/azguard/pull/49),
  [monk-eee/azcrate#41](https://github.com/monk-eee/azcrate/pull/41)); the pages were not bent.

Azredit, a Redis fork, has no Azuniverse host binary to replay; it compares
itself with recordings from a real Azure cache instead.

## Rollout and rollback

1. Azuniverse generalises the script, adds the configuration tests and the
   composite action. Its own replay is unchanged.
2. Azcipher pilots it.
3. Azforge, Azbus, Azcrate, Azguard and Azuifer each follow in their own PR, with
   their own marked blocks. Azuifer has five services and may take more than one.

Each product's adoption is recorded in its changelog. To roll back, a product
removes its CI step; the markers are comments and can stay. The Azuniverse
script keeps working without `replay.toml`.
