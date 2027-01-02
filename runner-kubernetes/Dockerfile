# The image the Kubernetes and Docker runners start each run's engine in: pi, the Node it runs on,
# and the relay that takes its commands to the tools container. Built from the repository's root,
# whose mise.toml and mise.lock pin node, pi and rust.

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

FROM toolchain AS engine

# Nobody but root reads node: the kernel then keeps the environment of its process, where the run's
# tokens are, from the files pi reads for its agent, `/proc/self/environ` among them.
# Node alone, without the npm it ships with: nothing runs it, and its dependencies have vulnerabilities
# of their own.
RUN mise install node \
 && mise install npm:@earendil-works/pi-coding-agent \
 && mkdir -p /opt/fournil \
 && install -D "$(mise where node)/bin/node" /opt/fournil/node/bin/node \
 && install -D --mode 0644 "$(mise where node)/LICENSE" /opt/fournil/node/LICENSE \
 && cp -a "$(mise where npm:@earendil-works/pi-coding-agent)" /opt/fournil/pi \
 && printf '#!/bin/sh\nexec /opt/fournil/node/bin/node /opt/fournil/pi/node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js "$@"\n' > /opt/fournil/pi-launcher \
 && chmod 0755 /opt/fournil/pi-launcher \
 && chmod 0111 /opt/fournil/node/bin/node

FROM toolchain AS relay

RUN mise install rust \
 && mise exec -- rustup target add "$(uname -m)-unknown-linux-musl"
COPY . .
# Static, for the tools container runs it whatever its image's libc.
RUN --mount=type=cache,target=/root/.cargo/registry \
    --mount=type=cache,target=/usr/local/src/fournil/target \
    target="$(uname -m)-unknown-linux-musl" \
 && mise exec -- cargo build --release --locked --package tools-exec --target "$target" \
 && cp "target/$target/release/fournil-tools" /usr/local/bin/fournil-tools

FROM debian:13.8-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979

# hadolint ignore=DL3008
RUN apt-get update \
 && apt-get install --yes --no-install-recommends ca-certificates git libatomic1 \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --system --gid 65532 fournil \
 && useradd --system --uid 65532 --gid fournil \
      --home /nonexistent --no-create-home --shell /usr/sbin/nologin fournil \
 && install --directory --owner 65532 --group 65532 /fournil /fournil-engine
COPY --from=engine /opt/fournil /opt/fournil
# As unreadable as node, for the same reason: it is the container's first process and pi's shell.
COPY --from=relay --chmod=0111 /usr/local/bin/fournil-tools /usr/local/bin/fournil-tools
COPY --from=relay --chmod=0755 /usr/local/bin/fournil-tools /opt/fournil/tools/fournil-tools
# pi runs on the Node it was installed with.
RUN ln -s /opt/fournil/pi-launcher /usr/local/bin/pi
WORKDIR /fournil
USER 65532:65532
# The runner keeps the container up and starts the engine in it; it has no health to check.
HEALTHCHECK NONE
CMD ["sleep", "infinity"]
