#!/usr/bin/env bash
# End-to-end agent workflow against the management API using only a URL and
# a key. Mirrors the dashboard flows and contract/SKILL.md.
#
# Required environment:
#   API                 management base URL, e.g. https://manage.example.com
#   KEY                 a host key (never put a key in a URL or echo it)
#   SUPERUSER_PASSWORD  password for the app's first PocketBase superuser (8-71 characters)
# Optional environment:
#   APP_ID              app to create            (default: example)
#   SUPERUSER_EMAIL     that superuser's email    (default: admin@example.com)
#   BASE_DOMAIN         optional app base for <id>.<base> hostnames (skipped if unset)
#   EXAMPLE_GREETING    ordinary variable the example hook reads (default: hello)
#   EXAMPLE_SECRET      secret variable value (only sent if set)
#   RELEASE_ZIP         release archive to upload (.zip, .tar.gz/.tgz or .tar;
#                       default: examples/release.zip)
#   RELEASE_NOTES       optional plain-text note shown beside the version (D58)
# Prerequisites: curl, python3 (for packaging and JSON summaries).
#
# The same result is available in the browser: open $API and sign in with
# the host key — see the Dashboard section of the repo README.
set -euo pipefail

: "${API:?set API to the management base URL}"
: "${KEY:?set KEY to a host key}"
APP_ID="${APP_ID:-example}"
RELEASE_ZIP="${RELEASE_ZIP:-examples/release.zip}"
case "$RELEASE_ZIP" in
  *.tar.gz|*.tgz) RELEASE_CT="application/gzip" ;;
  *.tar) RELEASE_CT="application/x-tar" ;;
  *) RELEASE_CT="application/zip" ;;
esac
SUPERUSER_EMAIL="${SUPERUSER_EMAIL:-admin@example.com}"
SUPERUSER_PASSWORD="${SUPERUSER_PASSWORD:?set SUPERUSER_PASSWORD (8-71 characters)}"

api() { # api METHOD PATH [JSON_BODY]
  local method="$1" path="$2" body="${3:-}"
  if [ -n "$body" ]; then
    curl -fsS -X "$method" -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
      -d "$body" "$API$path"
  else
    curl -fsS -X "$method" -H "Authorization: Bearer $KEY" "$API$path"
  fi
}

echo "== who am I (must be a host key) =="
api GET /api/v1/info | python3 -m json.tool

if [ -n "${BASE_DOMAIN:-}" ]; then
  echo "== set the app base =="
  api PATCH /api/v1/host/settings "{\"base_domain\":\"$BASE_DOMAIN\"}" | python3 -m json.tool
fi

echo "== provision the app (undeployed; no worker runs yet) =="
api POST /api/v1/apps "$(APP_ID="$APP_ID" SUPERUSER_EMAIL="$SUPERUSER_EMAIL" SUPERUSER_PASSWORD="$SUPERUSER_PASSWORD" python3 -c '
import json, os
print(json.dumps({
    "id": os.environ["APP_ID"],
    "superuser": {"email": os.environ["SUPERUSER_EMAIL"], "password": os.environ["SUPERUSER_PASSWORD"]},
}))')" | python3 -m json.tool

echo "== variables (one atomic patch; the secret is write-only) =="
VARS=$(EXAMPLE_GREETING="${EXAMPLE_GREETING:-hello}" EXAMPLE_SECRET="${EXAMPLE_SECRET:-}" python3 -c '
import json, os
variables = {"EXAMPLE_GREETING": {"value": os.environ["EXAMPLE_GREETING"]}}
if os.environ.get("EXAMPLE_SECRET"):
    variables["EXAMPLE_SECRET"] = {"value": os.environ["EXAMPLE_SECRET"], "secret": True}
print(json.dumps({"variables": variables}))')
api PATCH "/api/v1/apps/$APP_ID/variables" "$VARS" | python3 -m json.tool

echo "== upload the release archive (stored, not activated) =="
# Optional release note (D58): plain text, 1-1000 characters, shown beside the
# version. Omit the header for no note; it is never editable afterwards.
RELEASE_NOTES="${RELEASE_NOTES:-}"
if [ -n "$RELEASE_NOTES" ]; then
  curl -fsS -X POST -H "Authorization: Bearer $KEY" -H "Content-Type: $RELEASE_CT" \
    -H "X-Release-Notes: $RELEASE_NOTES" \
    --data-binary "@$RELEASE_ZIP" "$API/api/v1/apps/$APP_ID/releases" | python3 -m json.tool
else
  curl -fsS -X POST -H "Authorization: Bearer $KEY" -H "Content-Type: $RELEASE_CT" \
    --data-binary "@$RELEASE_ZIP" "$API/api/v1/apps/$APP_ID/releases" | python3 -m json.tool
fi

echo "== activate version 1.0.0 (can take up to ~58 s) =="
# On a 504 activation_timeout, poll GET /api/v1/apps/$APP_ID/active and match
# details.attempt_id instead of retrying blindly (contract/SKILL.md section 3).
api PUT "/api/v1/apps/$APP_ID/active" '{"version":"1.0.0"}' | python3 -m json.tool

echo "== status and recent logs =="
api GET "/api/v1/apps/$APP_ID" | python3 -m json.tool
api GET "/api/v1/apps/$APP_ID/logs?limit=20" | python3 -m json.tool

cat <<EOF

Done. The app hostname now serves the active release; try /api/hello on it.
Backup (host key): create one, then download it by the "id" in the answer. The ZIP is not encrypted.
  curl -X POST -H "Authorization: Bearer \$KEY" -H "Content-Type: application/json" -d '{}' \\
    "\$API/api/v1/apps/$APP_ID/backups"
  curl -H "Authorization: Bearer \$KEY" -o "$APP_ID-backup.zip" \\
    "\$API/api/v1/apps/$APP_ID/backups/<id>/download"
Permanent deletion, only when intended (exact ID confirmation required):
  curl -X DELETE -H "Authorization: Bearer \$KEY" "\$API/api/v1/apps/$APP_ID?confirm=$APP_ID"
EOF
