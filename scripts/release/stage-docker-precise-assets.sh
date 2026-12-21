#!/bin/sh
set -eu

repo=$1
out=$2

manifest_value() {
    manifest=$1
    section=$2
    key=$3
    awk -v section="$section" -v key="$key" '
        $0 == "[" section "]" { active = 1; next }
        active && /^\[/ { exit }
        active && $0 ~ "^[[:space:]]*" key "[[:space:]]*=" {
            sub(/^[^=]*=[[:space:]]*"/, "")
            sub(/".*$/, "")
            print
            exit
        }
    ' "$manifest"
}

expect_value() {
    value=$(manifest_value "$1" "$2" "$3")
    if [ -z "$value" ]; then
        echo "manifest field [$2] $3 is missing" >&2
        exit 1
    fi
    printf '%s' "$value"
}

manifest_values() {
    manifest=$1
    section=$2
    key=$3
    awk -v section="$section" -v key="$key" '
        $0 == "[" section "]" { active = 1; next }
        active && /^\[/ { exit }
        active && $0 ~ "^[[:space:]]*" key "[[:space:]]*=" { collecting = 1 }
        collecting {
            line = $0
            while (match(line, /"[^"]+"/)) {
                print substr(line, RSTART + 1, RLENGTH - 2)
                line = substr(line, RSTART + RLENGTH)
            }
            if (index(line, "]") > 0) exit
        }
    ' "$manifest"
}

verify_sha256() {
    expected=$(printf '%s' "$2" | tr '[:lower:]' '[:upper:]')
    actual=$(sha256sum "$1" | awk '{sub(/^\\/, "", $1); print toupper($1)}')
    if [ "$actual" != "$expected" ]; then
        echo "SHA-256 mismatch for $1" >&2
        echo "  expected $expected" >&2
        echo "  actual   $actual" >&2
        exit 1
    fi
}

stage_package() {
    kind=$1
    section=$2
    checksum_file=$3
    package_url=$(expect_value "$onnx_manifest" "$section" url)
    package_sha=$(expect_value "$onnx_manifest" "$section" nupkg_sha256)
    archive="$out/$kind.nupkg"
    archive_name=$(basename "$package_url")
    local_package="$repo/vendor/onnxruntime/linux-x86_64/$archive_name"
    if [ -f "$local_package" ]; then
        echo "Using build-context $kind package: $local_package"
        cp "$local_package" "$archive"
    else
        if ! curl --fail --location --retry 3 --silent --show-error "$package_url" --output "$archive"; then
            rm -f "$archive"
            echo "$kind package download failed; place the pinned $archive_name at $local_package or make the MANIFEST URL available" >&2
            exit 1
        fi
    fi
    verify_sha256 "$archive" "$package_sha"
    extract="$out/$kind-extract"
    mkdir -p "$extract"
    unzip -q "$archive" -d "$extract"
    extract_paths="$out/$kind-extract-paths.txt"
    extract_shas="$out/$kind-extract-shas.txt"
    manifest_values "$onnx_manifest" "$section" extract > "$extract_paths"
    manifest_values "$onnx_manifest" "$section" extract_sha256 > "$extract_shas"
    if [ ! -s "$extract_paths" ] || [ "$(wc -l < "$extract_paths")" -ne "$(wc -l < "$extract_shas")" ]; then
        echo "$kind extract and checksum lists are empty or have different lengths" >&2
        exit 1
    fi
    paste "$extract_paths" "$extract_shas" | while IFS="$(printf '\t')" read -r entry_sha_path entry_sha; do
        [ -f "$extract/$entry_sha_path" ] || {
            echo "$kind NuGet package is missing $entry_sha_path" >&2
            exit 1
        }
        verify_sha256 "$extract/$entry_sha_path" "$entry_sha"
        case "$entry_sha_path" in
            runtimes/linux-x64/native/third-party-programs.txt)
                cp "$extract/$entry_sha_path" "$out/runtime/"
                cp "$extract/$entry_sha_path" "$out/notices/THIRD-PARTY-OPENVINO.txt"
                ;;
            runtimes/linux-x64/native/*)
                cp "$extract/$entry_sha_path" "$out/runtime/"
                ;;
            LICENSE)
                cp "$extract/$entry_sha_path" "$out/notices/ONNXRUNTIME-LICENSE.txt"
                ;;
            ThirdPartyNotices.txt)
                cp "$extract/$entry_sha_path" "$out/notices/THIRD-PARTY-ONNXRUNTIME.txt"
                ;;
            *)
                echo "Unexpected $kind package entry $entry_sha_path" >&2
                exit 1
                ;;
        esac
    done
    printf '%s\n' "$package_sha" > "$out/$checksum_file"
    rm -rf "$extract" "$archive" "$extract_paths" "$extract_shas"
}

mkdir -p "$out/runtime" "$out/models" "$out/notices"

onnx_manifest="$repo/vendor/onnxruntime/MANIFEST.toml"
stage_package runtime onnxruntime.platforms.linux-x86_64.runtime onnxruntime-package.sha256
stage_package openvino onnxruntime.platforms.linux-x86_64.openvino openvino-package.sha256

models_json="$repo/vendor/models/model.json"
models_manifest="$repo/vendor/models/MANIFEST.toml"
if [ ! -f "$models_json" ]; then
    echo "Precise model manifest missing: $models_json" >&2
    exit 1
fi
json_field() {
    awk -v key="\"$2\"" '
        $0 ~ key"[[:space:]]*:" {
            sub(".*" key "[[:space:]]*:[[:space:]]*\"", "")
            sub("\".*", "")
            print
            exit
        }
    ' "$1"
}
json_pca_field() {
    awk -v key="\"$2\"" '
        /"pca"[[:space:]]*:[[:space:]]*null/ { exit }
        /"pca"[[:space:]]*:[[:space:]]*\{/ { in_pca=1; next }
        in_pca && /\}/ { exit }
        in_pca && $0 ~ key"[[:space:]]*:" {
            sub(".*" key "[[:space:]]*:[[:space:]]*\"", "")
            sub("\".*", "")
            print
            exit
        }
    ' "$1"
}

model_file=$(json_field "$models_json" onnx_file)
model_sha=$(json_field "$models_json" onnx_sha256)
if [ -z "$model_file" ] || [ -z "$model_sha" ]; then
    echo "model.json is missing onnx_file or onnx_sha256: $models_json" >&2
    exit 1
fi
cp "$models_json" "$out/models/model.json"
model_tracked="$repo/vendor/models/$model_file"
model_local="$repo/vendor/models/files/$model_file"
if [ -f "$model_tracked" ]; then
    echo "Using tracked precise model: $model_tracked"
    cp "$model_tracked" "$out/models/$model_file"
elif [ -f "$model_local" ]; then
    echo "Using build-context precise model: $model_local"
    cp "$model_local" "$out/models/$model_file"
else
    model_url=$(awk '/^[[:space:]]*mirror_url[[:space:]]*=/{sub(/^[^=]*=[[:space:]]*"/, ""); sub(/".*$/, ""); print; exit}' "$models_manifest")
    if [ -z "$model_url" ]; then
        echo "Precise model missing at $model_tracked (and $model_local) and MANIFEST.toml defines no mirror_url" >&2
        exit 1
    fi
    if ! curl --fail --location --retry 3 --silent --show-error "$model_url" \
        --output "$out/models/$model_file"; then
        rm -f "$out/models/$model_file"
        echo "Precise model download failed; place the pinned $model_file at $model_tracked or make the MANIFEST mirror URL available" >&2
        exit 1
    fi
fi
verify_sha256 "$out/models/$model_file" "$model_sha"

pca_file=$(json_pca_field "$models_json" file)
pca_sha=$(json_pca_field "$models_json" sha256)
if [ -n "$pca_file" ]; then
    cp "$repo/vendor/models/$pca_file" "$out/models/$pca_file"
    verify_sha256 "$out/models/$pca_file" "$pca_sha"
fi
cp "$repo/vendor/models/THIRD-PARTY-PRECISE-SCAN.txt" "$out/notices/"

(
    cd "$out"
    find runtime -type f -print | LC_ALL=C sort | xargs sha256sum
    sha256sum "models/model.json" "models/$model_file"
    if [ -n "$pca_file" ]; then
        sha256sum "models/$pca_file"
    fi
) > "$out/precise-assets.sha256"
