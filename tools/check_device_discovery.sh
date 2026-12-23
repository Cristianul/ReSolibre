#!/usr/bin/env bash
# Launch only generated peer names on an isolated veth pair. No production interface is used.
set -euo pipefail
cd "$(dirname "$0")/.."
binary=$(cargo test --locked -p resolibre-link --test lan --no-run --message-format=json |
    python3 -c 'import json,sys; print(next(m["executable"] for m in map(json.loads,sys.stdin) if m.get("executable")))')
controller=$(cargo test --locked -p resolibre-mobile --lib --no-run --message-format=json |
    python3 -c 'import json,sys; print(next(m["executable"] for m in map(json.loads,sys.stdin) if m.get("executable")))')
export RESOLIBRE_TEST_DIR
RESOLIBRE_TEST_DIR=$(mktemp -d)
# A failed assertion can leave either private rendezvous socket behind.
cleanup_discovery_fixture() {
    local socket
    for socket in "$RESOLIBRE_TEST_DIR/Lab phone" "$RESOLIBRE_TEST_DIR/ReSolibre PC"; do
        if [[ -S "$socket" ]]; then unlink "$socket"; fi
    done
    rmdir "$RESOLIBRE_TEST_DIR"
}
trap cleanup_discovery_fixture EXIT
unshare --user --map-root-user --net bash -eu -c '
    ip link set lo up
    RESOLIBRE_TEST_ROLE=ios "$2" --ignored --exact ios::tests::controller_round_trip
    ip link add eth0 type veth peer name eth1
    ip addr add 192.168.42.1/24 dev eth0
    ip link set eth0 up
    unshare --net bash -eu -c '\''
        ip link set lo up
        for attempt in {1..100}; do
            if ip link show eth1 &>/dev/null; then break; fi
            sleep .05
        done
        ip addr add 192.168.42.2/24 dev eth1
        ip link set eth1 up
        RESOLIBRE_TEST_ROLE=phone exec "$1" --ignored --exact discover_and_request
    '\'' phone "$1" &
    child=$!
    for attempt in {1..100}; do
        if ! test /proc/$$/ns/net -ef /proc/$child/ns/net; then break; fi
        sleep .05
    done
    ip link set eth1 netns "$child"
    RESOLIBRE_TEST_ROLE=pc "$1" --ignored --exact discover_and_request
    wait "$child"
' lab "$binary" "$controller"
