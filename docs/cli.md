# Deploy from a terminal

Install the command-line client. It is one prebuilt binary for x64 and ARM64.

Linux and macOS:

```sh
curl -fsSL https://github.com/dellarb/cargopants/releases/download/v0.1.0-beta.4/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://github.com/dellarb/cargopants/releases/download/v0.1.0-beta.4/install.ps1 | iex
```

Then run `cargopants deploy` from your project, as below.

The installer checks the download against the SHA-256 pinned for that release. It downloads the
CLI from the release named in the URL; each release's installers point at their own tag, so
replace `v0.1.0-beta.4` with another release tag to install that version. GitHub's
`releases/latest` URL never names a beta or release candidate. It installs for your user, in
`~/.local/bin` or
`%LOCALAPPDATA%\Programs\cargopants`. Set `CARGOPANTS_INSTALL_DIR` to change that.
On Linux and macOS, run the `export PATH` line it prints if the folder is not already on your `PATH`.

To install from the newest non-prerelease release, or an older one, name its tag in the URL or
download it with the [GitHub CLI](https://cli.github.com) and install from that copy:

```sh
gh release download v0.1.0-beta.4 -R dellarb/cargopants -p install.sh -p 'cargopants-*' -D cargopants-cli &&
CARGOPANTS_BASE_URL="file://$PWD/cargopants-cli" sh cargopants-cli/install.sh
```

```powershell
gh release download v0.1.0-beta.4 -R dellarb/cargopants -p install.ps1 -p 'cargopants-*' -D cargopants-cli
$env:CARGOPANTS_BASE_URL = ([uri]"$PWD\cargopants-cli").AbsoluteUri
Get-Content -Raw cargopants-cli\install.ps1 | iex
```

To build from a checkout instead, run `cargo install --locked --path cli` with Rust 1.90 or later.

## Deploy

From a trusted PocketBase project directory, run this to publish your local code.

```sh
cargopants deploy
```

Enter the dashboard's address (for example, `https://cargopants.mydomain.com`) and an [app key](keys.md) from **Keys**.
Use **Upload code** and **Deploy & manage** for this workflow. The client selects a single eligible
app automatically. With several eligible apps, type to filter and press Enter to choose one.
It uploads your code as a new release, makes that version live and prints the app's address.
On the LAN quick start that is the temporary plain-HTTP address the dashboard links to, such as
`http://app1.192-168-1-20.sslip.io:8080`; with a configured domain it is the app's normal
`https://` address. The `--json` result carries the same URL as `url`.

Each directory gets its own link. Any command can set it up on first use.
Run `cargopants link` to change it. Use HTTPS except on loopback (`http://cargopants.localhost:8080`
works if the management port is 8080) or on a private LAN address the client reaches directly, such as
`http://192.168.1.20:8080`. Plain HTTP sends the app key and your uploaded code unencrypted on that
network: the client warns on stderr and you should use it only on a network you trust. Any other
address or host name needs HTTPS, and TLS certificates are always verified.
The key is stored in plain text under your user configuration directory in
`cargopants/links`, in a file named by a hash of the absolute project path (mode 0600 on Unix).
Protect this directory. Revoke unused keys in **Keys**.

| Command | What it does | The key needs |
| --- | --- | --- |
| `cargopants push` | Build and upload a release without making it live. Prints the version. | Upload code |
| `cargopants deploy` | Build, upload and make it live. | Both |
| `cargopants deploy v12` | Make an earlier version live. Ignores your local files. | Deploy & manage |
| `cargopants pull` | Download the live version into the current directory. | Either |
| `cargopants pull v12` | Download an earlier version. | Either |

Use the actual version printed by the client in place of `v12`. Going back to older code leaves your
data and database changes in place. If a deploy times out, check **Releases** before trying again: the upload
may have worked.

## What gets uploaded

Keep `pb_public`, `pb_hooks` and `pb_migrations` at the project root. Each folder you supply
replaces that entire folder. Folders you leave out are copied from the live version, not from an earlier
push you haven't deployed. An empty folder stops the upload, to protect existing code. The client leaves out `pb_data`, `.git`,
`.env`, `.env.*` and `cargopants.json`. Keep other secrets outside published folders.

The client generates a timestamp version and uses the app's pinned PocketBase version.
Settings in your `manifest.json`, such as `required_variables`, are added to those of the live version. An
upload can be up to 64 MiB. [Custom Go apps](../examples/custom-runtime/README.md) can't be deployed this way.

Pull into an empty directory: the client won't overwrite existing files. You get the code only. Data and
variables stay on the server.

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

An agent that claimed its key ([Keys](keys.md#make-a-key-for-an-agent)) passes the saved file
through the same variable, so the key never appears in its transcript:

```sh
export CARGOPANTS_URL=https://cargopants.example.com CARGOPANTS_APP=notes
CARGOPANTS_KEY="$(cat ~/.config/agent-keys/cargopants.example.com/notes.key)" cargopants deploy --json
```

With `--json`, the command writes a single result or runtime error to stdout. Build output goes
to stderr. Check the exit status before using the returned `version`. A set `CI` variable,
`--json`, or non-terminal input or stderr disables prompts. Use a trusted runner and project.
