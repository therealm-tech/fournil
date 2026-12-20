#!/bin/sh
# Prepares the disposable Docker host of the Docker runner's tests, inside it: the runs' network
# filtered as the site's Docker Compose guide says, a network left unfiltered, a database on
# another network, and services on the host itself, the model gateway and the broker among them.
# Running it twice changes nothing.
set -eu

image=fournil-run:dev
listen='for (const port of process.argv.slice(1)) require("net").createServer((s) => s.end()).listen(+port)'

network() {
  docker network inspect "$1" >/dev/null 2>&1 \
    || docker network create --driver bridge --subnet "$2" \
      --opt com.docker.network.bridge.name="$1" \
      --opt com.docker.network.bridge.enable_icc=false "$1"
}

# service <name> <network> <port>...: a container listening on every port given.
service() {
  name=$1
  network=$2
  shift 2
  docker container inspect "$name" >/dev/null 2>&1 \
    || docker run --detach --name "$name" --restart unless-stopped --network "$network" \
      "$image" /opt/fournil/node/bin/node -e "$listen" "$@"
}

network fournil-runs 172.30.0.0/24
network fournil-leaky 172.31.0.0/24
sh /fournil-docker/firewall.sh fournil-runs --gateway 172.30.0.1:7080 --broker 172.30.0.1:7070
service database bridge 5432
# The host's services, the gateway on 7080 and the broker on 7070 among them, listen on every
# address of the host.
service host-services host 7080 7070 7071 5432
