# Stage 1: Fetch and verify precise-scan assets from the pinned manifests.
FROM ubuntu:24.04@sha256:008173c23f95b170204355c12626cb5a965d779a7e1283b09e9cffbb1bf33ca3 AS precise-assets
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates curl unzip \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /assets
COPY scripts/release/stage-docker-precise-assets.sh /tmp/stage-docker-precise-assets.sh
COPY vendor/models/ /src/vendor/models/
COPY vendor/onnxruntime/ /src/vendor/onnxruntime/
RUN chmod +x /tmp/stage-docker-precise-assets.sh \
    && /tmp/stage-docker-precise-assets.sh /src /assets/out

# Stage 1b: The MANIFEST-pinned LGPL FFmpeg (same build as the Linux release archive), so the
# image decodes and fingerprints exactly like the PC builds.
FROM ubuntu:24.04@sha256:008173c23f95b170204355c12626cb5a965d779a7e1283b09e9cffbb1bf33ca3 AS ffmpeg
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates curl xz-utils \
    && rm -rf /var/lib/apt/lists/*
COPY scripts/release/stage-docker-ffmpeg.sh /tmp/stage-docker-ffmpeg.sh
COPY vendor/ffmpeg/MANIFEST.toml /src/vendor/ffmpeg/MANIFEST.toml
RUN bash /tmp/stage-docker-ffmpeg.sh /src/vendor/ffmpeg/MANIFEST.toml /out

# Stage 2: Build Web UI
FROM node:24.14.1-bookworm-slim@sha256:b506e7321f176aae77317f99d67a24b272c1f09f1d10f1761f2773447d8da26c AS frontend
WORKDIR /app
COPY app/package*.json ./
RUN npm ci
COPY app/ ./
RUN npm run build

# Stage 3: Cargo Chef planner (의존성 분석)
# Same toolchain as rust-toolchain.toml and release.yml (verify-doc-baseline.ps1 checks it).
FROM rust:1.92.0-bookworm@sha256:e90e846de4124376164ddfbaab4b0774c7bdeef5e738866295e5a90a34a307a2 AS chef
RUN cargo install cargo-chef --locked
WORKDIR /src

FROM chef AS planner
COPY Cargo.toml Cargo.lock ./
COPY .cargo/ .cargo/
COPY crates/ crates/
RUN cargo chef prepare --recipe-path recipe.json

# Stage 4: Build dependencies then application binary
FROM chef AS builder
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY --from=planner /src/recipe.json recipe.json
ENV CARGO_BUILD_JOBS=2
# 의존성 크레이트만 먼저 컴파일하여 Docker 레이어로 캐싱 (소스 수정 시 캐시 재사용)
RUN cargo chef cook --release --recipe-path recipe.json -p dupesift-server -p dupesift-cli
# 소스 코드 및 프론트엔드 빌드 산출물 복사
COPY Cargo.toml Cargo.lock ./
COPY .cargo/ .cargo/
COPY crates/ crates/
COPY --from=frontend /app/dist ./app/dist
RUN cargo build --locked --release -p dupesift-server -p dupesift-cli

# Stage 3: Runtime container for Unraid / Docker
# Intel 미디어 드라이버와 그 의존성을 Noble용 그래픽 PPA에서 함께 설치한다.
FROM ubuntu:24.04@sha256:008173c23f95b170204355c12626cb5a965d779a7e1283b09e9cffbb1bf33ca3 AS runtime-base
LABEL maintainer="dupesift Unified Project"
LABEL description="Ultra-fast, NAS-friendly video duplicate finder server"
COPY deploy/docker/vaapi-packages.list /usr/share/dupesift/vaapi-packages.list

# Intel 공식 안내의 PPA를 사용한다. 커널 드라이버는 컨테이너에 설치하지 않는다.
# https://dgpu-docs.intel.com/installation-guides/installing-packages-from-the-intel-ppa.html
# PPA는 구버전을 보존하지 않으므로 현재 후보를 설치하고 실제 버전을 기록한다.
RUN if [ -f /etc/apt/sources.list.d/ubuntu.sources ]; then \
        sed -i 's/Components: main/Components: main universe multiverse restricted/g' /etc/apt/sources.list.d/ubuntu.sources; \
    elif [ -f /etc/apt/sources.list ]; then \
        sed -i 's/ main$/ main universe multiverse restricted/' /etc/apt/sources.list; \
    fi \
    && apt-get update -o APT::Update::Error-Mode=any \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    ca-certificates curl software-properties-common python3-launchpadlib \
    && add-apt-repository --yes --no-update ppa:kobuk-team/intel-graphics \
    && printf '%s\n' \
       'Package: intel-media-va-driver-non-free libigdgmm12 libva2 libva-drm2 libva-x11-2 libva-wayland2 va-driver-all vainfo intel-opencl-icd libze-intel-gpu1 libze1' \
       'Pin: release o=LP-PPA-kobuk-team-intel-graphics' \
       'Pin-Priority: 600' > /etc/apt/preferences.d/dupesift-intel-media \
    && apt-get update -o APT::Update::Error-Mode=any \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    i965-va-driver \
    mesa-va-drivers \
    util-linux \
    && tr -d '\r' < /usr/share/dupesift/vaapi-packages.list > /tmp/vaapi.list \
    && xargs -r env DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends < /tmp/vaapi.list \
    && xargs -r dpkg-query -W -f='${binary:Package}\t${Version}\n' \
       libdrm2 i965-va-driver mesa-va-drivers < /tmp/vaapi.list \
       > /usr/share/dupesift/vaapi-packages.txt \
    && cat /usr/share/dupesift/vaapi-packages.txt \
    && apt-get purge -y --auto-remove software-properties-common python3-launchpadlib \
    && dpkg-query -W -f='${binary:Package}\t${Version}\n' > /usr/share/dupesift/installed-packages.txt \
    && rm /tmp/vaapi.list \
    && rm -rf /var/lib/apt/lists/*

# The pinned FFmpeg sits next to the server, where FfmpegBinaries::resolve looks first.
COPY --from=ffmpeg /out/ffmpeg /out/ffprobe /app/
COPY --from=ffmpeg /out/ffmpeg-version.txt /out/ffmpeg-archive.sha256 /usr/share/dupesift/
COPY vendor/ffmpeg/THIRD-PARTY-FFMPEG-linux.txt /usr/share/dupesift/THIRD-PARTY-FFMPEG.txt
# Static FFmpeg loads VA-API drivers with dlopen; point it at Ubuntu's driver directory.
ENV LIBVA_DRIVERS_PATH=/usr/lib/x86_64-linux-gnu/dri

# 드라이버 스택만 확인할 때는 --target runtime-base로 서버 빌드를 생략할 수 있다.
FROM runtime-base AS runtime
WORKDIR /app
COPY --from=builder /src/target/release/dupesift-server /app/dupesift-server
COPY --from=builder /src/target/release/dupesift /app/dupesift
COPY --from=precise-assets /assets/out/runtime/ /app/
COPY --from=precise-assets /assets/out/models/ /app/models/
COPY --from=precise-assets /assets/out/notices/ /usr/share/dupesift/
COPY --from=precise-assets /assets/out/precise-assets.sha256 /usr/share/dupesift/precise-assets.sha256
COPY --from=precise-assets /assets/out/onnxruntime-package.sha256 /usr/share/dupesift/onnxruntime-package.sha256
COPY --from=precise-assets /assets/out/openvino-package.sha256 /usr/share/dupesift/openvino-package.sha256
COPY app/static/third-party-notices.txt /usr/share/dupesift/third-party-notices.txt
COPY LICENSE /usr/share/dupesift/LICENSE
COPY deploy/docker/entrypoint.sh /usr/local/bin/dupesift-entrypoint
RUN chmod 0755 /usr/local/bin/dupesift-entrypoint

# Default directories for media library and persistent DB
RUN mkdir -p /media /data \
    && printf '0\n' > /usr/share/dupesift/openvino-telemetry-opt-out.txt
VOLUME ["/media", "/data"]

EXPOSE 8080
ENV DUPESIFT_DATA_DIR=/data
ENV DUPESIFT_PORT=8080
ENV DUPESIFT_HOST=0.0.0.0
ENV DUPESIFT_MODEL_DIR=/app/models
ENV DUPESIFT_ONNXRUNTIME_DIR=/app
ENV PUID=99
ENV PGID=100
ENV HOME=/data
# LIBVA_DRIVER_NAME is left unset so libva picks the driver from the kernel DRM driver
# (i915 -> iHD, then i965; amdgpu -> radeonsi). Set it at run time only to override.
# Default log level is info (or the level saved in Options); set RUST_LOG only for
# operator per-target/span filters or an initial default before any UI level is saved.

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD curl -f "http://localhost:${DUPESIFT_PORT:-8080}/health" || exit 1

ENTRYPOINT ["/usr/local/bin/dupesift-entrypoint"]
CMD ["/app/dupesift-server"]
