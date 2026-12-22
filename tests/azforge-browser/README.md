# Azforge browser proof (opt-in)

Use locally built Azuniverse (with Git Explorer) and Azforge executables and
Azforge's synthetic `scripts/proof.py` client. Have Git, curl, Node.js 22+,
`playwright-core` (tested with 1.58.2), Chromium, uv and Python 3.12+ available
offline. The client must expose `push`, `isolated_env`, `credentials` and
`git_client`. Use only trusted local inputs.

From this directory, pass absolute paths as environment variables:

```sh
node proof.cjs "$AZUNIVERSE_BIN" "$AZFORGE_BIN" "$PROOF_PY" "$EVIDENCE_DIR"
```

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
pixel widths with navigation collapsed.

Success exits zero and leaves `browser-<timestamp>/results.json` plus PNGs.
Failures report the stage and exit nonzero. Normal cleanup stops the processes
and removes the disposable repositories and browser profile.
