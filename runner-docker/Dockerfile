# The firewall of the Docker Compose mode: firewall.sh and the iptables it calls, which Compose
# runs once in the host's network namespace before Fournil starts. Built from runner-docker/.

FROM debian:13.8-slim@sha256:353279db7fe205451ab3aaf24621c31ce51c344b72fc8a1e9e8003dc03833747

# hadolint ignore=DL3008
RUN apt-get update \
 && apt-get install --yes --no-install-recommends iptables \
 && rm -rf /var/lib/apt/lists/* \
 && groupadd --system --gid 65532 fournil \
 && useradd --system --uid 65532 --gid fournil \
      --home /nonexistent --no-create-home --shell /usr/sbin/nologin fournil
COPY firewall.sh /usr/local/bin/fournil-firewall
USER 65532:65532
# It runs once and exits: there is no health to check.
HEALTHCHECK NONE
ENTRYPOINT ["sh", "/usr/local/bin/fournil-firewall"]
