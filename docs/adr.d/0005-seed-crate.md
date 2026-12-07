# ADR-0005: Extract the seed loading and payload crate

- **Status:** Accepted

## Context

[ADR-0002](0002-extract-service-independent-platform.md) lists seed after
clock, runtime, trace and faults. The [specification](../specs/azuniverse.md)
asks for generic TOML loading, a schema owned by each product, and
idempotent application.

Azuifer's seeding mixes product-neutral mechanics with Storage meaning:

- `config/file.rs` reads at most 16 MiB of TOML and reports parse errors by
  byte offset, without echoing content.
- `seed/fixtures.rs` reads fixture payloads as inline text or as a file
  relative to the configuration directory. Each path component must be
  portable: no traversal, drive letters, wildcards or Windows device names.
  `store/guard.rs` refuses symbolic links and Windows reparse points at
  every component, and the canonical file must stay under the canonical
  root.
- Payloads are capped at 4 MiB each, 16 MiB in total and 1,024 items; empty
  items still count.
- `seed.rs` creates absent resources at startup and logs existing ones as
  preserved, leaving their state untouched.

Container, queue, table, share, metadata and tag rules are Storage
semantics and stay in Azuifer.

## Decision and scope

Add `crates/azuniverse-seed`, depending only on `serde`, `toml` and `base64`:

- `parse_seed_str<T>` and `load_seed_file<T>(path, max_bytes)` deserialize
  into the product's schema. `DEFAULT_MAX_SEED_FILE_BYTES` is 16 MiB.
  - The file's declared size is checked before reading, and reading stops at
    one byte past the limit.
  - `SeedError` is structured and reports TOML problems by byte offset only.
- `PayloadSource` covers inline text, inline base64 and a relative file.
  `PayloadSpec` is a TOML table that must name exactly one source.
  `PayloadReader` reads a source while enforcing the budgets, with
  `PayloadLimits` defaulting to Azuifer's values. Its `charge` method lets a
  product count payloads it builds itself, such as message bodies.
- File payloads use Azuifer's portable-component, link-refusal and
  containment checks unchanged.
- `SeedApplier` is the product's apply step. `apply_all` runs it over the
  entries and returns an `ApplyReport` counting `Created`, `Unchanged` and
  `Skipped` outcomes. It stops at the first failure with an `ApplyError`
  giving the failing index and the outcomes so far.
  - An implementation creates only absent entries and never overwrites
    existing ones.
  - The trait's future has no `Send` bound, so async and non-`Send` stores
    both fit.

Additions not in Azuifer:

- inline `content_base64` payloads, which the specification and governor
  requested
- the requirement that a fixture names exactly one source, now covering
  three source fields
- the outcome and report types, which make Azuifer's idempotency observable
  instead of only logged.

No product changes. Azuifer's seed export and fixture schemas are out of
scope.

## Alternatives and consequences

- A generic per-service seed model would move Storage semantics into the
  platform. Rejected.
- A sync-only apply trait would make async products block. A `Send`-bound
  future would rule out single-threaded stores.
- Following links that resolve inside the root would allow more layouts,
  but a link could be retargeted between the check and the open.
  Azuifer's blanket refusal is kept.
- Treating entries as whole-document transactions: Azuifer applies entries
  in order and stops on the first error. The report makes the partial
  progress visible, and rerunning is safe because creation is idempotent.

Each product still converts its raw entries and maps its own errors. A
duplicate-name check appears six times in Azuifer and is a candidate helper
once a second product needs it.

## Verification criteria

- The four Cargo gates and the repository audits pass locally and in
  [repository CI](../../.github/workflows/ci.yml) on Linux, macOS and Windows.
- Tests show:
  - product schemas parse, and invalid TOML and `deny_unknown_fields`
    violations report offsets without echoing values
  - files over the limit are refused, as are missing, non-UTF-8 and
    directory inputs
  - inline text and base64 work, and invalid base64 is refused
  - exactly one payload source is required
  - nested relative files load
  - empty, `..`, `./`, absolute Unix, absolute Windows, UNC, trailing-slash,
    device-name and trailing-dot paths are refused without charging the
    budget
  - missing files, directories and file parents are refused
  - links are refused at the leaf and in a parent: symlinks on Unix, and a
    directory junction on unprivileged Windows
  - the per-payload, total and count budgets hold, including Azuifer's
    four-times-4-MiB case
  - a second apply creates nothing, reports `Unchanged` and preserves a
    client's edit
  - a failing apply reports its index and partial counts.
- No public type names a Storage, Key Vault or other service concept.
- Evidenced downstream: `monk-eee/azuifer` (ADR-0083 Track B / `=0.2.0`) and
  `monk-eee/azcipher` (`=0.2.0`) both consume `azuniverse-seed` from crates.io.

## Rollout and rollback

Merge after the earlier extraction PRs, tag, and adopt in Azuifer through its
own ADR and exact pin. Until then no consumer is affected. Roll back by
reverting this change. A product restores its previous pin and in-tree code.
