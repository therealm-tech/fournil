#!/bin/sh
# Filters the network of the Docker runner's runs, as root in the network namespace the engine
# creates its bridges in: a run reaches DNS, the broker, and the internet outside the private,
# carrier-grade NAT, link-local and reserved ranges and the addresses denied. Run it again after
# a reboot; running it twice changes nothing.
#
#   firewall.sh <bridge> [--broker <address>:<port>] [--deny <address or range>]... [--dns]
#
# --deny   also keeps the runs from an address the ranges leave out, such as the host's public
#          one, which a rootless engine's runs reach through its user-mode network.
# --dns    lets the runs reach port 53 on the host, where Podman's resolver answers them.
set -eu

usage() {
  echo "usage: $0 <bridge> [--broker <address>:<port>] [--deny <address or range>]... [--dns]" >&2
  exit 2
}

[ "$#" -ge 1 ] || usage
bridge=$1
shift
broker_address=
broker_port=
denied=
dns=
while [ "$#" -gt 0 ]; do
  case $1 in
    --broker)
      [ "$#" -ge 2 ] || usage
      broker_address=${2%:*}
      broker_port=${2##*:}
      [ -n "$broker_address" ] && [ -n "$broker_port" ] && [ "$broker_address" != "$2" ] || usage
      shift 2
      ;;
    --deny)
      [ "$#" -ge 2 ] && [ -n "$2" ] || usage
      denied="$denied $2"
      shift 2
      ;;
    --dns)
      dns=1
      shift
      ;;
    *) usage ;;
  esac
done

outbound=FOURNIL-RUNS-OUT
inbound=FOURNIL-RUNS-IN

# Both chains are rebuilt in one transaction, so a run never meets them empty or half-filled.
rules() {
  echo '*filter'
  echo ":$outbound - [0:0]"
  echo ":$inbound - [0:0]"
  # What a run sends through the host: to the broker, or outside the ranges below.
  echo "-A $outbound -m conntrack --ctstate ESTABLISHED,RELATED -j RETURN"
  if [ -n "$broker_address" ]; then
    echo "-A $outbound -d $broker_address -p tcp --dport $broker_port -j RETURN"
  fi
  for range in 0.0.0.0/8 10.0.0.0/8 100.64.0.0/10 127.0.0.0/8 168.63.129.16/32 \
    169.254.0.0/16 172.16.0.0/12 192.0.0.0/24 192.168.0.0/16 198.18.0.0/15 224.0.0.0/4 \
    240.0.0.0/4 $denied; do
    echo "-A $outbound -d $range -j DROP"
  done
  # What a run sends to the host itself: to the broker, and nothing else.
  echo "-A $inbound -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT"
  if [ -n "$broker_address" ]; then
    echo "-A $inbound -d $broker_address -p tcp --dport $broker_port -j ACCEPT"
  fi
  if [ -n "$dns" ]; then
    echo "-A $inbound -p udp --dport 53 -j ACCEPT"
    echo "-A $inbound -p tcp --dport 53 -j ACCEPT"
  fi
  echo "-A $inbound -j DROP"
  echo 'COMMIT'
}

rules | iptables-restore --noflush

jump() {
  iptables --check "$1" --in-interface "$bridge" --jump "$2" 2>/dev/null \
    || iptables --insert "$1" --in-interface "$bridge" --jump "$2"
}

# Docker evaluates DOCKER-USER before its own rules; Podman has no such chain.
if iptables --list DOCKER-USER >/dev/null 2>&1; then
  jump DOCKER-USER "$outbound"
else
  jump FORWARD "$outbound"
fi
jump INPUT "$inbound"
