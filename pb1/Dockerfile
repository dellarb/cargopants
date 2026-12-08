FROM ubuntu:24.04 AS build
RUN apt-get update && apt-get install -y --no-install-recommends gcc libc6-dev libseccomp-dev && rm -rf /var/lib/apt/lists/*
COPY launcher.c /src/launcher.c
RUN gcc -O2 -Wall -Wextra -Werror /src/launcher.c -lseccomp -o /launcher

FROM ubuntu:24.04
RUN apt-get update && apt-get install -y --no-install-recommends python3 libseccomp2 && rm -rf /var/lib/apt/lists/* && mkdir /data && chown 10001:10001 /data
COPY --from=build /launcher /usr/local/bin/pb1-launcher
COPY bin/pocketbase /usr/local/bin/pocketbase
COPY probe.py /opt/pb1/probe.py
COPY fixtures /opt/pb1/fixtures
USER 10001:10001
ENTRYPOINT ["python3","/opt/pb1/probe.py","/usr/local/bin/pocketbase","--root","/data"]
