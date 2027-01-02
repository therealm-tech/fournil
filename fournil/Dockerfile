# The image of Fournil itself, which the Docker Compose and Kubernetes modes run every component
# from: the binary with its web UI, and the git and pi it calls. Built from the repository's
# root, whose mise.toml and mise.lock pin rust, node and pi.

FROM jdxcode/mise:2026.12.23@sha256:dd4b1599cfb3b0d7c06ce8bb91e1bae6d54a871c9734daab45143dfcd176f8b9 AS mise

FROM debian:13.8-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 AS toolchain

# hadolint ignore=DL3008
RUN apt-get update \
 && apt-get install --yes --no-install-recommends build-essential ca-certificates curl libatomic1 xz-utils \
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
RUN mise install node rust npm:@earendil-works/pi-coding-agent \
 && mkdir -p /opt/fournil \
 && cp -a "$(mise where node)" /opt/fournil/node \
 && cp -a "$(mise where npm:@earendil-works/pi-coding-agent)" /opt/fournil/pi \
 && printf '#!/bin/sh\nexec /opt/fournil/node/bin/node /opt/fournil/pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js "$@"\n' > /opt/fournil/pi-launcher \
 && chmod 0755 /opt/fournil/pi-launcher

FROM toolchain AS web

WORKDIR /usr/local/src/fournil/ui/web
COPY ui/web/package.json ui/web/package-lock.json ./
RUN mise exec -- npm ci
COPY ui/web ./
RUN mise exec -- npm run build

FROM toolchain AS build

COPY . .
COPY --from=web /usr/local/src/fournil/ui/web/dist ui/web/dist
# The cache mounts keep cargo's registry and build between two builds of the same host, which
# Compose runs; nothing of them reaches the image.
RUN --mount=type=cache,target=/root/.cargo/registry \
    --mount=type=cache,target=/usr/local/src/fournil/target \
    FOURNIL_UI_REQUIRE_WEB=1 mise exec -- cargo build --release --locked --package fournil \
 && cp target/release/fournil /usr/local/bin/fournil

FROM debian:13.8-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979

# hadolint ignore=DL3008
RUN apt-get update \
 && apt-get install --yes --no-install-recommends ca-certificates git libatomic1 \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --system --gid 65532 fournil \
 && useradd --system --uid 65532 --gid fournil \
      --home /var/lib/fournil --no-create-home --shell /usr/sbin/nologin fournil \
 && install --directory --owner 65532 --group 65532 /var/lib/fournil
COPY --from=toolchain /opt/fournil /opt/fournil
# pi runs on the Node it was installed with.
RUN ln -s /opt/fournil/pi-launcher /usr/local/bin/pi
COPY --from=build /usr/local/bin/fournil /usr/local/bin/fournil
ENV FOURNIL_CONFIG_FILE=/etc/fournil/fournil.toml
WORKDIR /var/lib/fournil
USER 65532:65532
# fournil has no health endpoint to probe from inside the image: Compose restarts it when it exits.
HEALTHCHECK NONE
ENTRYPOINT ["/usr/local/bin/fournil"]
