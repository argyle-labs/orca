#!/usr/bin/env bash
set -euo pipefail

ref="$1"
CURL_IMAGE=curlimages/curl:8.17.0@sha256:935d9100e9ba842cdb060de42472c7ca90cfe9a7c96e4dacb55e79e560b3ff40
run="orca-image-check-$$-$RANDOM"

cleanup() {
  docker rm -f "$run-a" "$run-b" >/dev/null 2>&1 || true
  docker volume rm "$run-a" "$run-b" >/dev/null 2>&1 || true
}
trap cleanup EXIT

fail() {
  echo "orca: $*" >&2
  docker logs --tail 40 "$run-a" >&2 2>/dev/null || true
  exit 1
}

start() {
  docker run -d --name "$1" --network none --read-only --cap-drop ALL --security-opt no-new-privileges \
    --tmpfs /tmp -v "$1:/var/lib/orca" "$ref" >/dev/null
  healthy "$1"
}

healthy() {
  docker run --rm --network "container:$1" "$CURL_IMAGE" -fsS --retry 30 --retry-delay 1 --retry-connrefused \
    http://127.0.0.1:12000/api/health >/dev/null || fail "no healthy answer from $1"
}

machine_id() {
  docker cp "$1:/var/lib/orca/.orca/machine_id" - | tar -xO
}

user="$(docker image inspect --format '{{.Config.User}}' "$ref")"
[ "$user" = 65532:65532 ] || fail "runs as '$user'"

start "$run-a"
first="$(machine_id "$run-a")"
[ -n "$first" ] || fail "no machine id after start"

docker stop -t 30 "$run-a" >/dev/null
code="$(docker inspect --format '{{.State.ExitCode}}' "$run-a")"
[ "$code" = 0 ] || fail "SIGTERM exit code $code"

docker start "$run-a" >/dev/null
healthy "$run-a"
[ "$(machine_id "$run-a")" = "$first" ] || fail "machine id changed across a restart"

start "$run-b"
[ "$(machine_id "$run-b")" != "$first" ] || fail "two fresh volumes share a machine id"

echo "orca: hardened start, health, clean stop, stable and unique machine ids"
