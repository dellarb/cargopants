# PocketBase versions

Status history for the PocketBase runtimes this platform supports. `pocketbase.lock` is the
supported catalogue; a record without a lock entry is validated history, not supported. Each
record carries the date tested, official source, zip SHA-256 checksums, the commands and
results, the architecture (native or emulated), pass/fail and gaps.

Before adding a version, review the upstream release notes and run
`scripts/add-pocketbase.sh <version>`, then keep its record current (D84). Never ship a
version with a known upstream regression.

No image carries these binaries (D137). The script's `fetch-pocketbase.sh` step downloads both
architectures from the same URL and checksum the gateway uses, and its e2e run covers them from
the test image's copies.

| Version | Status | Record |
| --- | --- | --- |
| 0.43.3 | Supported, newest default (amd64 validated) | [0.43.3](0.43.3.md) |
| 0.43.2 | Validated, not shipped: upstream regression fixed in 0.43.3 | [0.43.2](0.43.2.md) |
| 0.43.1 | Supported (amd64 validated, legacy pin) | [0.43.1](0.43.1.md) |
| 0.42.3 | Supported (amd64 validated) | [0.42.3](0.42.3.md) |
