# Troubleshooting

Start with the log: `docker compose logs`.

## Getting in

**I lost the management key.** [Set a new one](keys.md#change-the-management-key) in `.env`.

**`cargopants.localhost` doesn't open.** It only works on the machine that runs Docker. From another
computer, open `http://<server IP>:8080` ([LAN addresses](addresses.md#try-it-on-your-lan)) or use
`ssh -L 8080:localhost:8080 you@server`. If your browser doesn't know `.localhost` names,
use Chrome, Edge or Firefox, or add them to your hosts file, one for the dashboard and one per app:

```text
127.0.0.1 cargopants.localhost app1.localhost
```

**"No pocket by that name".** The request arrived, but its name matches no app and isn't
the dashboard's address. Once an address is configured, opening the server by its IP does this. Check the name, the
[base domain](addresses.md#check-it), and that your proxy keeps the original `Host` header.

**"Local-only address" or "Temporary LAN app addresses".** No domain is configured. That's fine for a
trial ([LAN addresses](addresses.md#try-it-on-your-lan)). For real use, set `BASE_DOMAIN` to
[a domain of your own](addresses.md) behind HTTPS.

**I sign in and land back at the sign-in page.** `COOKIE_SECURE` is `true` but the page is plain HTTP.
Use HTTPS, or the quick start's Compose file for a trial.

## Apps

**"Nothing in this pocket yet".** The app has no live release. Open **Releases** and choose **Deploy**.

**A deploy failed.** Check the app's **Logs** and the
[activation result](../contract/SKILL-reference.md). Code recovery keeps any migrations already applied.

- `reverted` means the previous code started successfully. Fix the new release before trying again.
- `revert_failed` means both starts failed. The previous version stays selected. Check both errors and deploy a working release.
- A failed first launch leaves the app undeployed. Correct the error and deploy again.

**An interrupted restore is still in maintenance.** Check the host log for storage or permission
errors. Preserve the rollback files. Recovery retries automatically while other apps can serve.

**`runtime_unavailable`.** PocketBase couldn't be downloaded. [Allow outbound HTTPS](limits.md#downloads-from-the-internet), then try
again. Running apps aren't affected.

**The first visit is slow.** Apps sleep when idle and wake on a request. Set the app's mode to **Always
on** to keep it awake.

**An app has the wrong address.** Set [`BASE_DOMAIN`](addresses.md) in `.env`. If the new address works but the
old one still shows, choose **Make primary** beside it under **App Settings → Hostnames**.

## The container won't start

`docker compose logs` gives the reason. Nothing is changed when it refuses to start.

**The data folder has the wrong owner.** It must belong to user `10001`. Fix the top folder only, and never
make it writable by everyone:

```sh
sudo chown 10001:10001 /opt/cargopants/data
```

With rootless Docker or user namespaces the number is different. See
[data directory](internals/isolation.md#data-directory-ownership-and-user-namespaces).

**The encryption key is missing or wrong.** Put the original `data/platform.key` or `ENCRYPTION_KEY` back.
[Don't make a new one](keys.md#the-encryption-key).

**It must start as root.** Use the supplied `compose.yaml` without changing `user` or `cap_add`. It drops
root before serving.

**It names an app on an old PocketBase version.** Go back to the previous image, move that app to a
[supported version](upgrade.md#upgrade-an-apps-pocketbase), then upgrade again.

## Still stuck?

Open an issue with the log and what you did. Remove any keys first. For a security problem, follow the
[security policy](../SECURITY.md) instead.
