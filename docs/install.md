# Install on a server

You need:

- Linux on AMD64 with Docker and Compose 2.24 or later. There is an ARM64 image too, but it is
  untested on real ARM64 hardware.
- A domain, and a reverse proxy that provides HTTPS, such as Caddy or Nginx Proxy Manager.

## 1. Choose your addresses

Decide where the dashboard and your apps will live. [Choose your addresses](addresses.md) compares the
options and lists the DNS records and certificate for each. This page uses one wildcard, `*.mydomain.com`:

| Address | What it's for |
| --- | --- |
| `cargo.mydomain.com` | The dashboard |
| `app1.mydomain.com` | An app called `app1` |

**Only for your own network?** Add the same names to your local DNS, such as Pi-hole, AdGuard Home or
your router, with the server's private address.

## 2. Start it

```sh
mkdir -p /opt/cargopants && cd /opt/cargopants
curl -fsSLO https://raw.githubusercontent.com/dellarb/cargopants/main/compose.yaml
cat > .env <<EOF
PLATFORM_IMAGE=ghcr.io/dellarb/cargopants:latest
MANAGEMENT_HOST=cargo.mydomain.com
EOF
chmod 600 .env
docker compose pull
docker compose up -d --wait
docker compose logs
```

The log shows your sign-in key once. Copy it now.

Everything Cargo Pants stores is in `/opt/cargopants/data`, so this one folder is the whole install.

## 3. Put HTTPS in front

Send both addresses to `127.0.0.1:8080` and keep the original `Host` header. With Caddy on the same
machine:

```caddyfile
{
	servers {
		strict_sni_host on
	}
}

cargo.mydomain.com, app1.mydomain.com {
	reverse_proxy 127.0.0.1:8080
}
```

This needs a new name in the list for each app. The [proxy page](proxy.md) shows how to cover every app
at once, and how to use Nginx Proxy Manager, Cloudflare or a proxy on another machine.

## 4. Sign in

1. Open `https://cargo.mydomain.com` and paste the key.
2. Open **Host Settings**, set **Base domain** to `mydomain.com` and save. Leave it blank if you chose
   [wildcard plus one name](addresses.md#wildcard-plus-one-name).
3. Save the key, `.env` and `data/platform.key` in your password manager. Without `platform.key`, a
   backup of your data won't start.

Next: [deploy an app](deploy.md). To change anything else, see [settings](settings.md).
