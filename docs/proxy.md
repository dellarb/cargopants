# Put HTTPS in front

Cargo Pants speaks plain HTTP on port 8080. A reverse proxy in front of it handles HTTPS. First
[choose your addresses](addresses.md), so you know which names the proxy must answer.

| Your setup | Go to |
| --- | --- |
| Caddy on the same machine | [Caddy](#caddy) |
| Plain nginx | [nginx](#nginx) |
| Nginx Proxy Manager | [Nginx Proxy Manager](#nginx-proxy-manager) |
| Cloudflare Tunnel or similar | [Cloudflare](#cloudflare) |
| Any proxy on a different machine | [A proxy on another machine](#a-proxy-on-another-machine) |

## What every proxy must do

1. Send the dashboard's name and your apps' names to port 8080, over plain HTTP.
2. Keep the original `Host` header. Cargo Pants uses it to pick the app.
3. Allow WebSockets, if any app uses them.
4. Refuse a request that is encrypted for one name but asks for another. The Caddy and nginx examples here
   do this. [Why it matters](#mismatched-names).

Keep port 8080 itself away from the internet.

## Caddy

### One certificate per app

Run the supplied [Caddyfile](../examples/Caddyfile) on the same machine:

```sh
MANAGEMENT_HOST=cargopants.mydomain.com APP_HOSTS="app1.mydomain.com, app2.mydomain.com" \
  caddy run --config examples/Caddyfile
```

Caddy gets a certificate for each name, so each must already point at this machine. Add every new app to
`APP_HOSTS`.

### One wildcard for every app

With `BASE_DOMAIN=mydomain.com`, one wildcard covers the dashboard at `cargopants.mydomain.com` and every
app. Set this up once and new apps need no proxy changes. Caddy proves you own the domain through DNS, so
it needs a module for your DNS provider.

1. Get a Caddy that includes the module from [caddyserver.com/download](https://caddyserver.com/download),
   or build one with `xcaddy build --with github.com/caddy-dns/cloudflare`.
2. Create an API token that can edit your DNS. For Cloudflare, choose **Zone → DNS → Edit** and limit it
   to this one domain. Keep it out of Git and your shell history.
3. Run the supplied [Caddyfile.wildcard](../examples/Caddyfile.wildcard), with the wildcard your
   apps use:

   | Your apps are at | `APP_WILDCARD` |
   | --- | --- |
   | `app1.mydomain.com` | `*.mydomain.com` |
   | `app1.cargo.mydomain.com` | `*.cargo.mydomain.com` |

   ```sh
   APP_WILDCARD="*.mydomain.com" CLOUDFLARE_API_TOKEN=… \
     caddy run --config examples/Caddyfile.wildcard --adapter caddyfile
   ```

   To put the dashboard outside the wildcard, add its name to the list as well:
   `APP_WILDCARD="*.mydomain.com, cargo.mydomain.com"`. It needs its own DNS record, and Caddy gets its own
   certificate for it, as for an app's own domain below.

For another DNS provider, change the `acme_dns` line to the one its module documents.

This file is tested with Caddy's own test certificates. Getting a real one from Let's Encrypt is **not
tested here**.

## nginx

You supply the certificate, for example from Certbot. This site covers the dashboard and every app under one
wildcard. For [wildcard plus one name](addresses.md#wildcard-plus-one-name), list both names in
`server_name`.

```nginx
map $http_upgrade $connection_upgrade {
    default upgrade;
    ''      "";
}

server {
    listen 443 ssl;
    server_name *.mydomain.com;
    ssl_certificate     /etc/ssl/mydomain/fullchain.pem;
    ssl_certificate_key /etc/ssl/mydomain/privkey.pem;

    # Refuse a request encrypted for one name that asks for another.
    if ($ssl_server_name != $host) { return 421; }

    client_max_body_size 3g;             # backups you import can be this big

    location / {
        proxy_pass http://127.0.0.1:8080;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $connection_upgrade;
        proxy_buffering off;             # realtime updates arrive at once
        proxy_request_buffering off;
        proxy_read_timeout 600s;
    }
}
```

If nginx has other HTTPS sites, add the `if` line to those as well.

## Nginx Proxy Manager

> **Not tested** with a running Nginx Proxy Manager. [Check it](#check-your-proxy) when you're done.

1. Let it reach Cargo Pants. If it runs on a different machine, follow
   [a proxy on another machine](#a-proxy-on-another-machine). If it runs in Docker on the same machine,
   put both on one network. Save this beside `compose.yaml` as `compose.override.yaml`:

   ```yaml
   services:
     platform:
       ports: !reset []        # no port on the host; the proxy uses the network below
       networks: [proxy]
   networks:
     proxy:
       external: true          # the network Nginx Proxy Manager is on
   ```

2. Add a Proxy Host with these values:

   | Field | Value |
   | --- | --- |
   | Domain names | The names from the [option you chose](addresses.md#other-options), such as `*.mydomain.com` |
   | Scheme | `http` |
   | Forward hostname | `platform` on a shared network, or the server's address |
   | Forward port | `8080` |
   | Websockets support | On |
   | SSL certificate | One that covers those names. A wildcard needs the DNS challenge |

3. In **Advanced**, add the line from [mismatched names](#mismatched-names).
4. In `.env`, set `TRUSTED_PROXIES` to the proxy's own address, so apps see
   [each visitor's address](#visitor-addresses).

## Cloudflare

> **Not tested here.** [Check it](#check-your-proxy) when you're done.

Cloudflare can hold the certificate and send traffic through a tunnel that runs on your server. Point the
tunnel at `http://127.0.0.1:8080` and keep the original `Host` header. You don't need Caddy as well.

Check that:

- your certificate covers your addresses. The free one covers `app1.mydomain.com`, not
  `app1.cargo.mydomain.com`
- apps see each visitor's address and not Cloudflare's
- its upload size and time limits suit you. A deploy can take 65 seconds

## Add an app's own domain

An app can use [any domain](addresses.md#give-an-app-its-own-domain), related to yours or not. The proxy needs
the name and a certificate for it:

| Proxy | What to do |
| --- | --- |
| Caddy, one certificate per app | Add the domain to `APP_HOSTS` |
| Caddy, wildcard | Add it after the wildcard: `APP_WILDCARD="*.mydomain.com, bookings.com.au"`. Your DNS token must be able to edit that domain too |
| nginx | Copy the `server` block, then change `server_name` and the two certificate lines |
| Nginx Proxy Manager | Add another Proxy Host with the same values and its own certificate |
| Cloudflare Tunnel | Add the domain to Cloudflare, then add it to the tunnel |

Then add the domain to the app in Cargo Pants. "No pocket by that name" means the proxy works and that last
step is missing.

## A proxy on another machine

The supplied `compose.yaml` only listens on the server itself (`127.0.0.1`), so a proxy elsewhere can't
reach it. Save this beside it as `compose.override.yaml`, with your server's private address. It needs
Compose 2.24.4 or later:

```yaml
services:
  platform:
    ports: !override
      - "192.168.1.20:8080:8080"
```

In `.env`, name the proxy's address:

```dotenv
TRUSTED_PROXIES=192.168.1.10
```

Run `docker compose up -d`, then use your firewall to let only the proxy reach port 8080.

**Change both together.** The default, `TRUSTED_PROXIES=gateway`, is only safe while the port stays on
`127.0.0.1`. With the port open and `gateway` still set, visitors could fake their address.

## Visitor addresses

`TRUSTED_PROXIES` says which proxy to believe about a visitor's address. Apps use that address for rate
limits, logs and address allow-lists.

| Setup | `TRUSTED_PROXIES` | Apps see |
| --- | --- | --- |
| Proxy on the same machine, supplied `compose.yaml` | `gateway` (already set) | The visitor's address |
| Proxy elsewhere, or in Docker | The proxy's address, or its network such as `172.20.0.0/24` | The visitor's address |
| Proxy not listed | Empty | The proxy's address |

Separate several with commas. You don't set anything per app.

## Keep the dashboard private

To put apps on the internet and the dashboard only on your network or VPN, give the dashboard its own port.

1. In `.env`:

   ```dotenv
   MANAGEMENT_LISTEN=0.0.0.0:8081
   ```

2. In `compose.yaml`, uncomment the line that publishes port 8081.
3. Run `docker compose up -d`.
4. Send app names from your public proxy to port 8080. Send the dashboard's name from a private proxy to
   port 8081, also over HTTPS.

Port 8080 then serves only apps and port 8081 only the dashboard. Never point a public proxy at 8081:
a different port or a private DNS name doesn't block anyone by itself.

Check it from the server:

```sh
curl -i -H 'Host: cargopants.mydomain.com' http://127.0.0.1:8081/openapi.json   # 200
curl -i -H 'Host: cargopants.mydomain.com' http://127.0.0.1:8080/openapi.json   # 404
curl -i -H 'Host: app1.mydomain.com' http://127.0.0.1:8081/                # 421
```

Then try the dashboard's address from outside your network. It should not answer.

## WebSockets

Apps can use `wss://` on their normal address. Caddy needs nothing extra. On other proxies, turn on
WebSocket support and set the idle timeout longer than your app's heartbeat.

An open connection keeps an app awake. If the server is short of app slots, it may close connections that
have been idle for 60 seconds, so your app should reconnect. See [limits](limits.md) for how many
can be open at once. PocketBase's own realtime updates don't use WebSockets and work through any proxy.

## Mismatched names

A browser names the site twice: once when it sets up encryption and once in the request. An attacker can
make them differ, for example to reach the dashboard through a public app's address. Your proxy must
refuse that, because Cargo Pants only sees the second name.

- **Caddy:** `strict_sni_host on`, already in both supplied files.
- **nginx and Nginx Proxy Manager:** add this to each HTTPS site, including the default one:

  ```nginx
  if ($ssl_server_name != $host) { return 421; }
  ```

## Check your proxy

Use a running app's name. The first two should print `200`:

```sh
mgmt=cargopants.mydomain.com
app=app1.mydomain.com
curl -sS -o /dev/null -w '%{http_code}\n' "https://$mgmt/api/v1/info"
curl -sS -o /dev/null -w '%{http_code}\n' "https://$app/api/health"
```

Then check that mismatched names are refused:

```sh
check_edge() {
  printf '%s HTTP/1.1\r\nHost: %s\r\nConnection: close\r\n\r\n' "$1" "$2" |
    openssl s_client -quiet -connect "$app:443" -servername "$app" |
    head -n 1
}

check_edge "GET https://$mgmt/api/v1/info" "$app"
check_edge "GET /api/v1/info" "$mgmt"
check_edge "CONNECT example.com:443" "$app"
```

Each should print `400` or `421`, or close the connection. Any answer from the dashboard, even `401`,
means the proxy let it through. If you use a wildcard, repeat with `app` set to an unused name.
