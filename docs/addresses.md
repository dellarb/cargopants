# Choose your addresses

Set your domain once and everything gets an address under it:

```dotenv
BASE_DOMAIN=mydomain.com
```

| | Address |
| --- | --- |
| The dashboard | `cargopants.mydomain.com` |
| An app called `app1` | `app1.mydomain.com` |

Point one wildcard, `*.mydomain.com`, at your proxy and every new app works straight away. That is the
recommended setup, and [the steps are below](#one-wildcard). Any app can also have
[its own domain](#give-an-app-its-own-domain), such as `bookings.com.au`.

## Other options

| | Dashboard | Apps | DNS and certificate | `.env` |
| --- | --- | --- | --- | --- |
| [**One wildcard**](#one-wildcard) (recommended) | `cargopants.mydomain.com` | `app1.mydomain.com` | `*.mydomain.com` | `BASE_DOMAIN=mydomain.com` |
| [**Kept apart**](#keep-it-apart-from-the-rest-of-your-domain) | `cargopants.cargo.mydomain.com` | `app1.cargo.mydomain.com` | `*.cargo.mydomain.com` | `BASE_DOMAIN=cargo.mydomain.com` |
| [**Wildcard plus one name**](#wildcard-plus-one-name) | `cargo.mydomain.com` | `app1.cargo.mydomain.com` | `*.cargo.mydomain.com` and `cargo.mydomain.com` | Two lines |
| [**No wildcard**](#no-wildcard) | `cargopants.mydomain.com` | `app1.mydomain.com` | One of each per name | `BASE_DOMAIN=mydomain.com` |

To give the dashboard a different name with any of these, add `MANAGEMENT_HOST` to `.env`, for example
`MANAGEMENT_HOST=apps-admin.mydomain.com`. If the wildcard doesn't cover it, it needs its own DNS record and
certificate.

The supplied `compose.yaml` only accepts a proxy on the same machine. If yours runs elsewhere, read the
[proxy page](proxy.md#a-proxy-on-another-machine) before you start.

## Public previews

For temporary testing, choose **Share preview** beside an enabled app’s address and
confirm. Only host admins can share. **Copy** copies the second link. The normal
address and app permissions stay in place. Each start gets a new public HTTPS URL.
Choose **Stop sharing** to close the tunnel and leave the app available as usual.
App sleep, stop, disable, deletion and container restart also end sharing. The host log
(**Logs** in the dashboard) records each **Share preview** start and end with the app id
and time.

Anyone can reach the app through Cloudflare. Use test data and keep app authentication
on. A new link may briefly show a DNS error or HTTP 530 while Cloudflare sets up
the route. The gateway blocks management and native admin routes on this link. Cloudflare
selects tunnels by public hostname, so a known second public hostname can reach its
own tunnel. The link provides no privacy or uptime guarantee. Server-sent events
(including PocketBase realtime) are unavailable. Check redirects and sign-in flows
that depend on the normal app address.

No account or inbound port is needed. Each active preview runs one connector
(about 40 MiB in testing) with outbound HTTPS and TCP 7844. If it exits, start a new
preview manually. Set `DISABLE_CLOUDFLARE_PREVIEW=true` and recreate the container to
remove sharing for all apps. See [Quick Tunnels](https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/do-more-with-tunnels/trycloudflare/)
and [Cloudflare terms](https://www.cloudflare.com/website-terms/).

## Try it on your LAN

With no domain configured you don't need to set anything. Open `http://<server IP>:8080` (your published
port) and sign in. An app called `app1` is then linked at `http://app1.192-168-1-20.sslip.io:8080` for a
server at `192.168.1.20`.

- The addresses are temporary and plain HTTP: use a trusted network only. They follow the IP you last
  signed in from, so they change if the server's address does. Your apps' saved names don't change, and
  PocketBase's Application URL is not set to them. `cargopants deploy` prints the same LAN address the
  dashboard links to; `PUBLIC_URL_PRIMARY` stays `https://<primary hostname>`, so apps that
  build links from it still need a real domain.
- They rely on [sslip.io](https://sslip.io) wildcard DNS. If links don't open, your router or DNS resolver
  is probably filtering private addresses. The dashboard at the IP address keeps working.
- Private IPv4 addresses only (`10.x`, `172.16-31.x`, `192.168.x`). This stops as soon as you set
  `BASE_DOMAIN`, `MANAGEMENT_HOST`, `MANAGEMENT_LISTEN`, `COOKIE_SECURE=true` or **Base domain**.
  The supplied `compose.yaml` sets `COOKIE_SECURE=true` and listens on this machine only, so it isn't
  available there.

## One wildcard

A wildcard is one DNS record and one certificate that cover every name at that level. The dashboard and apps
sit side by side, so one covers them all.

1. **DNS:** point `*.mydomain.com` at your proxy.
2. **Certificate:** get one for `*.mydomain.com`.
3. **[Proxy](proxy.md):** send `*.mydomain.com` to Cargo Pants on port 8080.
4. **`.env`:** set `BASE_DOMAIN=mydomain.com`, then run `docker compose up -d`.

**Already have `*.mydomain.com` pointing at your proxy, with a certificate?** Skip steps 1 and 2. Your other
sites keep working as long as each has its own entry in the proxy.

Don't give an app the same name as another of your services, such as `mail`. Cargo Pants can't see them and
won't warn you. No app can be called `cargopants`, because the dashboard has that name.

### Keep it apart from the rest of your domain

Do the same one level down. Use `*.cargo.mydomain.com` for DNS, the certificate and the proxy, and set
`BASE_DOMAIN=cargo.mydomain.com`.

A certificate for `*.mydomain.com` doesn't cover these names, because a wildcard covers one level only.
Cloudflare's free certificate has the same limit.

## Wildcard plus one name

Apps sit under the dashboard's own address. The wildcard doesn't include that address, so it needs its own
entry everywhere.

1. **DNS:** point `cargo.mydomain.com` and `*.cargo.mydomain.com` at your proxy.
2. **Certificate:** cover both names. The one-level limit applies here too.
3. **[Proxy](proxy.md):** send both names to Cargo Pants on port 8080.
4. **`.env`:** set both addresses to the same name, then run `docker compose up -d`.

   ```dotenv
   MANAGEMENT_HOST=cargo.mydomain.com
   BASE_DOMAIN=cargo.mydomain.com
   ```

## No wildcard

Use this if you can't get a wildcard certificate, or only have a few apps.

1. Set `BASE_DOMAIN` as for [one wildcard](#one-wildcard).
2. For the dashboard, add a DNS record, a certificate and a proxy entry for `cargopants.mydomain.com`.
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
| "No pocket by that name" | The request arrived under the wrong name. Check `BASE_DOMAIN`, and that the proxy keeps the original `Host` header |
| A certificate warning | The certificate doesn't cover this name |
| The browser can't find the site | The DNS record is missing |

## Change addresses later

Set up DNS, the certificate and the proxy for the new addresses, then change `BASE_DOMAIN` in `.env` and run
`docker compose up -d`.

- Every app answers at its new address straight away, and so does the dashboard unless `MANAGEMENT_HOST` is set.
- Apps' old addresses keep working until you remove them under **App Settings → Hostnames** in each app. The
  dashboard's old address stops working.
- An app's old address stays its main one. Choose **Make primary** beside the new one to switch.
- Links and sign-in settings inside your app don't change. Update PocketBase's Application URL and any
  OAuth redirect addresses yourself.

### If you don't set `BASE_DOMAIN`

You can set **Base domain** in **Host Settings** instead. If that is blank too, apps go under the dashboard's
address, as in [wildcard plus one name](#wildcard-plus-one-name). When `BASE_DOMAIN` is set it wins, and the
dashboard shows the value without letting you change it.
