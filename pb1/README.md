# PB1 diagnostic

Pinned unmodified PocketBase v0.40.6, verified against GitHub release asset SHA-256 digests. Python fixture driver and a small C launcher are **test harnesses**, not the final Rust supervisor. No new runtime backend or gateway yet.

```sh
bash pb1/download.sh
docker build -t esky:pb1-local pb1
mkdir -p pb1-data
sudo chown 10001:10001 pb1-data
docker run --rm --read-only --network none --cap-drop ALL --security-opt no-new-privileges:true -v "$PWD/pb1-data:/data" esky:pb1-local --output /data/baseline.json
docker run --rm --read-only --network none --cap-drop ALL --security-opt no-new-privileges:true -v "$PWD/pb1-data:/data" esky:pb1-local --launcher /usr/local/bin/pb1-launcher --output /data/restricted.json
```

Synthetic fixture migration, native route, frontend, auth and record API, isolated data, restart and HTTP timing. The baseline deliberately exercises cross-app reads/writes and HTTP requests against synthetic files only to establish positive controls. The restricted run must deny them, as well as command execution, release writes, proc reads and inherited secrets. The test uses loopback and no external network; it cannot prove IP egress filtering, syscall coverage, full hostile-code isolation, resource limits, file upload/realtime, migration abuse, ten-worker scaling or independent export/import yet.

The launcher requires ABI >= 6 and exits 125 on missing enforcement or setup failure; it applies Landlock filesystem/TCP/signal/abstract-socket scopes and a supplementary seccomp deny policy before exec. Do not claim this is a complete security boundary. The initial syscall policy is deliberately restrictive and may reveal compatibility failures. The launcher trusts its arguments and requires validated supervisor-owned paths; production path resolution, hardlink protection, CPU/memory limits, metadata visibility, native helper tests and egress proxy remain open. The two-run CI uses ordinary Docker settings, not privileged containers. No image is published.

## Extended PB1

Initial baseline/restricted runs passed native AMD64 and ARM64 with Linux 7.0 and Landlock ABI 8 ([CI](https://github.com/dellarb/esky/actions/runs/47965330689)). The extended suite adds ten simultaneous workers, 300 authenticated record requests, summed RSS/PSS, native SSE subscriptions and multipart file upload/download, a fixed runaway hook killed by the external supervisor, and an offline copy started under unmodified PocketBase. It also runs a static native helper under the exact launcher policy against synthetic sibling/control-plane files, actual local sockets and process signalling, and checks descriptor/file-size hard limits. Native helper metadata visibility is reported rather than hidden. All extended results are pending CI.

The 512-descriptor and 64 MiB single-file hard limits are experimental; the latter is NOT a database/disk quota. Whole-container CPU, RAM and PID limits are passed by Docker. There is still no hard per-app RSS, CPU fairness or total disk limit, no automatic worker deadline supervisor, no hostile migration test, and no production export API. The offline copy is a portability demonstration, not an Esky archive format. No external egress is enabled. Native syscall checks are representative, not an exhaustive audit.
