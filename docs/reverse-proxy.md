# Reverse proxy setup (TLS in front of the gateway)

The gateway serves **plain HTTP** on its normal port (`8080` in the Compose
file, published to loopback only). Put a TLS-terminating proxy in front of it.
The proxy must forward the original `Host` header; that is the only
requirement. The API, the dashboard and app traffic need no proxy-trust or
forwarding setting; [visitor addresses](#what-each-app-sees-as-its-client-d43)
do, and `compose.yaml` sets it. Set `COOKIE_SECURE=true` (the repository's
`compose.yaml` does): the dashboard session and native-admin grant cookies are
plain HTTP by default (D128), and a `Secure` cookie is what an HTTPS browser
needs.

## Optional separate management listener

The default is shared-listener mode: both hosted apps and the management
hostname are routed on the normal listener. For a public app host with
private administrative access, enable the existing dedicated management
listener in the container's env file:

```dotenv
MANAGEMENT_HOST=manage.example.com
LISTEN=0.0.0.0:8080
MANAGEMENT_LISTEN=0.0.0.0:8081
```

Omit `MANAGEMENT_LISTEN` (or leave it empty) for shared mode. The
addresses must not overlap. Both listeners use plain HTTP; use HTTPS at
the reverse proxy, including for private management traffic. Changing the
listener configuration requires recreating the container.

| Listener | Shared mode (default) | Dedicated management mode |
| --- | --- | --- |
| Main (8080) | Apps and management hostname | Apps only; no management API or dashboard |
| Management (8081) | Not started | Management hostname only; other hostnames receive 421 |

The management hostname remains required, and the same authentication,
authorization and browser-session rules apply. The production healthcheck
automatically probes the management listener with the correct Host header.

### Docker and private HTTPS proxy

For a proxy on the Docker host, keep both upstream ports on loopback.
Uncomment the optional management mapping in `compose.yaml`,
or use these mappings in your own Compose configuration:

```yaml
services:
  platform:
    ports:
      - "127.0.0.1:8080:8080"
      - "127.0.0.1:8081:8081"
```

Then configure your network as follows:

- Public app proxy: app hostnames only, upstream `127.0.0.1:8080`.
- Private management proxy: management hostname only, upstream
  `127.0.0.1:8081`. Bind the HTTPS listener to a private interface or enforce
  equivalent firewall/VPN access controls; use private or split DNS for the
  management hostname and a certificate trusted by the management clients.
- Preserve the original Host header on both paths. Do not configure any
  publicly reachable proxy route (including a wildcard fallback) to the
  management port. Continue to enforce the edge requirements below.

If the private proxy is on another machine, bind the second Docker port to
the host's private IP instead of loopback, and restrict inbound access to
that proxy at the network/firewall layer. Do not publish the management
port to the internet or send API keys over an unencrypted network.

If using Nginx Proxy Manager or another proxy on a shared Docker network,
published host ports are not necessary. The public proxy routes app hosts
to `platform:8080`; the private management proxy routes only the management
hostname to `platform:8081`. A Docker network peer may be able to reach both
container ports directly: use trusted peers and appropriate network controls.
Merely using a different port or a private DNS record is not access control.

### Verify the separation

With the example loopback mappings, run these requests on the Docker host:

```sh
# Private management listener: the public API discovery document responds.
curl -i -H 'Host: manage.example.com' http://127.0.0.1:8081/openapi.json

# Application listener: must not return the management discovery document.
curl -i -H 'Host: manage.example.com' http://127.0.0.1:8080/openapi.json

# Dedicated management listener: an app hostname must receive 421.
curl -i -H 'Host: notes.apps.example.com' http://127.0.0.1:8081/
```

Also verify that a real app remains reachable via the public HTTPS proxy,
that management works over the private HTTPS path, and that management is
unreachable from an external network even if the caller knows the hostname
and sends a custom Host header. This example is deployment guidance; verify
the actual edge and network rules in your own environment.

## What each app sees as its client (D43)

You do not configure this per app. On every app request the gateway resolves
the client address and passes it to the worker in a header it owns
(`Remote-Address`); stock PocketBase reads exactly that header through its own
trusted-proxy setting, which the platform writes for you. There is nothing to
set in a release, an app variable or the dashboard, and it takes effect after
every restart, revert or wake without any further action.

| Setup | Client address your app's PocketBase sees |
| --- | --- |
| Plain HTTP, no proxy | the client itself |
| A proxy on the Docker host, with the shipped `compose.yaml` (`TRUSTED_PROXIES=gateway`) | each client's own address, from the proxy's `X-Forwarded-For` |
| A proxy elsewhere, `TRUSTED_PROXIES` = the proxy's address/network | each client's own address, from the proxy's `X-Forwarded-For` |
| A proxy in front, `TRUSTED_PROXIES` empty (the default without `compose.yaml`) | the proxy's own address (the gateway's TCP peer) |

> **`gateway` is safe only while the port is published on `127.0.0.1`.**
> Everything that arrives through a published port can come from the Docker
> gateway's address. Publish the port on `0.0.0.0` and a visitor who connects to
> it directly may be able to claim any address. Set `TRUSTED_PROXIES=` (empty) in
> `.env` before you open the port.

`TRUSTED_PROXIES` (comma-separated IPs/CIDRs, never `/0`, or the word
`gateway`) is the one switch. `gateway` is looked up when the container starts:
its default gateway, which is the address a proxy on the Docker host arrives
from (D132). To change it, put `TRUSTED_PROXIES` in `.env`, or in the file you
give to `docker compose --env-file`. The setting makes the gateway read `X-Forwarded-For` **only** from
peers in that list, walking it from the right (D28); it also lets the per-app
native-admin IP allow-list (`PLATFORM_ADMIN_UI` set to a CIDR list) see real
clients instead of the proxy. Without it, both the allow-list and your app see
the proxy's address, and the platform tells you so rather than guessing.

What your app can rely on: PocketBase's own per-client behaviour (rate limits,
`superuserIPs`, its request log) and `e.realIP()` in hooks. `e.remoteIP()`
stays the gateway, as PocketBase documents for any proxy. A client cannot
choose its own address: the gateway strips every forwarding header a caller
sends, and no app variable can set the channel it uses.

Do not expose the plain-HTTP listener to other machines directly.

The Compose file and quickstart
([production.md](production.md)) publish the container port on host loopback
only, point the HTTPS proxy at it, and set `TRUSTED_PROXIES=gateway`.

## Hostnames and wildcard DNS

- The **management hostname** (`MANAGEMENT_HOST`, for example
  `manage.example.com`) serves the API and dashboard.
- Each app is served on its own **generated hostname**,
  `<app-id>.<app base>` (D51). The app ID is the name: there is no second name
  field. The app base is the host setting `base_domain`
  (`PATCH /api/v1/host/settings {"base_domain":"example.com"}`); with none set
  the management hostname is the base. Both layouts give `scouts.example.com`:
  management host `example.com` with no app base, or management host
  `admin.example.com` with app base `example.com`.
- **Custom hostnames** are optional extra FQDNs per app
  (`POST /api/v1/apps/{id}/hostnames`). They route at the same time as the
  generated name, and any of them can be the app's primary label. There is no
  wildcard switch in the platform: a generated name routes as soon as the app
  exists, and a name nobody pointed DNS at is simply unreachable.
- DNS and certificates are yours. Either add one record and one certificate
  per hostname, or use a **wildcard**: `*.example.com` DNS pointing at the
  proxy and a wildcard certificate. Wildcard DNS/TLS is the easy option, not
  the only one; a custom name needs its own record and certificate (or its own
  wildcard). Wildcard certificates from Let's Encrypt need the DNS-01
  challenge, so the proxy (or your ACME client) needs credentials for your DNS
  provider. A wildcard covers one label level only: `*.example.com` serves
  `scouts.example.com` but not `scouts.admin.example.com`. With no app base and
  management host `admin.example.com`, apps are `<id>.admin.example.com` and
  need `*.admin.example.com`.
- A custom name whose DNS is not ready does not affect the others: the
  generated URL keeps working, and so does a fresh PocketBase sign-in through
  it, because PocketBase is not told which name is primary.
- A hostname is routed to one app only (first saved wins). The management
  hostname is reserved. Create, import and add refuse a name another app
  already routes and tell the operator which app owns it; unknown hostnames
  reveal nothing.
- **Retained names.** Changing the app base adds the new generated name and
  keeps the old one routing as `retained`, so existing URLs do not break. When
  you no longer want an old name: `DELETE /api/v1/apps/{id}/hostnames/{hostname}`
  (make another name primary first if it is the primary), then remove its DNS
  record and certificate.
- Unknown hostnames wake nothing and are answered by the gateway.

## The edge must refuse absolute-form requests and CONNECT

**Required edge behaviour.** The edge must route a request only by the name it
terminated TLS for: a request whose target names a different authority than the
TLS server name (SNI) it arrived on, an absolute-form target (`GET http://host/...`)
that does not match it, and `CONNECT` must be refused (`400`, `421`) or the
connection closed, never forwarded and never routed by the target's authority.

The gateway answers `400 bad_request` to any request whose target carries a
scheme or authority, to `CONNECT`, and to `Upgrade`, before it reads `Host`
(D68). That only helps if the proxy forwards the request unchanged, and **stock
proxies do not**: Caddy (Go's HTTP server) rewrites an absolute-form target into
an origin-form request whose `Host` is the target's authority, so the gateway
never sees the absolute form. Without more, a client that connects with an app
hostname as SNI but sends `GET https://<mgmt>/api/v1/info` is routed to the
management site (verified on Caddy 2.11.9; a pen test found the same on a
deployed edge): the management API is served on an app hostname's connection.
Authentication and scope still held, but treat the proxy configuration as
security-relevant. After any change to it run this against the real edge
(replace `<mgmt>` and `<app-host>`):

```sh
# origin-form control: the management API answers 401 without a key
curl -sS -o /dev/null -w '%{http_code}\n' https://<mgmt>/api/v1/info
# absolute-form target naming the management host, sent to an app hostname
printf 'GET https://<mgmt>/api/v1/info HTTP/1.1\r\nHost: <app-host>\r\n\r\n' \
  | openssl s_client -quiet -connect <app-host>:443 -servername <app-host> 2>/dev/null | head -1
# CONNECT
printf 'CONNECT example.com:443 HTTP/1.1\r\nHost: <app-host>\r\n\r\n' \
  | openssl s_client -quiet -connect <app-host>:443 -servername <app-host> 2>/dev/null | head -1
```

Expected: the control prints `401`, and the other two reply `HTTP/1.1 400` or
`421` (or the connection is closed). Anything else, in particular a `200` or
`401` from the absolute-form request, means the edge must be fixed.

For Caddy, use the shipped [Caddyfile](../examples/Caddyfile). Its
`servers { strict_sni_host on }` answers a `Host` that differs from the TLS
server name with `421`, and `CONNECT` too. The end-to-end case in
`tests/e2e/test_hostnames.py` runs that file and asserts those answers.

For any other proxy (Nginx Proxy Manager, nginx, a cloud load balancer) the
equivalent is "reject a `Host` or request target that does not match the
certificate name you served", and the three commands above are the test. That
behaviour is **not tested here** for those proxies.

## Plain stock Caddy

Caddy sets `Host` and `X-Forwarded-*` itself. On the platform's own host, run the
shipped [Caddyfile](../examples/Caddyfile):

```sh
MANAGEMENT_HOST=manage.example.com APP_HOSTS="notes.example.com, blog.example.com" \
  caddy run --config examples/Caddyfile
```

It gets a certificate for each name, so each must resolve to this host first.
Add a name to `APP_HOSTS` for every new app, or use a wildcard: that needs the
DNS-01 challenge, and so a Caddy build that includes your DNS provider's module.

Tested here with stock Caddy 2 and internal test certificates: this file, the
one-line `caddy reverse-proxy --from … --to http://127.0.0.1:8080`, and
the latter with `TRUSTED_PROXIES` set, where two synthetic clients kept their own
addresses in PocketBase (D43). A wildcard certificate is **not tested here**.

## Nginx Proxy Manager (NPM) on a shared Docker network

> **Not tested.** No NPM instance was run against this platform. The steps
> below follow from the requirement (forward the original `Host`; plain HTTP
> upstream) and from NPM's documented behaviour; verify them in your setup.

To avoid publishing the gateway port at all, put NPM and the gateway on one
user-defined Docker network and point NPM at the service name:

```yaml
# compose override for the platform
services:
  platform:
    ports: !reset []        # no host port; NPM reaches it on the shared network
    networks: [proxy]
networks:
  proxy:
    external: true          # the network NPM is attached to
```

In NPM create a Proxy Host per hostname (or one wildcard host such as
`*.apps.example.com`): scheme `http`, forward host `platform` (the Compose
service name), forward port `8080`, a certificate for that name (a wildcard
certificate needs NPM's DNS challenge), "Websockets Support" **on** (apps use
SSE/realtime), and no custom `Host` override. If you want the native-admin IP
allow-list -- and your apps' own PocketBase -- to see real client addresses,
set `TRUSTED_PROXIES` in `.env` to the NPM container's address on that network
(a `/32`, never `/0`): NPM is not the Docker gateway, so the default does not
cover it.
