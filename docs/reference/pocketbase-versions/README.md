# PocketBase versions

Status history for the PocketBase runtimes this platform supports. `pocketbase.lock` is the
supported catalogue; a record without a lock entry is validated history, not supported. Each
record carries the date tested, official source, zip SHA-256 checksums, the commands and
results, the architecture (native or emulated), pass/fail and gaps.

Before adding a version, review the upstream release notes and run
`scripts/add-pocketbase.sh <version>`, then keep its record current (D84). Never ship a
version with a known upstream regression.

No image carries these binaries (D137). The script's `fetch-pocketbase.sh` step downloads both
architectures from the same locations and checksum the gateway uses, and its e2e run covers them
from the test image's copies.

A new release is acquired and validated from the official upstream: its checksums come from
upstream, and since the mirror does not have it yet, so does the zip. After publication the
gateway downloads it from the mirror first, with the official location as fallback (D138).

## Publish to the mirror (D138)

After the version is approved and committed, an operator with write access to the mirror
repository named by `pocketbase.lock` runs, with their own `gh` login:

```sh
scripts/publish-runtimes.sh            # zips that fetch-pocketbase.sh kept in build/zips
scripts/publish-runtimes.sh --verify   # check every public download against the lock
```

It publishes only zips that match the lock, one release per version with both architectures,
and leaves existing releases alone. Turn on release immutability in that repository so GitHub
enforces this too.

| Version | Status | Record |
| --- | --- | --- |
| 0.43.3 | Supported, newest default (amd64 validated; dependency-clean) | [0.43.3](0.43.3.md) |
| 0.43.2 | Validated, not shipped: upstream regression fixed in 0.43.3 | [0.43.2](0.43.2.md) |
| 0.43.1 | Supported (amd64 validated, legacy pin) | [0.43.1](0.43.1.md) |
| 0.42.3 | Supported (amd64 validated) | [0.42.3](0.42.3.md) |
| 0.41.1 | Supported (amd64 validated; older-line dependency findings recorded) | [0.41.1](0.41.1.md) |
| 0.40.6 | Supported (amd64 validated; older-line dependency findings recorded) | [0.40.6](0.40.6.md) |
| 0.39.11 | Supported (amd64 validated; 0.39.7 #7762 panic fix; older-line dependency findings recorded) | [0.39.11](0.39.11.md) |

Older lines (0.39.11, 0.40.6, 0.41.1) exist for apps that cannot move to the current line yet.
They carry older Go toolchain and `golang.org/x/net` versions with published advisories
(see each record); no new app is created on them unless the app's pin asks for one, and a
new app's default stays 0.43.3. Older releases are fetched from their archived GitHub
location when the mirror and the official host do not serve them (D146). 0.41.1 has no such
location (GitHub serves no v0.41.x release) and is served by the mirror (D147).
