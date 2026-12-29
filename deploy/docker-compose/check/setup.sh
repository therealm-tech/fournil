#!/bin/sh
# Starts the Docker Compose deployment on the disposable Docker host of `task test:compose`, inside
# it, as the site's Docker Compose guide says, and has a ticket go through two runs, on a fake forge
# and a fake model. Fails when a run does not finish, or when a service stopped or restarted.
set -eu

from=/fournil-deploy
to=/srv/fournil

# It deletes the deployment it finds, which must be its own.
if ! [ -d "$from" ] || ! [ -f /.dockerenv ]; then
  echo "$0: runs in the disposable Docker host of \`task test:compose\` alone" >&2
  exit 1
fi

docker tag fournil:compose-check fournil:local
docker tag fournil-run:compose-check fournil-run:1.10.0
docker tag fournil-tools:compose-check fournil-tools:1.10.0
docker tag fournil-firewall:compose-check fournil-firewall:local

if [ -d "$to" ]; then
  cd "$to"
  DOCKER_GID=0 docker compose --file docker-compose.yaml --file check/docker-compose.yaml down --volumes
  cd /
  rm -rf "$to"
fi
mkdir -p "$to/secrets"
cp -R "$from/docker-compose.yaml" "$from/check" "$to/"
cp "$from/fournil.example.toml" "$to/fournil.toml"
cd "$to"
sed -i 's/^state_dir = .*/&\nallowed_hosts = ["forge.test"]/' fournil.toml
printf '\n[timing]\npoll_interval = "5s"\n' >> fournil.toml

openssl rand -out secrets/ui-session.key 32
for pair in model-credentials gateway runner; do
  openssl genpkey -algorithm X25519 -out "secrets/$pair.pem"
  openssl pkey -in "secrets/$pair.pem" -pubout -out "secrets/$pair.pub"
done
for password in postgres-password postgres-scheduler-password postgres-runner-password \
  postgres-broker-password postgres-gateway-password postgres-ui-password super-admin-password; do
  openssl rand -base64 -out "secrets/$password" 24
done
chown 65532:65532 secrets/*
chmod 0600 secrets/*
chmod 0700 secrets

openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj /CN=fournil-check \
  -keyout ca.key -out check/ca-certificates.crt 2>/dev/null
openssl req -newkey rsa:2048 -nodes -subj /CN=forge.test \
  -keyout check/forge.key -out forge.csr 2>/dev/null
printf 'subjectAltName=DNS:forge.test\nbasicConstraints=CA:FALSE\n' > forge.ext
openssl x509 -req -in forge.csr -CA check/ca-certificates.crt -CAkey ca.key -CAcreateserial \
  -days 2 -extfile forge.ext -out check/forge.crt 2>/dev/null

DOCKER_GID=$(stat -c %g /var/run/docker.sock)
export DOCKER_GID
compose() {
  docker compose --file docker-compose.yaml --file check/docker-compose.yaml "$@"
}

compose up --detach --no-build --quiet-pull
status=0
compose wait check || status=$?
compose logs --no-log-prefix check
for service in postgres firewall controller runner gateway broker ui; do
  state=$(docker inspect --format '{{.State.Status}}, {{.RestartCount}} restarts' \
    "$(compose ps --all --quiet "$service")")
  echo "$service: $state"
  if [ "$state" != "running, 0 restarts" ]; then
    status=1
  fi
done
if [ "$status" -ne 0 ]; then
  compose logs --tail 60 migrate controller runner gateway broker ui
fi
exit "$status"
