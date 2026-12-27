# Deploy from a terminal

Install the standalone client from a checkout with Rust 1.90 or later. Run this at the repository root.

```sh
cargo install --locked --path cli
```

From a trusted PocketBase project directory, run this to publish your local code.

```sh
cargopants deploy
```

Enter the management URL (for example, `https://manage.example.com`) and an app key from **Keys**.
Use **Upload code** and **Deploy & manage** for this workflow. The client selects a single eligible
app automatically. With several eligible apps, type to filter and press Enter to choose one.
The client prints the target, uploads a new release and activates that exact version.

Each directory gets its own link. Any command can set it up on first use.
Run `cargopants link` to change it. Use HTTPS except on loopback, where
`http://manage.localhost:8080` works if the management port is 8080.
The key is stored in plain text under your user configuration directory in
`cargopants/links`, in a file named by a hash of the absolute project path (mode 0600 on Unix).
Protect this directory. Revoke unused keys in **Keys**.

| Command | Effect | App key permissions |
| --- | --- | --- |
| `cargopants push` | Build and stage a release. Prints the version. | Upload code |
| `cargopants deploy` | Build, stage and activate the uploaded version. | Both |
| `cargopants deploy v12` | Activate an existing version without reading local code or building. | Deploy & manage |
| `cargopants pull` | Download the active release into the current directory. | Either |
| `cargopants pull v12` | Download a retained release by version. | Either |

Use the actual version printed by the client in place of `v12`. Activating older code leaves data
and migrations in place. If activation times out, check **Releases** before trying again.
An uploaded release can still be available after a failed activation.

## What gets uploaded

Keep `pb_public`, `pb_hooks` and `pb_migrations` at the project root. Each folder you supply
replaces that entire folder. Missing folders carry forward from the active release, including
when staging multiple pushes. An earlier staged push only becomes the base once activated.
Empty folders stop packaging to protect existing code. The client excludes `pb_data`, `.git`,
`.env`, `.env.*` and `cargopants.json`. Keep other secrets outside published folders.

The client generates a timestamp version and uses the app's pinned PocketBase version.
It inherits the active manifest and overlays optional root `manifest.json` fields such as
`required_variables`. Packaging supports stock PocketBase and sends a plain tar up to 64 MiB.
Use a fresh directory for pulls. The client refuses to overwrite existing release paths.
A pull retrieves the stored release tree, including any bundled source. Database files and
server variable values stay on the server.

## Optional local build

For a frontend that produces `dist`, add `cargopants.json` at the project root.

```json
{
  "build": "npm run build",
  "output": "dist"
}
```

Both fields are optional. Install dependencies yourself. Review the command and project scripts
before running them. Both push and deploy execute the configured shell command locally with your
user privileges. A failed build stops the upload. The output directory supplies `pb_public`
in the archive. Use `cargopants push --skip-build` or `cargopants deploy --skip-build` to
package existing output. The configured directory must exist inside the project.

## CI and agents

Set `CARGOPANTS_URL`, `CARGOPANTS_APP` (app ID) and `CARGOPANTS_KEY` (masked CI secret).
Environment settings replace the saved link for that invocation. Only an explicit
`link` saves environment credentials. The client removes the key variable from the build process.

```sh
cargopants deploy --json
```

With `--json`, the command writes a single result or runtime error to stdout. Build output goes
to stderr. Check the exit status before using the returned `version`. A set `CI` variable,
`--json`, or non-terminal input or stderr disables prompts. Use a trusted runner and project.
