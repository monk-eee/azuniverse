# ADR-0028: Replay documented commands against the workspace build

- **Status:** Accepted

## Context

Azuniverse's pages show what `azuniverse` prints, and those examples were
written by hand. They had drifted from the product. The README told readers
to run `azuniverse env --shell sh` and listed `zsh` and `fish`, but the host
accepts only `bash`, `powershell`, `cmd` and `dotenv` and exits 2 for
anything else. It also exported the CA from `./data` right after starting the
host with `--in-memory`, which leaves nothing in `./data`, so the export fails
with `could not read ./data`. Version claims in tables also lag the manifest.
Writing the first replay found a product gap as well: on Windows a relative
`--location` reached `SSL_CERT_FILE` and `/status` as a relative path, which
means a different file once a client runs from another directory, while Linux
and macOS print an absolute one. The CA now makes the path absolute on Windows
too, so a page shows the same output on every system.
The nightly [docs test](../../.github/workflows/docs-test.yml) follows the
released products, so it can't catch a page that disagrees with the code on
`main`.

Azure Double's factory has a "Replay demonstrations" step: it runs each
command a page shows in a `console` block against the accepted build and
compares the page with what the build printed, so a page's output comes from
the product, not from its author. Azuniverse takes the idea, not the code.

## Decision and scope

[`scripts/replay-docs.py`](../../scripts/replay-docs.py), stdlib-only Python
like the other repository tooling, replays marked blocks:

- **Opt-in marker.** A block is replayed only when the line before its
  `console` code fence is `<!-- replay -->`. The comment doesn't render,
  so the page reads the same, and an unmarked block is never run. A marker on
  any other fence is an error.
- **Grammar.** A line starting `$ ` is a command; the lines after it, up to the
  next command, are its expected output. `[..]` matches any text within a line
  and a line of `...` any number of lines. A command ending in ` &` runs in the
  background until the block ends, and its output is what it prints up to its
  `ready` line.
- **Allowed commands.** Only `azuniverse`, which runs the workspace build, and
  `curl`, with a few read-only flags and loopback URLs only. Commands are split
  with `shlex` and run without a shell; pipes, redirection, `&&`, `;` and
  variable expansion are refused. Proxy variables are removed so `curl` can't
  leave the machine.
- **Isolation.** Each block runs in a fresh temporary directory, which is also
  its working directory and temporary folder, without inherited
  `AZUNIVERSE_*`, `RUST_LOG` or proxy variables. `serve` and `up` bind
  ephemeral loopback ports (`--admin-port 0`, `--identity-port 0`) unless the
  page names its own, and the replay learns them from the `admin:` and
  `identity:` lines the host announces. Later `curl` commands may name only
  `10010` or `10011` and reach that host, and `env` gets its admin URL; a
  command that needs a port no earlier host announced is refused. The block's
  processes are stopped and its directory removed afterwards.
- **Normalisations, and only these.** The block's ports become the registered
  ports they replace (`10010`, `10011`); the temporary directory becomes
  `<run>` with `/` separators; `azuniverse.exe` becomes `azuniverse`; the
  workspace version from `Cargo.toml` becomes `[version]` on both sides; and a
  duration such as `12ms` becomes `[duration]` on both sides. A different
  version written on the page stays a mismatch.
- **Result.** For each mismatching command, a unified diff of page and build
  plus the exit status; any mismatch, failing command or missing `ready` exits
  1, and a malformed block exits 2. Without `--binary`, the script runs
  `cargo build --locked -p azuniverse --bin azuniverse` and uses the reported
  executable. `--check` only validates the markers.

The marked blocks cover version, help, `serve --in-memory` health probes,
environment export and the CA export shape. The
[reusable Rust workflow](../../.github/workflows/rust.yml) runs the replay after
the tests on every operating system it checks. Product behaviour is never
changed to make a page pass; pages are corrected instead. A product bug that a
replay exposes is fixed on its own merits, with its own regression test.

## Alternatives and consequences

- **A Rust integration test in the host crate.** It would run under
  `cargo test`, but it would add Markdown parsing to the product's test
  sources, and the repository already keeps docs tooling in stdlib Python with
  offline tests.
- **Replay every `sh` block.** Most of them install software, launch products
  from `PATH`, use a shell, or reach the network, so an opt-in marker keeps the
  check hermetic. Unmarked blocks can still drift; a reviewer decides what to
  mark.
- **A fence info string such as `console replay`.** Some renderers drop the
  highlighting for an unknown info string, so the marker is a comment.
- **More normalisations.** Each one hides a class of drift, so the list is
  fixed here, and a page uses `[..]` for anything else that varies, such as an
  OS path separator.

The host picks its own ports, so parallel blocks and other programs can't
race the replay for them. The check takes a few seconds after the build,
which CI already has.

## Verification criteria

- [`scripts/test_replay_docs.py`](../../scripts/test_replay_docs.py) runs
  offline and fails if: an unmarked block is replayed; a marker on a non-console
  fence, an unclosed block, a program other than `azuniverse` or `curl`, shell
  syntax, a non-loopback URL or an unknown `curl` flag is accepted; a
  normalisation outside the list applies (`1.2.30` and an unrelated port stay);
  `[..]` crosses a line; a drifted page passes, or fails without a unified
  diff; a command exiting non-zero passes; a background process isn't read
  up to `ready`; a `curl` or `env` runs before a host announced its port; or a
  host that doesn't announce a port it was moved to passes. Those tests run
  real processes, with Python standing in for the host.
- `python scripts/replay-docs.py` exits 0 on `main`; changing an expected line
  in a marked block, such as `azuniverse [version]` to `azuniverse 0.3.0`,
  makes it exit 1 with a diff naming the page and line.
- On Windows, the host test
  `a_relative_location_is_reported_as_an_absolute_certificate_path` fails if
  the CA keeps a relative `--location` relative in `/status` or `env`.

## Acceptance

Accepted on 2026-12-31. `scripts/test_replay_docs.py` covers every listed failure
offline, including a drifted page failing with a unified diff. The
[reusable Rust workflow](../../.github/workflows/rust.yml) replays the marked blocks
after the tests on every operating system it checks, and passes on `main`. The host
test `a_relative_location_is_reported_as_an_absolute_certificate_path` runs on
Windows.

## Rollout and rollback

The check needs no new dependency. To roll back, remove the CI step; the
markers are comments and can stay or go. The Windows certificate path fix
stands on its own and stays.
