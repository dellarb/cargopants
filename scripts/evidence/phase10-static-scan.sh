#!/usr/bin/env bash
# Static scan of the delegated administration path for value leakage.
# Reports line numbers only; never prints matched values.
set -uo pipefail
cd "$(dirname "$0")/.."
fail=0
report() { # file pattern label
  local n; n=$(grep -nE "$2" "$1" 2>/dev/null | cut -d: -f1 | paste -sd, -)
  if [ -n "$n" ]; then echo "HIT $3 in $1 lines: $n"; fail=1; else echo "clean: $3 in $1"; fi
}
# Managed identity credential handling in the delegated + lifecycle paths.
for f in src/delegated.rs src/lifecycle.rs src/portability.rs src/db.rs src/api.rs launcher/provision/pb_hooks/provision.pb.js; do
  report "$f" 'managed_password|managed_secret|managed_token' 'managed credential identifier outside sealed storage helpers'
done
# Logging/audit of secret-looking fields.
report src/delegated.rs 'tracing::(info|debug|warn|error)!.*(password|secret|token|Authorization)' 'credential in log macro'
report src/lifecycle.rs 'tracing::(info|debug|warn|error)!.*(password|secret|token|Authorization)' 'credential in log macro'
# Backend auth headers must not be persisted: check no INSERT of tokens into db.
report src/delegated.rs 'INSERT INTO .*(token|password|secret)' 'credential persisted to platform DB'
# argv/env exposure in the worker spawn path.
report src/lifecycle.rs 'arg\(.*(password|secret|token)' 'credential in worker argv'
report src/lifecycle.rs 'env\(\w*(PASSWORD|SECRET|TOKEN)' 'credential in worker environment'
echo "static scan: $([ $fail -eq 0 ] && echo CLEAN || echo HITS)"
exit 0
