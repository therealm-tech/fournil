# The image the Kubernetes and Docker runners start each run in: pi and the Node it runs on,
# git, and mise for the tools of the repository a run works in. Built from the repository's
# root, whose mise.toml and mise.lock pin node and pi.

FROM jdxcode/mise:2026.12.14@sha256:68ceb7211167d149314203a33d18f004085412d61b0187b2923b564b43586ea7 AS mise

FROM debian:13.8-slim@sha256:353279db7fe205451ab3aaf24621c31ce51c344b72fc8a1e9e8003dc03833747 AS tools

# hadolint ignore=DL3008
RUN apt-get update \
 && apt-get install --yes --no-install-recommends ca-certificates libatomic1 xz-utils \
 && rm -rf /var/lib/apt/lists/*
COPY --from=mise /usr/local/bin/mise /usr/local/bin/mise
WORKDIR /usr/local/src/fournil
COPY mise.toml mise.lock ./
COPY .mise/locks .mise/locks
ENV MISE_DATA_DIR=/opt/mise \
    MISE_CACHE_DIR=/tmp/mise-cache \
    MISE_TRUSTED_CONFIG_PATHS=/usr/local/src/fournil \
    MISE_YES=1
SHELL ["/bin/sh", "-eu", "-c"]
RUN mise install node \
 && mise install npm:@earendil-works/pi-coding-agent \
 && mkdir -p /opt/fournil \
 && cp -a "$(mise where node)" /opt/fournil/node \
 && cp -a "$(mise where npm:@earendil-works/pi-coding-agent)" /opt/fournil/pi \
 && printf '#!/bin/sh\nexec /opt/fournil/node/bin/node /opt/fournil/pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js "$@"\n' > /opt/fournil/pi-launcher \
 && chmod 0755 /opt/fournil/pi-launcher

FROM debian:13.8-slim@sha256:353279db7fe205451ab3aaf24621c31ce51c344b72fc8a1e9e8003dc03833747

# hadolint ignore=DL3008
RUN apt-get update \
 && apt-get install --yes --no-install-recommends ca-certificates git libatomic1 xz-utils \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --system --gid 65532 fournil \
 && useradd --system --uid 65532 --gid fournil \
      --home /nonexistent --no-create-home --shell /usr/sbin/nologin fournil \
 && install --directory --owner 65532 --group 65532 /fournil
COPY --from=mise /usr/local/bin/mise /usr/local/bin/mise
COPY --from=tools /opt/fournil /opt/fournil
# pi runs on the Node it was installed with, whatever node the run's tools put first on PATH.
RUN ln -s /opt/fournil/pi-launcher /usr/local/bin/pi
WORKDIR /fournil
USER 65532:65532
# The runner keeps the container up and starts the engine in it; it has no health to check.
HEALTHCHECK NONE
CMD ["sleep", "infinity"]
