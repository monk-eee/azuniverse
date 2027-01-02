# Contributing to Azuniverse

Start with [onboarding](ONBOARDING.md), the [platform specification](docs/specs/azuniverse.md)
and [engineering rules](AGENTS.md). Azuifer is the convention model, not a
template for importing storage behavior. Participation follows the
[Code of Conduct](CODE_OF_CONDUCT.md).

## Design and review

- Read the [ADR index](docs/adr.d/README.md). Draft a bounded proposal for a
  material boundary, protocol, persistence, security or distribution decision;
  editorial changes do not need a new ADR.
- Open focused PRs against `main`. Explain the problem, source evidence,
  solution choice, relevant decisions and validation. State what is unverified.
- Use conventional commit subjects, such as `docs: describe clock extraction`
  or `fix: preserve clock advancement boundaries`. The planned release process
  derives changes from commits, not PR titles.
- Use `git commit --signoff` only for contributions you can certify under the
  [Developer Certificate of Origin](https://developercertificate.org/).
  Contribute only material you can publish under `MIT OR Apache-2.0`.
  Retain source attribution for extracted or adapted code.
- Use [private reporting](SECURITY.md) for security issues, not public PRs.

## Validation

Current tooling uses Python 3.11+ and the standard library. Run from the
repository root in an isolated environment. For example, with uv:

```sh
uv run scripts/audit-docs.py
uv run scripts/audit-file-size.py
uv run scripts/audit-packages.py
uv run scripts/test_audits.py
```

Or create a virtualenv with `python -m venv .venv`, activate it using your
shell's normal activation command, and run:

```sh
python scripts/audit-docs.py
python scripts/audit-file-size.py
python scripts/audit-packages.py
python -m unittest discover -s scripts -p "test_*.py"
```

No packages are needed for these checks. They run on Linux and Windows for
pull requests, and on [macOS at night](#mac-checks), in [CI](.github/workflows/ci.yml). The docs audit checks local links, heading
anchors, case-sensitive paths and ADR index/status consistency, not external
URL availability or the truth of every architectural claim.

For comparison against an available Git base, add `--base origin/main` to
the file-size command. It reports growth in files in the watch band as
informational output; 2,000 lines remains a hard failure. Without a base, the
command explicitly reports that growth comparison was not evaluated.

In a Git checkout, install [pre-commit](https://pre-commit.com/) into an
isolated tooling environment, then run `pre-commit install` and
`pre-commit run --all-files`. The [local hooks](.pre-commit-config.yaml) use
pre-commit-managed Python environments and run the same audits and tests.
Git metadata is required for pre-commit, but not for the direct commands.

The Cargo workspace uses the [pinned toolchain](rust-toolchain.toml); rustup
installs it on first use. Run the Rust gate from the repository root:

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace --all-features
cargo deny --all-features --locked check
```

For [determinism lint](docs/adr.d/0023-enforce-injected-time-randomness-and-configuration.md)
changes, also run the fixture from a source checkout with Clippy installed:

```sh
cargo test --locked -p azuniverse-testkit --test disallowed_methods -- --ignored
```

Linux CI runs the fixture explicitly. Ordinary workspace and packed release
tests do not invoke a compiler from inside a test binary.

[CI](.github/workflows/ci.yml) runs formatting, Clippy, and tests on Linux
and Windows, Clippy on an Apple silicon Mac, and the full checks on [macOS at night](#mac-checks), plus `cargo-deny` and LLVM coverage (`coverage.lcov`) on
Linux through the [reusable Rust workflow](.github/workflows/rust.yml). Run
`cargo llvm-cov --workspace --all-features --locked` locally to inspect
coverage. A newer push to a PR cancels that PR's older checks only. [Nightly quality](.github/workflows/quality.yml) runs scoped
`cargo-mutants` (`--shard 0/1`), and [Release](.github/workflows/release.yml)
verifies and packages release bundles. The Rust tests also run on Apple silicon
before a release. Documentation-only changes do not need a
Rust installation.

### Docs replay

Pages show what `azuniverse` prints, and the
[docs replay](scripts/replay-docs.py) checks that the build still prints it
([ADR-0028](docs/adr.d/0028-replay-documented-commands.md)). It builds the
host with Cargo, then runs each marked block in a fresh temporary directory
with its own loopback ports:

```sh
uv run scripts/replay-docs.py
```

Add `--binary <path>` to replay an existing build, name Markdown files to
replay only those, or add `--check` to validate the markers without running
anything. A mismatch prints a unified diff of the page and the build and exits 1.

To mark a block, put `<!-- replay -->` on the line before its `console` code
fence. Each line starting `$ ` is a command, and the
lines after it are what it prints. Only `azuniverse` and loopback `curl`
commands run, without a shell. A command ending in ` &` runs in the background
until the block ends, and its output is what it prints up to `ready`. Use
`[..]` for any text within a line and a line of `...` for any number of lines.
Before comparing, the replay changes only the block's ports to `10010` and
`10011`, its temporary directory to `<run>`, `azuniverse.exe` to
`azuniverse`, the workspace version to `[version]`, and durations such as
`12ms` to `[duration]`. Mark only blocks that need no products, network or
shell. When the replay disagrees with a page, correct the page, not the
product. CI runs the replay after the Rust tests on every system it checks.

#### Replaying a product's pages

Products run this script from Azuniverse, pinned to a full commit SHA, and never
copy it ([ADR-0032](docs/adr.d/0032-replay-documented-commands-in-every-product.md)).
To adopt it, add a `replay.toml` at the product's repository root:

```toml
program = "azcipher"          # the only program besides curl that runs
package = "azcipher-server"   # the Cargo package to build
bin = "azcipher"              # optional; defaults to program
env_prefix = "AZCIPHER_"      # stripped from each block's environment
host_subcommands = ["serve"]  # optional; these get every listed flag set to 0
# ready = '^ready$'           # optional; the line that marks a background host ready

[[ports]]
port = 10020                  # the registered port the pages show
announce = '^azcipher data plane: https?://[^:/]+:(\d+)/?$'  # the line the host announces it on
flag = "--port"               # the flag the replay sets to 0

[[ports]]
port = 10021
announce = '^azcipher admin: http://[^:/]+:(\d+)/?$'
flag = "--admin-port"
unless = "--no-admin"         # optional; a flag that turns this listener off

[[routes]]                    # optional; give a client subcommand the host's URL
subcommand = "env"
flag = "--admin-url"
port = 10021
```

Without `ready`, a background host is ready once it has announced every port
it opens (all listed ports except those its `unless` flag turns off). Its
output is what it printed up to and including that line. `ready` is matched
from the start of the line. Names such as `azcipher.exe` or `azcipher.EXE`
print as `azcipher`, and a relative `--binary` is resolved before blocks run.

An unknown or missing key, or a binary that can't be found, exits 2. Mark
`console` blocks with `<!-- replay -->` as above, then add a CI step after the
build on each system:

```yaml
- uses: monk-eee/azuniverse/.github/actions/replay-docs@<full-commit-sha>
  with:
    binary: target/debug/azcipher  # optional; without it the action builds
```

The action also takes `path` (the product checkout, default `.`) and `config`
(default `replay.toml`). Locally, from the product's root:

```sh
uv run https://raw.githubusercontent.com/monk-eee/azuniverse/<full-commit-sha>/scripts/replay-docs.py --repo-root .
```

Without `replay.toml`, the script replays Azuniverse's own pages as before.

## Family table

[`docs/family.toml`](docs/family.toml) is the single home for the
[`az*` family table](README.md#the-az-family): each product's latest release,
its crates.io, archive and image availability, and the Azuniverse versions it
pins at that release. The README table between the `family-table` markers is
generated from it. Don't edit the generated block by hand.

Product READMEs link to this generated table instead of copying sibling
versions. Each lists the family without versions (product, Azure service,
default ports and role) and points to the table for current releases and pins,
so a release in one repository doesn't make six others stale. A product still
states its own release, and keeps a sibling version only as test evidence, such
as the Azguard release a test ran against.

An offline test fails when the README block differs from the data, or when the
README, the local stack guide, the Workbench container guide, the local stack
example or the host and UI crate READMEs name a product version other than its
latest release, in a link, image, action or prose such as `Azbus 0.2.1`. A
version followed by "or newer" is a minimum and isn't checked. When a page
names an older release on purpose, such as the release a test was run with,
add a `[[tested]]` entry with a `why` to `docs/family.toml`; the test fails once
the page stops naming it. The Git Explorer example pins a tested Azforge image
by digest instead, so the same test checks that its README names the version in
its `compose.yaml`:

```sh
cargo test -p azuniverse --test family_table
cargo test -p azuniverse --test family_table -- --ignored   # rewrite the README block and versions
```

After a family release, update only `docs/family.toml` and run the offline
rewrite command above. Check that the generated examples still work and review
the diff. The optional online refresh can populate the data from GitHub
releases, tagged manifests, crates.io, the Homebrew tap and GHCR:

```sh
GH_TOKEN=$(gh auth token) uv run scripts/refresh-family.py
```

The refresh needs network access, so it never runs as part of the ordinary
checks. It keeps the hand-written fields (titles, services, surfaces, ports and
the `crate` name) and the `[[tested]]` entries, and writes `main_pins` only
when a product's `main` pins differently from its release. `GH_TOKEN` is
optional but avoids GitHub's anonymous rate limit.

A product whose Azuniverse requirements aren't in its root `Cargo.toml`, such
as Azredit's token checker, names that file in `manifest`. A product that has no
tagged release yet carries `unreleased = true`: the table says "Not released
yet" and shows its `main` pins, and the version checks skip it. When it
releases, the refresh fails until you remove the flag.

## Mac checks

Macs are scarce, so neither pull requests nor merges run the full Mac checks. They
only run Clippy on an Apple silicon Mac, so code that only macOS compiles is still
linted. A change that breaks macOS otherwise shows up the next night or in a release preview:

- **Every night** they run on `main`, but only if its newest commit hasn't passed them
  yet. If they fail, hang or never get a Mac, an issue opens automatically.
  Cancelling a run by hand doesn't open one.
- **A release preview** runs the Rust checks on the exact commit to release.

Run them before merging if you change:

- how files or folders are read, written, renamed, locked or deleted
- paths, links or temporary folders
- HTTPS, certificates or keys
- starting or stopping processes
- signals, sockets, pipes or shutdown

To do that, add the `mac` label to the pull request before your next push. The
label keeps the Mac checks on until you remove it. To test a branch without
pushing, run `gh workflow run ci.yml --ref your-branch` and link the run in the
pull request.

## Extraction review

An extraction PR must show unchanged product behavior: fixtures, old persisted
data, help, flags, ports and benchmarks. Link both repositories' reviewed
changes, exact version/tag and rollback path. Never combine a persistence
implementation upgrade with its extraction.

Keep the [spec](docs/specs/azuniverse.md), ADRs, support claims and actual code
consistent. Proposed work must remain labelled proposed until reviewed and
merged. Report tests actually run and any environmental limitations.
