#!/bin/sh
# Filters the network of the Docker runner's runs, as root in the network namespace the engine
# creates its bridges in: a run reaches DNS, the broker, and the internet outside the private,
# carrier-grade NAT, link-local and reserved ranges. Run it again after a reboot; running it
# twice changes nothing.
#
#   firewall.sh <bridge> [<broker address> <broker port>]
set -eu

bridge=${1:?usage: firewall.sh <bridge> [<broker address> <broker port>]}
broker_address=${2:-}
broker_port=${3:-}
outbound=FOURNIL-RUNS-OUT
inbound=FOURNIL-RUNS-IN

chain() {
  iptables --new-chain "$1" 2>/dev/null || iptables --flush "$1"
}

jump() {
  iptables --check "$1" --in-interface "$bridge" --jump "$2" 2>/dev/null \
    || iptables --insert "$1" --in-interface "$bridge" --jump "$2"
}

broker() {
  if [ -n "$broker_address" ]; then
    iptables --append "$1" --destination "$broker_address" --protocol tcp \
      --dport "$broker_port" --jump "$2"
  fi
}

# What a run sends through the host: to the broker, or outside the ranges below.
chain "$outbound"
iptables --append "$outbound" --match conntrack --ctstate ESTABLISHED,RELATED --jump RETURN
broker "$outbound" RETURN
for range in 0.0.0.0/8 10.0.0.0/8 100.64.0.0/10 127.0.0.0/8 168.63.129.16/32 \
  169.254.0.0/16 172.16.0.0/12 192.0.0.0/24 192.168.0.0/16 198.18.0.0/15 224.0.0.0/4 \
  240.0.0.0/4; do
  iptables --append "$outbound" --destination "$range" --jump DROP
done
# Docker evaluates DOCKER-USER before its own rules; Podman has no such chain.
if iptables --list DOCKER-USER >/dev/null 2>&1; then
  jump DOCKER-USER "$outbound"
else
  jump FORWARD "$outbound"
fi

# What a run sends to the host itself: to the broker, and nothing else.
chain "$inbound"
iptables --append "$inbound" --match conntrack --ctstate ESTABLISHED,RELATED --jump ACCEPT
broker "$inbound" ACCEPT
iptables --append "$inbound" --jump DROP
jump INPUT "$inbound"
