FROM ubuntu:24.04 AS launcher
RUN apt-get update && apt-get install -y --no-install-recommends gcc libc6-dev libseccomp-dev && rm -rf /var/lib/apt/lists/*
COPY pb1/launcher.c /src/launcher.c
RUN gcc -O2 -Wall -Wextra -Werror /src/launcher.c -lseccomp -o /launcher

FROM ubuntu:24.04 AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends libseccomp2 && rm -rf /var/lib/apt/lists/* && mkdir /data && chown 10001:10001 /data
COPY --from=launcher /launcher /usr/local/bin/esky-launcher
COPY pb1/bin/pocketbase /usr/local/bin/pocketbase
COPY pb2/target/release/esky-gateway /usr/local/bin/esky-gateway
USER 10001:10001
ENTRYPOINT ["/usr/local/bin/esky-gateway","/data","/usr/local/bin/pocketbase","/usr/local/bin/esky-launcher","0.0.0.0:8080"]

FROM runtime AS test
USER root
RUN apt-get update && apt-get install -y --no-install-recommends python3 && rm -rf /var/lib/apt/lists/*
COPY pb2/test_gateway.py /opt/pb2/test_gateway.py
COPY pb1/fixtures /opt/pb2/fixtures
USER 10001:10001
ENTRYPOINT ["python3","/opt/pb2/test_gateway.py"]
