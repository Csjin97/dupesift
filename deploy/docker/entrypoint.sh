#!/bin/sh
set -eu

PUID=${PUID:-99}
PGID=${PGID:-100}

case "$PUID" in
    ''|*[!0-9]*) echo "PUID must be a positive integer" >&2; exit 1 ;;
esac
case "$PGID" in
    ''|*[!0-9]*) echo "PGID must be a positive integer" >&2; exit 1 ;;
esac
if [ "$PUID" -eq 0 ] || [ "$PGID" -eq 0 ]; then
    echo "PUID and PGID must not select root" >&2
    exit 1
fi

export HOME="${HOME:-/data}"

if [ "$(id -u)" -eq 0 ]; then
    ownership="$PUID:$PGID"
    marker=/data/.dupesift-volume-owner
    if [ ! -f "$marker" ] || [ "$(cat "$marker")" != "$ownership" ]; then
        chown -R "$PUID:$PGID" /data
        printf '%s\n' "$ownership" > "$marker"
        chown "$PUID:$PGID" "$marker"
    fi
    mkdir -p /data/intel
    chown "$PUID:$PGID" /data/intel
    if [ ! -f /data/intel/openvino_telemetry ]; then
        printf '0\n' > /data/intel/openvino_telemetry
        chown "$PUID:$PGID" /data/intel/openvino_telemetry
    fi
    supplemental_groups=
    for device in /dev/dri/*; do
        # Device nodes only: /dev/dri also holds by-path/ (symlinks) when mounted as a volume.
        if [ -c "$device" ]; then
            # -L: the group of the device a symlink points to, the node test -c checked.
            device_group=$(stat -L -c '%g' "$device")
            # Never hand the server the root group; a root-group-only node stays unusable.
            if [ "$device_group" = 0 ]; then
                echo "dupesift: skipping $device: owned by the root group; give it a non-root group (e.g. render/video) for GPU use" >&2
                continue
            fi
            case ",$supplemental_groups," in
                *",$device_group,"*) ;;
                *) supplemental_groups="${supplemental_groups:+$supplemental_groups,}$device_group" ;;
            esac
        fi
    done
    if [ -n "$supplemental_groups" ]; then
        # --groups replaces the whole supplementary list; setpriv rejects it together with
        # --clear-groups ("mutually exclusive arguments"), which exited every container with /dev/dri.
        exec setpriv --reuid="$PUID" --regid="$PGID" \
            --groups="$supplemental_groups" -- "$@"
    fi
    exec setpriv --reuid="$PUID" --regid="$PGID" --clear-groups -- "$@"
fi

exec "$@"
