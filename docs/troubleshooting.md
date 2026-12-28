# Troubleshooting

Start with the log: `docker compose logs`.

## Getting in

**I lost the sign-in key.** Set `MANAGEMENT_KEY` to a new one, 32 characters or more, and run
`docker compose up -d`. Sign in with it, then revoke the old key under **Keys**.

**`manage.localhost` doesn't open.** It only works on the machine that runs Docker. From another
computer, use `ssh -L 8080:localhost:8080 you@server`. If your browser doesn't know `.localhost` names,
use Chrome, Edge or Firefox, or add them to your hosts file, one for the dashboard and one per app:

```text
127.0.0.1 manage.localhost pockets.manage.localhost
```

**"No pocket by that name".** The request arrived, but its name matches no app and isn't
`MANAGEMENT_HOST`. Opening the server by its IP address does this. Check the name, and that your proxy
keeps the original `Host` header.

**I sign in and land back at the sign-in page.** `COOKIE_SECURE` is `true` but the page is plain HTTP.
Use HTTPS, or the quick start's Compose file for a trial.

## Apps

**"Nothing in this pocket yet".** The app has no live release. Open **Releases** and choose **Deploy**.

**A deploy failed.** Check the app's **Logs** and the
[activation result](../contract/SKILL-reference.md). Code recovery keeps any migrations already applied.

- `reverted` means the previous code started successfully. Fix the new release before trying again.
- `revert_failed` means both starts failed. The previous version stays selected and the mode
  stays unchanged. Check both errors and deploy a working release.
- A failed first launch leaves the app undeployed. Correct the error and deploy again.

**An interrupted restore is still in maintenance.** Check the host log for storage or permission
errors. Preserve the rollback files. Recovery retries automatically while other apps can serve.

**`runtime_unavailable`.** Check [outbound HTTPS and the runtime cache](reference/production.md#pocketbase-downloads).
The gateway tries the mirror and then the official site. Retry once connectivity returns.

**The first visit is slow.** Apps sleep when idle and wake on a request. Set the app's mode to **Always
on** to keep it awake.

**An app has the wrong address.** Set **Host Settings → Base domain**.

## Still stuck?

Open an issue with the log and what you did. Remove any keys first. For a security problem, follow the
[security policy](../SECURITY.md) instead.
