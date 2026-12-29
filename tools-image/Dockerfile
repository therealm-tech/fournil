# The default image an agent's commands run in, apart from its engine: mise for the tools of the
# repository, git, and the minimum to build. Built from this directory.

FROM jdxcode/mise:2026.12.21@sha256:8eef8038d0896623077a810dd6bfd9cf8056a7534f672d5569565f6ab3d3d9da AS mise

FROM debian:13.8-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979

# hadolint ignore=DL3008
RUN apt-get update \
 && apt-get install --yes --no-install-recommends \
      build-essential ca-certificates curl git libatomic1 pkg-config unzip xz-utils \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --system --gid 65532 fournil \
 && useradd --system --uid 65532 --gid fournil \
      --home /fournil/home --no-create-home --shell /bin/bash fournil
COPY --from=mise /usr/local/bin/mise /usr/local/bin/mise
COPY --chmod=0755 fournil-prepare /usr/local/bin/fournil-prepare
COPY --chmod=0644 env.bash /usr/local/share/fournil-env.bash
# bash reads BASH_ENV before each of the agent's commands. The runs' workspace alone is trusted.
ENV BASH_ENV=/usr/local/share/fournil-env.bash \
    MISE_TRUSTED_CONFIG_PATHS=/fournil/workspace \
    MISE_YES=1
USER 65532:65532
# The runner starts its own first process there; it has no health to check.
HEALTHCHECK NONE
CMD ["bash"]
