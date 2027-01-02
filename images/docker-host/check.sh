#!/usr/bin/env bash
set -euo pipefail

ref="$1"
docker run --rm -i --network none --entrypoint /bin/sh "$ref" -eu <<'INSIDE'
fail() { echo "docker-host: $*" >&2; exit 1; }

apk info -e bash ca-certificates docker docker-cli-compose docker-openrc git openrc openssh-client-default sudo tar \
  >/dev/null || fail "a required package is missing"
! apk info -e openssh-server >/dev/null || fail "an ssh server is installed"

[ "$(getent passwd orca | cut -d: -f6,7)" = /var/lib/orca:/bin/bash ] || fail "orca user is wrong"
id -nG orca | tr ' ' '\n' | grep -qx docker || fail "orca is not in the docker group"
for dir in /var/lib/orca /var/lib/orca/.orca /var/lib/orca/.local/bin /var/lib/orca/.local/bin/orca; do
  [ "$(stat -c %U:%G "$dir")" = orca:orca ] || fail "$dir is not owned by orca"
done
[ -z "$(ls -A /var/lib/orca/.orca)" ] || fail "orca state was baked into the image"

for entry in sysinit/cgroups boot/networking default/docker default/orca shutdown/killprocs; do
  [ -x "/etc/runlevels/$entry" ] || fail "runlevel entry $entry is missing"
done
[ -z "$(ls /etc/runlevels/*/sshd 2>/dev/null)" ] || fail "sshd is enabled"

unit=/etc/init.d/orca
sh -n "$unit"
for line in \
  'command="/var/lib/orca/.local/bin/orca"' \
  'command_args="daemon --port 12000"' \
  'command_user="orca"' \
  'supervisor=supervise-daemon' \
  'pidfile="/run/orca.pid"' \
  'export HOME="/var/lib/orca"' \
  '    need net docker'; do
  grep -qxF "$line" "$unit" || fail "$unit lacks: $line"
done
grep -q '^start_pre()' "$unit" || fail "$unit does not wait for docker"

su -s /bin/sh orca -c '/usr/local/bin/orca --version' >/dev/null || fail "orca does not run"
docker compose version >/dev/null || fail "docker compose does not run"
echo "docker-host: packages, user, service, runlevels"
INSIDE
