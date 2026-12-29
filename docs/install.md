# Install on a server

You need:

- Linux on AMD64 with Docker and Compose 2.24 or later. There is an ARM64 image too, but it is
  untested on real ARM64 hardware.
- A domain, and a reverse proxy that provides HTTPS, such as Caddy or Nginx Proxy Manager.

## 1. Choose your addresses

This page uses one wildcard certificate, `*.mydomain.com`, for everything. With `BASE_DOMAIN=mydomain.com`
the dashboard is at `cargopants.mydomain.com` and an app called `app1` is at `app1.mydomain.com`; both
names come from the one wildcard.

Point `*.mydomain.com` at your proxy. Want something different? [Choose your addresses](addresses.md) has the
other options.

**Only for your own network?** Add the same names to your local DNS, such as Pi-hole, AdGuard Home or
your router, with the server's private address.

## 2. Start it

```sh
mkdir -p /opt/cargopants && cd /opt/cargopants
curl -fsSLO https://raw.githubusercontent.com/dellarb/cargopants/main/compose.yaml
cat > .env <<EOF
PLATFORM_IMAGE=ghcr.io/dellarb/cargopants:latest
BASE_DOMAIN=mydomain.com
EOF
chmod 600 .env
docker compose pull
docker compose up -d --wait
docker compose logs
```

The log shows your management key once. Copy it now.

Everything Cargo Pants stores is in `/opt/cargopants/data`, so this one folder is the whole install.

## 3. Put HTTPS in front

Send `*.mydomain.com` to `127.0.0.1:8080` and keep the original `Host` header. A wildcard certificate
is proved through DNS, so Caddy needs a module for your DNS provider: [use the supplied
Caddyfile.wildcard](proxy.md#one-wildcard-for-every-app), which covers the dashboard and every new app in
one entry.

**Prefer explicit names?** Send `cargopants.mydomain.com` and `app1.mydomain.com` to `127.0.0.1:8080`
instead, with stock Caddy on the same machine:

```caddyfile
{
	servers {
		strict_sni_host on
	}
}

cargopants.mydomain.com, app1.mydomain.com {
	reverse_proxy 127.0.0.1:8080
}
```

Each name needs its own DNS record and certificate, and a new app needs a new entry. The [proxy
page](proxy.md) has this example and how to use Nginx Proxy Manager, Cloudflare or a proxy on another
machine.

## 4. Sign in

1. Open `https://cargopants.mydomain.com` and paste the key.
2. Save the key, `.env` and `data/platform.key` in your password manager. Without `platform.key`, a
   backup of your data won't start.

Next: [deploy an app](deploy.md). To change anything else, see [settings](settings.md).
