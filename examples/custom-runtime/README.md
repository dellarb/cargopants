# Your PocketBase Go app as a custom release

For a PocketBase app written in Go with its own routes, migrations or frontend.
A plain PocketBase app needs none of this: upload `pb_hooks`, `pb_migrations`
and `pb_public` as a [normal release](../../docs/deploy.md).

## Make your app launchable

1. Copy [`runtime.go`](runtime.go) beside your `main.go`.
2. Call `registerRuntime(app, migratecmd.Config{...})` before `app.Start()`, in
   place of your own `jsvm` and `migratecmd` registration. Remove flags of yours
   with the same names (`--hooksDir`, `--publicDir` and so on).
3. Check these:

| Your app must | Why |
| --- | --- |
| Use a [supported](../../pocketbase.lock) upstream `ganigeorgiev.com/pocketbase/pocketbase` version, not replaced | The app pins that runtime |
| Build as a static Linux binary (`CGO_ENABLED=0`) | No shared libraries are provided |
| Run `migrate up` on an empty database with no app variables | Activation tries it on disposable data first |
| Keep data in `app.DataDir()`, scratch files in `TMPDIR` | Everything else is read-only |
| Serve HTTP only | Other listeners are not routed |

[`main.go`](main.go) is a complete example with a migration, a route and an
embedded page. A root route of your own replaces `pb_public`.

## Package

With Go, Python 3 and curl, from a checkout of this repository:

```sh
examples/custom-runtime/package.sh path/to/your-app 1.0.0 amd64
```

This builds, runs the same migrate-and-serve steps activation does, and writes
`release-1.0.0-amd64.zip` with its manifest. Your app's `manifest.json`,
`pb_hooks`, `pb_migrations` and `pb_public` are included when present. Put other
fields such as `name` or `required_variables` in that `manifest.json`. For a main
package elsewhere set `MAIN_PKG=./cmd/app`. The preflight needs a Linux machine
of the target architecture and is skipped otherwise.

## Deploy

1. Have custom releases [allowed](../../docs/reference/production.md#custom-pocketbase-releases)
   on the host.
2. Create the app with the PocketBase version from your `go.mod`, and choose its
   first administrator (below).
3. In the app's Settings turn on **Allow custom runtimes**.
4. Upload the ZIP on **Releases** and deploy it. Later releases follow step 4.

## First administrator

**Platform-managed** (nothing secret in your app's settings): give an initial
superuser when you create the app. If your app has its own admin accounts, add
one on the **Users** tab after the first deploy.

**App-managed** (your code creates it from variables): leave the initial
superuser blank, set the variables your app reads, marking passwords **secret**,
then deploy. `ADMIN_EMAIL` and `ADMIN_PASSWORD` in the example work before or
after the first deploy and do nothing once a user exists. Sign in, then delete
both variables; the account stays. Untick managed PocketBase access at creation
if the platform should have no superuser of its own.

If your app creates the admin in a migration, set the variables **before** the
first deploy: a migration runs once. Variables stay stored, and go into backups,
until you delete them.

## Your public URL

Every start sets `PUBLIC_URL_PRIMARY` to `https://<primary hostname>`.
`runtime.go` uses it as PocketBase's app URL while that is still the default, so
mail links work without copying the address into a variable.

## Outgoing connections

The app reaches the public internet. To reach private addresses, such as
monitoring agents on your network, a host admin sets `PLATFORM_LAN_EGRESS=on` for
the app.
