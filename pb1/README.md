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
