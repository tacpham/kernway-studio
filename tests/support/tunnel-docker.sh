#!/bin/sh
# The SSH tunnel tests' servers (tests/fixtures/modules/ssh/tunnels.json):
# a database and a cache on a private Docker network, with NO port published
# to this computer — only the SSH test server (kernway-studio-sshd, from
# ssh-docker.sh) is on that network too, so the only way to them is a tunnel.
#
#   tests/support/tunnel-docker.sh up     # start (idempotent)
#   tests/support/tunnel-docker.sh down   # remove them and the network
#
# Uses images already pulled for the other tests (postgres:18-alpine,
# valkey/valkey:8.1-alpine); nothing else is downloaded.
set -e
NET=kwstudio-tunnel
SSHD=kernway-studio-sshd
case "${1:-up}" in
  up)
    docker network inspect "$NET" >/dev/null 2>&1 || docker network create "$NET" >/dev/null
    if ! docker inspect kwstudio-tunnel-pg >/dev/null 2>&1; then
      docker run -d --name kwstudio-tunnel-pg --network "$NET" \
        -e POSTGRES_PASSWORD=tunnel-only -e POSTGRES_DB=behind postgres:18-alpine >/dev/null
    fi
    if ! docker inspect kwstudio-tunnel-cache >/dev/null 2>&1; then
      docker run -d --name kwstudio-tunnel-cache --network "$NET" valkey/valkey:8.1-alpine >/dev/null
    fi
    docker network connect "$NET" "$SSHD" 2>/dev/null || true
    # Ready: the database answers from inside the network.
    i=0
    until docker exec kwstudio-tunnel-pg pg_isready -q -U postgres 2>/dev/null; do
      i=$((i + 1)); [ $i -gt 60 ] && { echo "the database did not start" >&2; exit 1; }
      sleep 1
    done
    echo "up: kwstudio-tunnel-pg:5432 and kwstudio-tunnel-cache:6379, reachable only through $SSHD"
    ;;
  down)
    docker network disconnect "$NET" "$SSHD" 2>/dev/null || true
    docker rm -f kwstudio-tunnel-pg kwstudio-tunnel-cache >/dev/null 2>&1 || true
    docker network rm "$NET" >/dev/null 2>&1 || true
    echo "down"
    ;;
esac
