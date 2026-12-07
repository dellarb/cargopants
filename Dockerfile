# M1 packaging smoke test. Build the native Linux release binary first.
# Ubuntu 24.04 matches the current native CI toolchain/glibc baseline.
FROM ubuntu:24.04
RUN mkdir -p /data && chown 10001:10001 /data
COPY --chmod=0755 target/release/esky /usr/local/bin/esky
USER 10001:10001
WORKDIR /data
ENTRYPOINT ["/usr/local/bin/esky"]
CMD ["js-probe", "/data/probe"]
