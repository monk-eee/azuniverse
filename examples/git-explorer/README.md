# Git Explorer

Run `docker compose up` here, then open [Git Explorer](http://127.0.0.1:10010/ui/#azforge).
If you use Podman, run `podman compose up` instead. The first run downloads
the Linux binaries for your machine. You don't need to install them on Windows.

Pick `octo/docs` and switch from `main` to `preview`. Open `README.md` to
see the difference. To [push a change with Git](https://github.com/monk-eee/azforge/blob/v0.1.2/README.md#try-it),
start at the clone command in the example. Open `acme/site/docs` on `main`,
then click **Refresh** and **Diff**.

**Use test repositories only and keep the Git port on `127.0.0.1`.**
The example publishes Azforge 0.1.2's Git port with sample logins that
anyone on your machine can use.

The Workbench listens on `127.0.0.1:10010` and Git on `127.0.0.1:10070`.
Set `UI_PORT` or `GIT_PORT` before starting Compose to use other ports.
Choose distinct ports other than `10071` and `18010`, which the stack uses internally.
Use the new UI port in your browser. **Copy clone URL** uses your Git port.
The proxy keeps both admin ports private. The Workbench can control the
local test clock and faults. Only Azforge is included in this example.

Stop with Ctrl+C. The next run uses the same repositories. To **delete
them and start fresh**, run `docker compose down -v` (or `podman compose down -v`).
