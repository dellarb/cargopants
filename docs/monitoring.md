# Alerts, logs and email

## Get alerts

Open **Host Settings → Notifications** and add a webhook, Telegram, email, or all three. Press **Test**
after saving.

You get a message when an app crashes or won't start, a deploy or backup fails, a scheduled job is missed
or fails, a limit is reached, or the disk is nearly full. To silence one app, turn off **Notifications** in
its settings.

| Service | What to do |
| --- | --- |
| Slack, Mattermost and similar | Paste the incoming webhook address |
| Email | Set up [email](#send-email-from-apps) first, then add recipients |
| ntfy | Use the topic address, such as `https://ntfy.sh/<topic>`, with the headers below |

```text
X-Template: yes
X-Title: {{.title}}
X-Message: {{.message}}
```

## Read logs

| Log | What's in it | Where |
| --- | --- | --- |
| App | The app's output, starts, stops and crashes | The app's **Logs** tab |
| PocketBase | Requests and errors PocketBase records itself | The second tab on the same page |
| Server | Sign-ins, settings changes and why apps stopped | **Logs** in the top menu, or `docker compose logs` |

How long app and server logs are kept is under [Host Settings](settings.md#host-settings). PocketBase
manages its own log and keeps five days by default.

To send the server log to syslog, change `logging` in `compose.yaml`:

```yaml
    logging:
      driver: syslog
      options:
        syslog-address: "udp://192.168.1.5:514"
```

## Check the server is healthy

```sh
cd /opt/cargopants
docker compose ps      # should say "healthy"
docker compose logs
```

"Healthy" means the dashboard answers. It doesn't cover each app, so set up alerts for those. **Host
Settings** shows free disk and how many apps are awake.

Cargo Pants starts again after a reboot. It stays stopped if you stopped it yourself.

## Send email from apps

Set up one mail account and any app can use it, without seeing its password.

1. In **Host Settings → Email**, enter your mail server and a **From** address it lets you use. Port 465
   uses TLS. Any other port uses STARTTLS.
2. Save, then choose **Send test email**.
3. In each app that needs it, open **App Settings → Email** and turn on **Use host mail**.

This replaces the app's own mail settings, and turning it off again leaves the app with none. Mail isn't
queued: if your mail server is down, the app's send fails.
