#!/usr/bin/env bash
# Starts a built dupesift image and checks that the server answers /health and that the bundled
# FFmpeg runs. Used before an image is pushed (docker-publish.yml) and by the weekly CI build.
#   scripts/release/docker-smoke.sh <image>
set -euo pipefail

image="${1:?usage: docker-smoke.sh <image>}"
port="${DUPESIFT_SMOKE_PORT:-18080}"
name="dupesift-smoke-$$"

cleanup() {
  docker logs "$name" 2>&1 | tail -n 40 || true
  docker rm -fv "$name" >/dev/null 2>&1 || true
}
trap cleanup EXIT

# The image binds 0.0.0.0, which requires an API token; a throwaway one is enough here.
# A stand-in /dev/dri node takes the entrypoint's GPU branch (device groups added to the dropped
# user), the path every Unraid container with an iGPU uses (0.6.1 exited there before starting).
# The stand-ins are the container's own nodes: renderD128 gets a non-root group (44, "video") the
# server must receive; card0 keeps the root group the entrypoint must never hand out.
docker run -d --name "$name" -p "127.0.0.1:${port}:8080" \
  --device /dev/null:/dev/dri/renderD128 \
  --device /dev/null:/dev/dri/card0 \
  --entrypoint sh \
  -e DUPESIFT_API_TOKEN="smoke-$RANDOM-$RANDOM" "$image" \
  -c 'chgrp 44 /dev/dri/renderD128 && exec /usr/local/bin/dupesift-entrypoint "$@"' \
  smoke /app/dupesift-server >/dev/null

for _ in $(seq 1 60); do
  if curl -fsS "http://127.0.0.1:${port}/health" >/dev/null 2>&1; then
    echo "health ok"
    uid="$(docker exec "$name" awk '/^Uid:/ { print $2; exit }' /proc/1/status)"
    gid="$(docker exec "$name" awk '/^Gid:/ { print $2; exit }' /proc/1/status)"
    if [ "$uid" != "99" ] || [ "$gid" != "100" ]; then
      echo "server must run as PUID 99 / PGID 100, got ${uid}:${gid}" >&2
      exit 1
    fi
    echo "server uid/gid ok: ${uid}:${gid}"
    device_gid="$(docker exec "$name" stat -c '%g' /dev/dri/renderD128)"
    if ! docker exec "$name" awk -v g="$device_gid" \
      '/^Groups:/ { for (i = 2; i <= NF; i++) if ($i == g) found = 1 } END { exit !found }' /proc/1/status; then
      echo "server must hold the /dev/dri group ${device_gid}" >&2
      exit 1
    fi
    echo "server holds /dev/dri group ${device_gid}"
    if docker exec "$name" awk \
      '/^Groups:/ { for (i = 2; i <= NF; i++) if ($i == 0) found = 1 } END { exit !found }' /proc/1/status; then
      echo "server must not hold the root group (card0 stand-in is gid 0)" >&2
      exit 1
    fi
    echo "server does not hold the root group"
    for _ in $(seq 1 30); do
      if curl -fsS "http://127.0.0.1:${port}/health/ready" >/dev/null 2>&1; then
        break
      fi
      sleep 2
    done
    docker exec "$name" /app/dupesift --url "http://127.0.0.1:8080" status >/dev/null
    echo "packaged CLI ok"
    # The pinned FFmpeg next to the server (not a distro package on PATH).
    docker exec "$name" /app/ffmpeg -hide_banner -version | head -n 1
    docker exec "$name" /app/ffprobe -hide_banner -version | head -n 1
    if docker exec "$name" sh -c 'command -v ffmpeg' >/dev/null 2>&1; then
      echo "a second ffmpeg is on PATH in the image" >&2
      exit 1
    fi
    exit 0
  fi
  if [ "$(docker inspect -f '{{.State.Running}}' "$name")" != "true" ]; then
    echo "container exited before /health answered" >&2
    exit 1
  fi
  sleep 2
done
echo "/health did not answer within 120 s" >&2
exit 1
