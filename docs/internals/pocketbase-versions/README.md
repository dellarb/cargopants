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
| 0.43.1 | Supported (amd64 validated, legacy pin; Go 1.27.5) | [0.43.1](0.43.1.md) |
| 0.42.3 | Supported (amd64 validated; Go 1.27.4, two CPU-only advisories) | [0.42.3](0.42.3.md) |
| 0.41.1 | Supported, **minimum** of the security floor (amd64 validated; Go 1.27.3, CPU-only advisories) | [0.41.1](0.41.1.md) |
| 0.40.6 | Withdrawn (D148): tested, not shipped — Go 1.27.3 and x/net v0.61.0 advisories | [0.40.6](0.40.6.md) |
| 0.39.11 | Withdrawn (D148): tested, not shipped — Go 1.26.6 and x/net v0.58.0 advisories | [0.39.11](0.39.11.md) |

The catalogue is the security floor (D148): **0.41.1** as the minimum, then 0.42.3, 0.43.1
and 0.43.3 (the default for new apps). 0.39.11 and 0.40.6 were tested and passed on
2026-12-27 but are withdrawn: their prebuilt binaries are on older Go toolchains and
`golang.org/x/net` versions with published advisories that no prebuilt binary can be
patched for. Their records keep the dated evidence. A gateway refuses to start while an app
is still pinned to a withdrawn version and names the app (D84); move it to a supported
runtime with an explicit runtime upgrade first.

Every supported release is served by the public mirror
(`github.com/dellarb/cargopants-runtimes`, D138), and the official host is the fallback.
There is no per-version archive location in the lock (the D146 one was removed with its
last users, D148): GitHub has no v0.41.x release and the newer lines are served by the
official host and the mirror.
