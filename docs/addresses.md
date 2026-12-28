# Choose your addresses

Cargo Pants needs one address for the dashboard and one for each app. An app's name becomes the
first part of its address, so an app called `app1` is `app1.` followed by your base domain.

## Pick a layout

These examples put the dashboard at `cargo.mydomain.com`.

| Layout | Your apps are at | Choose it when |
| --- | --- | --- |
| **Grouped** | `app1.cargo.mydomain.com` | The domain runs other things too. Everything stays under `cargo` |
| **Short** | `app1.mydomain.com` | You want the shortest addresses and can point spare names at Cargo Pants |

Two settings decide it:

| Setting | Where to set it | Grouped | Short |
| --- | --- | --- | --- |
| `MANAGEMENT_HOST` | `.env` | `cargo.mydomain.com` | `cargo.mydomain.com` |
| **Base domain** | Dashboard, **Host Settings** | leave blank | `mydomain.com` |

Blank means "use the dashboard's address". That is the only difference inside Cargo Pants. Your DNS
and certificate must match the layout.

The supplied `compose.yaml` only accepts a proxy on the same machine. If yours runs elsewhere, read the
[proxy page](proxy.md#a-proxy-on-another-machine) before you start.

## Set up Grouped

Apps at `app1.cargo.mydomain.com`.

1. **DNS:** point both names at your proxy.

   ```text
   cargo.mydomain.com
   *.cargo.mydomain.com
   ```

2. **Certificate:** cover both names. The wildcard does not include `cargo.mydomain.com` itself.
3. **`.env`:** set the dashboard address, then run `docker compose up -d`.

   ```dotenv
   MANAGEMENT_HOST=cargo.mydomain.com
   ```

4. **[Proxy](proxy.md):** send both names to Cargo Pants on port 8080.
5. **Base domain:** leave it blank.

A certificate for `*.mydomain.com` does not cover `app1.cargo.mydomain.com`. If you use Cloudflare's
proxy, its free certificate has the same limit.

## Set up Short

Apps at `app1.mydomain.com`.

1. **DNS:** point the wildcard at your proxy. It includes `cargo.mydomain.com`.

   ```text
   *.mydomain.com
   ```

2. **Certificate:** cover `*.mydomain.com`.
3. **`.env`:** set the dashboard address, then run `docker compose up -d`.

   ```dotenv
   MANAGEMENT_HOST=cargo.mydomain.com
   ```

4. **[Proxy](proxy.md):** send `*.mydomain.com` to Cargo Pants on port 8080.
5. **Base domain:** sign in, open **Host Settings**, set **Base domain** to `mydomain.com` and save.

Names with their own DNS record, such as `mail.mydomain.com`, keep working as before. Don't give an
app the same name as one of them: Cargo Pants can't see your other services and won't warn you.

## Check it

Create an app called `app1`. The **New app** window shows its address as you type. Then open it:

| What you see | What to fix |
| --- | --- |
| The app, or "Nothing in this pocket yet" | Nothing. The address works |
| "No pocket by that name" | The request arrived under the wrong name. Check **Base domain**, and that the proxy keeps the original `Host` header |
| A certificate warning | The certificate doesn't cover this layout |
| The browser can't find the site | The DNS record is missing |

## Variations

**A separate name for apps.** Set **Base domain** to `apps.mydomain.com` and your apps are at
`app1.apps.mydomain.com`, with the dashboard still at `cargo.mydomain.com`. DNS and the certificate
need `*.apps.mydomain.com` as well as `cargo.mydomain.com`.

**An app on its own domain.** Open the app's **App Settings**, find **Hostnames** and choose **Add hostname**, for
example `bookings.com.au`. Add its DNS record and certificate too. The app keeps its normal address.

**No wildcard.** Add a DNS record and certificate for each app instead. Both layouts work this way.

## Change layout later

Set up DNS, the certificate and the proxy for the new layout, then change **Base domain** and save.

- Every app answers at its new address straight away.
- Old addresses keep working until you remove them under **App Settings → Hostnames** in each app.
- The old address stays the main one. Choose **Make primary** beside the new one to switch.
- Links and sign-in settings inside your app don't change. Update PocketBase's Application URL and any
  OAuth redirect addresses yourself.
