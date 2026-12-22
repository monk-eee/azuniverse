# Azforge browser proof (opt-in)

Use locally built Azuniverse (with Git Explorer) and Azforge executables and
Azforge's synthetic `scripts/proof.py` client. Have Git, curl, Node.js 22+,
`playwright-core` (tested with 1.58.2), Chromium, uv and Python 3.12+ available
offline. Use only trusted local inputs. The client at `5fd1cc5` exposes
`push` for commits but not tags. For tags the proof uses `isolated_env`,
`credentials(env, base, provider, app)` and `git_client` with the same
default synthetic App mode as `push`. It does not test signed App mode.

From this directory, pass absolute paths as environment variables:

```sh
node proof.cjs "$AZUNIVERSE_BIN" "$AZFORGE_BIN" "$PROOF_PY" "$EVIDENCE_DIR"
```

For a release rehearsal, use the extracted executables directly. This scenario
needs only Node, Playwright, Chromium and Git (Git for Windows 2.48.1 or newer).
It takes three arguments, with no client source file:

```sh
AZFORGE_COMBINED_PROOF=http node proof.cjs "$AZUNIVERSE_BIN" "$AZFORGE_BIN" "$EVIDENCE_DIR"
AZFORGE_COMBINED_PROOF=https node proof.cjs "$AZUNIVERSE_BIN" "$AZFORGE_BIN" "$EVIDENCE_DIR"
```

Each run creates a fresh TOML catalog with a GitHub bare import and an Azure
folder import. It clones the URLs copied from the explorer, pushes `main`
and `preview`, refreshes, moves the import sources aside, restarts Azforge
with the same data, then checks fresh clones using the original grants.
At 320 pixels
it navigates branches, files, diffs and exactly 100 commits by keyboard.
HTTPS uses `--tls-generate --tls-self-signed --tls-export`. Only this run's
REST and Git clients trust the exported certificate. Admin stays on loopback HTTP.
Neither run needs an installed SDK, global trust changes or a source build.

Optional: `NODE_PATH` points to the directory containing `playwright-core`,
`BROWSER_EXE` selects an installed Chromium instead of Playwright's default,
and `UV_EXE` selects uv instead of searching `PATH`. Keep `EVIDENCE_DIR`
outside Git. No downloads, public endpoints or cloud credentials are needed.

The proof copies the inputs, starts both services on dynamic loopback ports,
and uses a fresh headless browser with clipboard permissions for the host
origin. It pushes synthetic commits and tags to both local providers, checks
clone URL copying, keyboard navigation, nested files, branch/tag snapshots,
refresh and diffs, then verifies offline detection, automatic reconnection
and persistence across an Azforge restart. Mobile captures use 390 and 320
pixel widths with navigation collapsed. `scale.py` then pushes 201 more
commits, 61 branches and 60 tags to the isolated GitHub fixture. At 320px
the proof loads every history page, scrolls to the last coloured line of
a diff over 64 KiB, and browses a 301-file directory four levels deep.
It checks long names, a binary file error and a single line split across
two file pages. Use a build of Azforge that returns `nextCursor`.
The keyboard check holds the commit's tree request until **Diff** has focus.
When the tree arrives it must not take focus away from **Diff**.

Set `AZFORGE_CATALOG_PROOF=1` to run the repository picker scenario instead.
It requires an Azforge build with `--config`, `q` and cursor paging. The
proof creates a 102-repository fixture, searches across page boundaries,
switches between provider groups by keyboard, checks the back page and
empty results, and captures the picker at 320 pixels.

Set `AZFORGE_IMPORT_PROOF=1` instead to use an empty repository and a
synthetic bare import. Use an Azforge build with `bare` imports and the
explorer's `lossy` marker. The proof creates Git objects without a checkout
so it can exercise a symlink, submodule, Latin-1 and literal U+FFFD names,
HTML in names and long paths even on Windows. It pages through branches,
commits, a 450-file directory and its diff, checks a rename and first-parent
merge diff, and previews binary and unterminated text files by keyboard.

Success exits zero and leaves PNGs under `browser-<timestamp>/`. The default
scenario also writes `results.json`.
Failures report the stage and exit nonzero. Normal cleanup stops the processes
and removes the disposable repositories and browser profile.
