# Install on a server

The [quick start](../README.md#quick-start) binds to loopback. For a server you need
a domain, one DNS record and an HTTPS proxy. Examples here use `example.com` throughout.

You need Linux on AMD64 with Docker and Compose 2.24 or later. There is an ARM64 image too, but it is
untested on real ARM64 hardware.

## 1. Point the names at your server

| Name | Record | What it's for |
| --- | --- | --- |
| `manage.example.com` | covered by the wildcard | The dashboard and API |
| `*.example.com` | `A` → your server's address | One name per app: `notes` is `notes.example.com` |

**Only for your own network?** Add the same wildcard to your local DNS, such as Pi-hole, AdGuard Home or
your router, with the server's private address.

## 2. Start it

Use the repository's [`compose.yaml`](../compose.yaml). It adds the settings a server should have:
a loopback-only port, resource limits, a read-only filesystem and HTTPS-only cookies.

```sh
mkdir -p /opt/cargopants && cd /opt/cargopants
curl -fsSLO https://raw.githubusercontent.com/dellarb/cargopants/main/compose.yaml
cat > .env <<EOF
PLATFORM_IMAGE=ghcr.io/dellarb/cargopants:latest
MANAGEMENT_HOST=manage.example.com
EOF
docker compose pull
docker compose up -d --wait
docker compose logs platform
```

The log shows your sign-in key once. Everything the platform stores is in `/opt/cargopants/data`.

## 3. Put HTTPS in front

Send both names to `127.0.0.1:8080` and keep the original `Host` header. With Caddy:

```caddyfile
{
	servers {
		strict_sni_host on
	}
}

manage.example.com, notes.example.com {
	reverse_proxy 127.0.0.1:8080
}
```

This needs a new name in the list for each app. To set it up once for every app, use
[one wildcard certificate](reference/reverse-proxy.md#one-wildcard-for-every-app). Using Nginx Proxy
Manager, or a proxy on another machine? See the [proxy reference](reference/reverse-proxy.md).

## 4. Sign in

1. Open `https://manage.example.com` and paste the key.
2. Set **Host Settings → Base domain** to `example.com`. Without it, apps are at
   `notes.manage.example.com`.
3. Save the key, `.env` and `data/platform.key` in your password manager. A backup of the data
   directory won't start without `platform.key`.

Next: [deploy an app](deploy.md).

## Settings

Everything has a working default. To change one, put it in `.env` and run `docker compose up -d`.

| Variable | Default | Meaning |
| --- | --- | --- |
| `MANAGEMENT_HOST` | `manage.localhost` | Where the dashboard and API answer |
| `MANAGEMENT_KEY` | generated | Your own sign-in key, 32–256 printable ASCII characters without spaces. A new value [replaces the old one](reference/credentials.md#replacing-the-management-key) |
| `PLATFORM_IMAGE` | built from source | The image to run. Pin a version tag to upgrade by hand |
| `PLATFORM_DATA_PATH` | `./data` | Where everything is stored |
| `PLATFORM_HTTP_PORT` | `8080` | The port on `127.0.0.1` for your proxy |
| `PLATFORM_MEM_LIMIT` | `3g` | Memory for everything: 512 MiB, plus about 256 MiB per awake app |
| `PLATFORM_CPUS` | `2` | CPUs for everything |
| `TRUSTED_PROXIES` | `gateway` | Whose word to take for a visitor's address. **Set it empty if you publish the port beyond `127.0.0.1`.** [More](reference/reverse-proxy.md#what-each-app-sees-as-its-client-d43) |

The rest are in [configuration names](reference/naming.md). Limits that change while it runs, such as
how many apps stay awake, are under **Host Settings**.
