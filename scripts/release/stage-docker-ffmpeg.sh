#!/usr/bin/env bash
# Fetches the MANIFEST-pinned Linux FFmpeg build (vendor/ffmpeg/MANIFEST.toml, the same build the
# Linux release archive ships), checks its SHA-256 and the muxers the server needs, and stages
# ffmpeg/ffprobe for the Docker image. The image must decode with the same FFmpeg as the PC
# builds so fingerprints match, and must not ship a GPL FFmpeg.
#   stage-docker-ffmpeg.sh <MANIFEST.toml> <out dir>
set -euo pipefail

manifest="${1:?usage: stage-docker-ffmpeg.sh <MANIFEST.toml> <out dir>}"
out="${2:?usage: stage-docker-ffmpeg.sh <MANIFEST.toml> <out dir>}"

# Value of `key = "..."` inside [ffmpeg.platforms.linux-x86_64].
field() {
  awk -v key="$1" '
    /^\[/ { in_section = ($0 == "[ffmpeg.platforms.linux-x86_64]") ; next }
    in_section && $1 == key { sub(/^[^"]*"/, ""); sub(/".*$/, ""); print; exit }
  ' "$manifest"
}

url="$(field url)"
want="$(field tarxz_sha256 | tr 'A-F' 'a-f')"
if [ -z "$url" ] || [ -z "$want" ]; then
  echo "linux-x86_64 url/tarxz_sha256 not found in $manifest" >&2
  exit 1
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
curl -fsSL --retry 3 -o "$work/ffmpeg.tar.xz" "$url"
got="$(sha256sum "$work/ffmpeg.tar.xz" | cut -d' ' -f1)"
if [ "$got" != "$want" ]; then
  echo "FFmpeg archive SHA-256 mismatch: got $got, pinned $want" >&2
  exit 1
fi

tar -xJf "$work/ffmpeg.tar.xz" -C "$work" --wildcards '*/bin/ffmpeg' '*/bin/ffprobe'
mkdir -p "$out"
find "$work" -path '*/bin/ffmpeg' -type f -exec install -m 0755 {} "$out/ffmpeg" \;
find "$work" -path '*/bin/ffprobe' -type f -exec install -m 0755 {} "$out/ffprobe" \;
test -x "$out/ffmpeg" && test -x "$out/ffprobe"

# Capture first: with pipefail, `ffmpeg ... | grep -q` fails when grep exits early and ffmpeg
# gets SIGPIPE (chromaprint is near the top of the muxer list).
muxers="$("$out/ffmpeg" -hide_banner -muxers 2>&1)"
buildconf="$("$out/ffmpeg" -hide_banner -buildconf 2>&1)"
# Precise audio extraction writes Chromaprint fingerprints through FFmpeg's muxer.
if ! grep -Eq '^[[:space:]]+E[[:space:]]+chromaprint([[:space:]]|$)' <<<"$muxers"; then
  echo 'pinned FFmpeg lacks the Chromaprint muxer required by precise audio extraction' >&2
  exit 1
fi
if grep -q -- '--enable-gpl' <<<"$buildconf"; then
  echo 'pinned FFmpeg is a GPL build; the image must ship an LGPL FFmpeg' >&2
  exit 1
fi
version="$("$out/ffmpeg" -hide_banner -version)"
printf '%s\n' "${version%%$'\n'*}" > "$out/ffmpeg-version.txt"
printf '%s  %s\n' "$got" "$(basename "$url")" > "$out/ffmpeg-archive.sha256"
cat "$out/ffmpeg-version.txt" "$out/ffmpeg-archive.sha256"
