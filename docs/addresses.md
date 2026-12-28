# Choose your addresses

The dashboard needs one address and each app needs its own. How you do that depends on whether you use a
wildcard. A wildcard such as `*.mydomain.com` is one DNS record and one certificate that cover every name at
that level, so a new app works straight away.

## Pick an option

| | Dashboard | Apps | DNS and certificate | Each new app needs |
| --- | --- | --- | --- | --- |
| [**One wildcard**](#one-wildcard) (recommended) | `cargo.mydomain.com` | `app1.mydomain.com` | `*.mydomain.com` | Nothing |
| [**Wildcard plus one name**](#wildcard-plus-one-name) | `cargo.mydomain.com` | `app1.cargo.mydomain.com` | `*.cargo.mydomain.com` and `cargo.mydomain.com` | Nothing |
| [**No wildcard**](#no-wildcard) | `cargo.mydomain.com` | `app1.mydomain.com` | One of each per name | Its own DNS record, certificate and proxy entry |

Whichever you pick, any app can also have [its own domain](#give-an-app-its-own-domain), such as
`bookings.com.au`.

Two settings match Cargo Pants to your choice:

| Setting | Where | What it does |
| --- | --- | --- |
| `MANAGEMENT_HOST` | `.env` | The dashboard's address |
| **Base domain** | Dashboard, **Host Settings** | What follows an app's name. Blank means the dashboard's address |

The supplied `compose.yaml` only accepts a proxy on the same machine. If yours runs elsewhere, read the
[proxy page](proxy.md#a-proxy-on-another-machine) before you start.

## One wildcard

The dashboard and apps sit side by side, so one wildcard covers them all.

1. **DNS:** point `*.mydomain.com` at your proxy.
2. **Certificate:** get one for `*.mydomain.com`.
3. **[Proxy](proxy.md):** send `*.mydomain.com` to Cargo Pants on port 8080.
4. **`.env`:** set `MANAGEMENT_HOST=cargo.mydomain.com`, then run `docker compose up -d`.
5. **Base domain:** sign in, open **Host Settings**, enter `mydomain.com` and save.

**Already have `*.mydomain.com` pointing at your proxy, with a certificate?** Skip steps 1 and 2. Your other
sites keep working as long as each has its own entry in the proxy.

Don't give an app the same name as another of your services, such as `mail`. Cargo Pants can't see them and
won't warn you.

### Keep it apart from the rest of your domain

Do the same one level down:

| | Value |
| --- | --- |
| DNS, certificate and proxy | `*.cargo.mydomain.com` |
| `MANAGEMENT_HOST` | `manage.cargo.mydomain.com` |
| **Base domain** | `cargo.mydomain.com` |
| Your apps | `app1.cargo.mydomain.com` |

A certificate for `*.mydomain.com` doesn't cover these names, because a wildcard covers one level only.
Cloudflare's free certificate has the same limit.

## Wildcard plus one name

Apps sit under the dashboard's own address. The wildcard doesn't include that address, so it needs its own
entry everywhere.

1. **DNS:** point `cargo.mydomain.com` and `*.cargo.mydomain.com` at your proxy.
2. **Certificate:** cover both names.
3. **[Proxy](proxy.md):** send both names to Cargo Pants on port 8080.
4. **`.env`:** set `MANAGEMENT_HOST=cargo.mydomain.com`, then run `docker compose up -d`.
5. **Base domain:** leave it blank.

The one-level limit on certificates applies here too.

## No wildcard

Use this if you can't get a wildcard certificate, or only have a few apps.

1. For the dashboard, add a DNS record, a certificate and a proxy entry for `cargo.mydomain.com`.
2. Set `MANAGEMENT_HOST` and **Base domain** as for [one wildcard](#one-wildcard).
3. For **every new app**, add a DNS record, certificate and proxy entry for its name. Until you do, the app
   can't be reached.

[Caddy](proxy.md#caddy) can get each certificate for you.

## Give an app its own domain

An app can answer on any domain you control. It doesn't have to be related to the dashboard's or to your
other apps' domains. For example, `app1` could also be `bookings.com.au` and `www.bookings.com.au`.

1. **DNS:** point the domain at your proxy.
2. **Certificate:** get one that covers it. Your wildcard won't.
3. **Proxy:** send it to Cargo Pants on port 8080, [like any other name](proxy.md#add-an-apps-own-domain).
4. **Cargo Pants:** open the app's **App Settings**, find **Hostnames** and choose **Add hostname**.

Cargo Pants doesn't handle HTTPS itself, so steps 1 to 3 have to be in place before the domain works.

Good to know:

- The app keeps its normal address as well. Nothing is redirected.
- Choose **Make primary** to show the new domain as the app's main address.
- Each app can have up to 16 addresses, and an address belongs to one app only.
- Set PocketBase's Application URL and any OAuth redirect addresses to the new domain yourself.

## Check it

Create an app called `app1`. The **New app** window shows its address as you type. Then open it:

| What you see | What to fix |
| --- | --- |
| The app, or "Nothing in this pocket yet" | Nothing. The address works |
| "No pocket by that name" | The request arrived under the wrong name. Check **Base domain**, and that the proxy keeps the original `Host` header |
| A certificate warning | The certificate doesn't cover this name |
| The browser can't find the site | The DNS record is missing |

## Change addresses later

Set up DNS, the certificate and the proxy for the new addresses, then change **Base domain** and save.

- Every app answers at its new address straight away.
- Old addresses keep working until you remove them under **App Settings → Hostnames** in each app.
- The old address stays the main one. Choose **Make primary** beside the new one to switch.
- Links and sign-in settings inside your app don't change. Update PocketBase's Application URL and any
  OAuth redirect addresses yourself.
