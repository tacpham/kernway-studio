#!/usr/bin/env bash
# An OpenSSH server for kernway studio's live SSH tests (tests/ssh_live.rs,
# tests/ui_live.rs), in its own container — never the framework's kernway-sshd:
#
#   127.0.0.1:2232   user kw, password "pässwörd 123", keys in target/ssh-studio/keys
#                    (id_ed25519, id_ed25519_enc with passphrase "a passphrase")
#
#   tests/support/ssh-docker.sh        start (or restart) it; prints KERNWAY_SSH_* lines
#   tests/support/ssh-docker.sh stop   remove it
set -euo pipefail
NAME=kernway-studio-sshd
if [ "${1:-}" = stop ]; then docker rm -f "$NAME" >/dev/null 2>&1 || true; exit 0; fi
DIR="$(cd "$(dirname "$0")/../.." && pwd)/target/ssh-studio"
mkdir -p "$DIR/keys" "$DIR/pub"
cd "$DIR"
rm -f keys/id_ed25519* keys/id_ed25519_enc*
ssh-keygen -q -t ed25519 -N '' -C kw-studio -f keys/id_ed25519
ssh-keygen -q -t ed25519 -N 'a passphrase' -C kw-studio-enc -f keys/id_ed25519_enc
cat keys/id_ed25519.pub keys/id_ed25519_enc.pub > pub/all.pub
chmod 600 keys/*
PASSWORD="pässwörd 123"
docker rm -f "$NAME" >/dev/null 2>&1 || true
docker run -d --name "$NAME" -p 2232:2222 -e PUID=1000 -e PGID=1000 -e USER_NAME=kw \
  -e PASSWORD_ACCESS=true -e USER_PASSWORD="$PASSWORD" -e PUBLIC_KEY_DIR=/pubkeys -v "$DIR/pub":/pubkeys:ro \
  lscr.io/linuxserver/openssh-server:latest >/dev/null
for _ in $(seq 1 60); do ssh-keyscan -p 2232 127.0.0.1 >/dev/null 2>&1 && break; sleep 1; done
# Failed logins on purpose: no penalty box; forwarding on (tunnels, later).
docker exec "$NAME" sh -c 'grep -q PerSourcePenalties /config/sshd/sshd_config || echo "PerSourcePenalties no" >> /config/sshd/sshd_config; sed -i "s/^AllowTcpForwarding no/AllowTcpForwarding yes/" /config/sshd/sshd_config'
docker restart "$NAME" >/dev/null
for _ in $(seq 1 60); do ssh-keyscan -p 2232 127.0.0.1 >/dev/null 2>&1 && break; sleep 1; done
echo "KERNWAY_SSH_HOST=127.0.0.1"
echo "KERNWAY_SSH_PORT=2232"
echo "KERNWAY_SSH_USER=kw"
echo "KERNWAY_SSH_PASSWORD=$PASSWORD"
echo "KERNWAY_SSH_KEYS=$DIR/keys"
