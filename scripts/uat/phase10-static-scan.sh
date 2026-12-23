#!/usr/bin/env bash
# Static scan of the delegated administration path for credential leakage.
# Prints file:line locations only, never matched text.
# Exit: 0 = scanned, clean; 1 = findings; 2 = inputs missing/stale (NOT a pass).
set -uo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$root" || exit 2
missing=0 hits=0
# Repo-root markers and every input the scan reads.
for f in Cargo.toml contract/openapi.yaml src/delegated.rs src/lifecycle.rs \
  src/portability.rs src/db.rs src/api.rs launcher/provision/pb_hooks/provision.pb.js; do
  [ -f "$f" ] || { echo "MISSING input: $f"; missing=1; }
done
[ $missing -eq 0 ] || { echo "static scan: INPUTS MISSING (not a pass)"; exit 2; }

lines() { grep -nE -- "$2" "$1" | cut -d: -f1 | paste -sd, -; }
# must_find file pattern label: positive control, proves the pattern can match.
must_find() {
  local n; n=$(lines "$1" "$2")
  if [ -z "$n" ]; then echo "STALE control: $3 not found in $1"; missing=1
  else echo "control ok: $3 ($1: $n)"; fi
}
# must_not file pattern label
must_not() {
  local n; n=$(lines "$1" "$2")
  if [ -n "$n" ]; then echo "HIT $3 in $1 lines: $n"; hits=1; else echo "clean: $3 in $1"; fi
}

# Positive controls against the real identifiers.
must_find src/delegated.rs 'struct Identity' 'managed Identity struct'
must_find src/delegated.rs 'delegated\.identity' 'sealed identity AAD'
must_find src/delegated.rs 'INSERT INTO delegated_admin' 'sealed identity insert'
must_find src/delegated.rs 'pub const SETTINGS_ENV' 'settings-key env constant'
must_find src/lifecycle.rs 'SETTINGS_ENV' 'settings-key env use'
must_find src/lifecycle.rs '\.env_clear\(\)' 'worker env cleared'
[ $missing -eq 0 ] || { echo "static scan: INPUTS STALE (not a pass)"; exit 2; }

# Managed identity fields (password/next/settings_key) stay inside delegated.rs.
for f in src/lifecycle.rs src/portability.rs src/db.rs src/api.rs; do
  must_not "$f" 'identity\.(password|next|settings_key)|(^|[^[:alnum:]_])Identity \{' 'managed identity field access outside delegated.rs'
  # db.rs has one insert of its own: a rollback puts back the sealed bytes it saved, unread.
  [ "$f" = src/db.rs ] || must_not "$f" 'INSERT (OR [A-Z]+ )?INTO delegated_admin' 'delegated_admin insert outside delegated.rs'
done
must_find src/db.rs 'let sealed = b64\(\)\.decode\(&i\.sealed\)' 'stored identity restored as sealed bytes'
inserts=$(grep -cE 'INTO delegated_admin' src/db.rs)
if [ "$inserts" != 1 ]; then echo "HIT $inserts delegated_admin inserts in src/db.rs, expected the sealed restore only"; hits=1; fi
# The sealed column is written only by delegated.rs.
must_not src/delegated.rs 'INSERT INTO [a-z_]+\(.*(token|password|secret)' 'credential column persisted in plain'
# No logging/printing at all in the delegated path.
must_not src/delegated.rs '(tracing|log)::[a-z]+!|\b(e?println|dbg)!' 'log/print macro'
# Worker spawn: the only env var may be the settings key; no credential argv.
n=$(grep -nE '\.env\(' src/lifecycle.rs | grep -vE 'SETTINGS_ENV' | cut -d: -f1 | paste -sd, -)
if [ -n "$n" ]; then echo "HIT worker env other than settings key in src/lifecycle.rs lines: $n"; hits=1
else echo "clean: worker env limited to settings key in src/lifecycle.rs"; fi
must_not src/lifecycle.rs '\.arg\(.*(password|secret|token|settings_key|identity)' 'credential in worker argv'
# Provisioning hook must not log/print the credential-bearing request.
must_not launcher/provision/pb_hooks/provision.pb.js 'console\.|\$app\.logger\(\)' 'hook logging'

if [ $hits -ne 0 ]; then echo "static scan: HITS"; exit 1; fi
echo "static scan: CLEAN"
