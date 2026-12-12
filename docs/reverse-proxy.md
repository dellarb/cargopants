# Reverse proxy setup (TLS in front of the gateway)

The gateway serves **plain HTTP** on its normal port (`8080` in the Compose
file, published to loopback only). Put a TLS-terminating proxy in front of it.
The proxy must forward the original `Host` header; that is the only
requirement. No cookie, proxy-trust or forwarding setting is needed for the API,
the dashboard or app traffic. `<ENV>_TRUSTED_PROXIES` is optional and matters
only for the per-app native-admin IP allow-list (`PLATFORM_ADMIN_UI` set to a
CIDR list), which otherwise sees the proxy's address (D28).

Do not expose the plain-HTTP listener to other machines directly.

The production Compose example and quickstart
([production.md](production.md)) use exactly these defaults: the
container port is published on host loopback only, and the HTTPS proxy
points at it — no trusted-proxy value is set out of the box.

## Hostnames and wildcard DNS

- The **management hostname** (`<ENV>_MANAGEMENT_HOST`, for example
  `manage.example.com`) serves the API and dashboard.
- Each app is served on its own hostname. With a base domain set
  (`PATCH /api/v1/host/settings {"base_domain":"apps.example.com"}`) the default
  is `{app-id}.apps.example.com`; an explicit full hostname per app also works.
- Per-app hostnames need DNS and TLS to match. Either add one record and one
  certificate per hostname, or use a **wildcard**: `*.apps.example.com` DNS
  pointing at the proxy and a wildcard certificate. Wildcard certificates from
  Let's Encrypt need the DNS-01 challenge, so the proxy (or your ACME client)
  needs credentials for your DNS provider. The management hostname is separate
  and is not covered by a wildcard for a different subdomain level.
- Unknown hostnames wake nothing and are answered by the gateway.

## Plain stock Caddy

Caddy sets `Host` and `X-Forwarded-*` itself. Minimal `Caddyfile` for a proxy on
the same host as the published loopback port:

```caddyfile
manage.example.com {
	reverse_proxy 127.0.0.1:8080
}

# One site per app hostname (automatic HTTPS per name) ...
notes.apps.example.com {
	reverse_proxy 127.0.0.1:8080
}

# ... or a wildcard (needs the DNS-01 challenge; requires a Caddy build that
# includes your DNS provider module, see the Caddy documentation).
*.apps.example.com {
	tls {
		dns <provider> <credentials>
	}
	reverse_proxy 127.0.0.1:8080
}
```

The one-line form used in the browser test is
`caddy reverse-proxy --from manage.example.com --to http://127.0.0.1:8080`.
Tested here: stock Caddy 2 `reverse-proxy` with internal test certificates (the
`https` browser lane) and the same proxy with `<ENV>_TRUSTED_PROXIES` set (the
`clientip` lane). The wildcard `Caddyfile` above is **not tested here**.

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
allow-list to see real client addresses, also set `<ENV>_TRUSTED_PROXIES` to the
NPM container's address on that network (a `/32`, never `/0`).
