# Unraid Docker 배포 가이드 (dupesift Web UI & Server)

dupesift은 Unraid NAS 환경에서 웹 브라우저(`http://[UNRAID-IP]:8080`)로 영상 중복 검사, 그룹 검토 및 삭제를 수행하는 서버(`dupesift-server`)를 제공합니다. 심층 분석의 오디오 지문은 시각 후보를 보강할 뿐 오디오만으로 중복을 정하지 않습니다.

---

## 1. 주요 특징 및 Unraid 최적화

1. **단일 올인원 서버 바이너리 (`dupesift-server`)**
   - 백그라운드 고속 인덱싱 데몬 + Axum 고성능 HTTP 서버 + Svelte SPA Web UI 통합 임베딩.
   - 추가 프로세스 관리자(supervisord 등) 없이 컨테이너 하나로 완벽 구동.
2. **백그라운드 작업량 제어**
   - 썸네일 사전 생성과 인덱싱에 실행 상한을 적용합니다. 현재 값은 daemon의 `indexing/`, `thumbnails.rs`, `throttle.rs`를 확인합니다.
   - UI의 유휴 CPU 표시는 실제 프로세스의 CPU 0%를 보장하지 않습니다.
   - 백그라운드 스로틀 모드(`balanced` 기본값, `full` 최대 성능, `eco` 저전력). 옵션 화면에서 고르며 재시작해도 유지됩니다.
3. **VA-API 하드웨어 디코딩 경로**
   - `/dev/dri` 패스스루와 드라이버·코덱 지원 조건이 필요합니다. 이미지는 `LIBVA_DRIVER_NAME`을 고정하지 않아 libva가 커널 드라이버에 맞는 VA-API 드라이버를 고릅니다(Intel i915 → iHD, 안 되면 i965 / AMD amdgpu → radeonsi). 다르게 고르려면 컨테이너 환경 변수 `LIBVA_DRIVER_NAME`을 지정하고, GPU가 여러 개면 옵션 화면의 하드웨어 가속 장치에서 고르거나 `DUPESIFT_HWACCEL_DEVICE`로 지정합니다(환경 변수가 우선). NVIDIA는 VA-API 경로가 없어 지원하지 않습니다. AMD 경로는 실기 검증 전입니다.
   - GPU 사용 중에도 파일 읽기·해시·지문 계산 등은 CPU와 저장장치를 사용합니다.
   - 같은 `/dev/dri:/dev/dri` 매핑은 Intel OpenVINO 심층 분석 플러그인의 GPU 장치로도 사용합니다. 디코드의 하드웨어 가속과는 별개인 옵션 화면의 **GPU 추론**을 켤 때만 시도하며(심층 분석이 켜져 있어야 함), 처음 쓸 때 별도 프로세스 검사를 통과해야 GPU를 씁니다. 장치가 없거나 검사·초기화에 실패하면 ONNX Runtime CPU 실행으로 돌아가고 옵션 화면에 사유를 표시합니다. 임베딩에 쓰는 OpenVINO C++ 런타임 자체는 telemetry를 전송하지 않으며, 컨테이너 밖의 사용자 OpenVINO 동의 설정을 변경하지 않습니다.
4. **대용량 NAS 최적화**
   - 같은 크기 파일이 있을 때만 해시를 읽어 EXACT를 판정하고, 영속 후보 인덱스와 증분 매칭을 사용합니다.
   - 디렉터리 체크포인트, 배치 조회·저장, 진행률 증분 집계를 사용합니다. 성능 향상 폭은 실제 NAS 코퍼스에서 측정해야 합니다.

---

## 2. Unraid 배포 방법

> [!NOTE]
> **vidcull 컨테이너에서 옮기는 경우**: 기존 컨테이너를 업데이트하지 말고 새 `dupesift` 컨테이너를 만듭니다. dupesift는 vidcull의 DB·설정·`VIDCULL_*` 환경 변수·appdata를 읽지 않으므로 `/data`는 새 경로(예: `/mnt/user/appdata/dupesift`)로 지정하고 폴더 등록·분석을 처음부터 합니다. 두 컨테이너가 같은 라이브러리를 동시에 분석하지 않도록 vidcull 컨테이너는 먼저 중지합니다. vidcull appdata는 지우지 않고 남겨 둘 수 있습니다.
>
> **업데이트 시점**: 이미지는 릴리스 태그(`v*`)가 게시될 때만 빌드됩니다. `latest`와 `0.6.4`·`0.6` 같은 버전 태그(`docker-publish.yml`의 semver 규칙)가 함께 갱신되며, `main` 브랜치 변경만으로는 새 이미지가 나오지 않습니다.

### 방법 1: Unraid Docker XML 템플릿 사용 (가장 추천)

1. `deploy/unraid/dupesift-unraid.xml` 파일을 Unraid 서버의 템플릿 디렉터리로 복사합니다:
   ```bash
   cp deploy/unraid/dupesift-unraid.xml /boot/config/plugins/dockerMan/templates-user/my-dupesift.xml
   ```
2. Unraid 웹 관리자 페이지(`http://[UNRAID-IP]`) 접속 → **Docker** 탭 이동.
3. 하단의 **Add Container (컨테이너 추가)** 클릭.
4. **Template (템플릿)** 드롭다운에서 **dupesift**을 선택합니다.
5. 설정 확인:
   - **WebUI Port**: `8080` (기본값)
   - **Data Path**: `/mnt/user/appdata/dupesift` ↔ `/data` (SQLite DB 및 캐시)
   - **Media Path**: `/mnt/user/video` ↔ `/media` (비디오 라이브러리)
   - **Security API Token**: 필수. 웹 로그인에 쓸 긴 임의 문자열(비우면 컨테이너가 시작 직후 종료됨)
   - **PUID / PGID**: `99 / 100` (Unraid 기본 `nobody:users`). 마운트 소유권이 다르면 해당 UID/GID로 바꿉니다.
   - **Trusted Proxy CIDRs**: 직접 접속이면 비워 둡니다. 별도 프록시 컨테이너를 거치면 그 프록시 IP/CIDR만 쉼표로 지정합니다.
   - **Hardware Acceleration Device**: `/dev/dri` (옵션 화면에서 하드웨어 가속 또는 GPU 추론을 켤 때만 필요)
6. **Apply (적용)** 버튼을 누르면 즉시 컨테이너가 생성되고 실행됩니다!

---

### 방법 2: Unraid 터미널에서 `docker run` 직접 실행 (1줄 설치)

Unraid 웹 터미널이나 SSH 콘솔에서 다음 명령어를 실행합니다. 호스트에 `/dev/dri`가 없으면 `--device` 줄을 빼고 실행합니다.

```bash
docker run -d \
  --name=dupesift \
  --net=bridge \
  -p 8080:8080 \
  --device=/dev/dri:/dev/dri \
  -v /mnt/user/appdata/dupesift:/data \
  -v /mnt/user/video:/media \
  -e DUPESIFT_PORT=8080 \
  -e DUPESIFT_HOST=0.0.0.0 \
  -e DUPESIFT_API_TOKEN=your-secure-token \
  -e PUID=99 \
  -e PGID=100 \
  --restart=unless-stopped \
  ghcr.io/csjin97/dupesift:latest
```

이미지에는 같은 HTTP API 계약을 쓰는 `/app/dupesift` CLI도 포함됩니다. 컨테이너 환경의 `DUPESIFT_API_TOKEN`을 그대로 사용해 `docker exec dupesift /app/dupesift status`처럼 상태를 확인하거나 그룹·재스캔 명령을 실행할 수 있습니다.

> [!IMPORTANT]
> **인증 토큰 필수**: `DUPESIFT_HOST=0.0.0.0`으로 비루프백 바인딩 시 비인가 접근을 막기 위해 **`DUPESIFT_API_TOKEN`이 반드시 설정되어야 합니다.** 토큰이 누락되면 컨테이너가 시작 시 즉시 종료됩니다.

> **비루트 실행과 기존 볼륨**: 이미지의 엔트리포인트는 서버 프로세스를 `PUID`/`PGID`(기본 Unraid `99/100`)로 낮춘 뒤 실행합니다. `/data`가 이전 루트 실행 이미지에서 만들어져 있으면 첫 기동에 해당 소유권으로 한 번 맞춰 기존 DB·설정이 계속 읽히고 갱신되도록 합니다. `/media`는 소유권을 바꾸지 않으므로 읽기 전용이면 읽기 권한, 삭제 기능을 쓰면 쓰기 권한이 `PUID`/`PGID`에 있어야 합니다.

> **안전 팁 (Read-Only 모드)**:
> 처음 스캔 시 실수로 원본 파일이 삭제되는 것을 방지하려면 미디어 볼륨을 읽기 전용(`:ro`)으로 마운트할 수 있습니다:
> `-v /mnt/user/video:/media:ro`

---

### 방법 3: Docker Compose 플러그인을 사용하는 경우

Unraid에 `Docker Compose Manager` 플러그인이 설치되어 있다면 `deploy/docker/docker-compose.yml`을 사용합니다. 호스트에 `/dev/dri`가 없으면 Compose 파일의 `devices` 블록을 지운 뒤 해당 파일이 있는 폴더에서 실행합니다. 실행 전 `volumes`의 `/volume1/video`를 실제 미디어 경로(예: `/mnt/user/video`)로, `./dupesift-data`를 appdata 경로로 바꿉니다. Compose 파일의 `watchtower` 서비스(이미지 자동 갱신)는 선택 profile이라 기본으로는 켜지지 않습니다. `docker.sock`으로 호스트 Docker 전체 권한을 쥐기 때문입니다. 자동 갱신을 원하면 `docker compose --profile autoupdate up -d`로 실행하고, 아니면 Unraid Docker 탭이나 `docker compose pull && docker compose up -d`로 직접 갱신합니다.

```bash
# DUPESIFT_API_TOKEN 환경변수를 설정하고 구동
DUPESIFT_API_TOKEN=your-secure-token docker compose up -d
```

---

## 3. 웹 UI 접속 및 사용법

1. 웹 브라우저(PC, 태블릿, 모바일 등)에서 접속:
   ```
   http://[Unraid서버IP]:8080
   ```
   - 최초 접속 시 웹 로그인 화면이 나타납니다. 컨테이너에 설정한 `DUPESIFT_API_TOKEN` 값을 입력하면 안전한 HTTP 전용 세션 쿠키(`HttpOnly; SameSite=Strict`)가 발급되어 로그인됩니다. 브라우저 저장소에는 토큰이 남지 않으며, 옵션 화면에서 세션을 로그아웃할 수 있습니다.
   - **원격 접근 및 HTTPS**: 외부 인터넷에서 안전하게 원격 접속하려면 Nginx Proxy Manager, Caddy, SWAG 등의 역방향 프록시(Reverse Proxy)를 앞단에 두고 HTTPS 인증서를 적용하세요. 프록시가 `X-Forwarded-Proto: https` 헤더를 전달하면 세션 쿠키에 `Secure` 속성이 자동 적용됩니다.
   - **프록시 클라이언트 IP**: `DUPESIFT_TRUSTED_PROXIES`가 비어 있거나 없으면 loopback 프록시만 `X-Forwarded-For`를 보낼 수 있습니다. Docker 브리지의 프록시는 실제 프록시 주소/CIDR(예: `172.20.0.10/32`)을 설정해야 하며, 클라이언트가 직접 보낼 수 있는 미신뢰 프록시 헤더는 무시됩니다. 프록시 체인은 오른쪽에서 왼쪽으로 신뢰 목록에 없는 첫 주소를 클라이언트로 사용합니다.
2. **옵션** 페이지:
   - **스캔 폴더 추가**: 컨테이너 내부 경로인 `/media` (또는 하위 폴더 `/media/Movies`, `/media/Series`)를 입력하고 추가합니다.
   - **CPU 스로틀 모드**: `Full`(최대 성능), `Balanced`(기본값), `Eco`(NAS 부하 최소화) 중 선택.
   - **심층 분석**(기본 꺼짐)과 **GPU 추론**·**하드웨어 가속** 토글. 부분 클립 검사는 항상 켜져 있습니다.
   - 재스캔·강제 재스캔과 **라이브러리 초기화**도 여기서 합니다.
3. **대시보드**:
   - **시작 / 일시정지 / 재개 / 전체 정지** 버튼으로 실시간 인덱싱을 제어합니다.
   - 진행률, 처리량, 폴더별 스캔 현황, 실패 작업과 회수 가능 용량을 확인합니다.
   - 진행 조회 주기는 대시보드에서 바꿀 수 있으며, 비싼 통계 조회는 진행 폴링보다 느린 별도 주기로 갱신됩니다.
4. **중복 리뷰**:
   - 중복 클러스터를 신뢰도와 함께 살펴보고 영상을 나란히 비교합니다.
   - 그룹별 또는 여러 그룹을 선택해 정리합니다. 기본 삭제는 휴지통으로 이동하고, 영구 삭제는 별도 확인을 요구합니다.

---

## 4. Intel QuickSync / GPU 가속 확인

현재 Docker 런타임은 Ubuntu 24.04 기반이며, [Intel이 안내하는 그래픽 PPA](https://dgpu-docs.intel.com/installation-guides/installing-packages-from-the-intel-ppa.html)(`ppa:kobuk-team/intel-graphics`)의 `intel-media-va-driver-non-free`(iHD), libva, gmmlib을 설치합니다. 미디어 패키지는 `deploy/docker/vaapi-packages.list`의 이름 목록으로 설치하며 PPA 우선순위 600으로 빌드 시점의 후보 버전을 선택합니다. PPA가 구버전을 제거해도 과거 버전을 요구하지 않습니다. 저장소 갱신·의존성 해결·설치 실패는 그대로 빌드를 실패시킵니다. 이미지는 `LIBVA_DRIVER_NAME`을 고정하지 않고(libva가 커널 드라이버에 맞춰 고름), 고정 FFmpeg 정적 빌드가 Ubuntu 드라이버를 찾도록 `LIBVA_DRIVERS_PATH=/usr/lib/x86_64-linux-gnu/dri`를 지정합니다. FFmpeg 자체는 apt 패키지가 아니라 PC 배포본과 같은 `vendor/ffmpeg/MANIFEST.toml`의 고정 LGPL 빌드입니다(`/app/ffmpeg`). 컨테이너의 사용자 공간만 변경하며 Unraid 호스트 커널은 업데이트하지 않습니다.

프런트엔드·Rust 빌드 단계는 Bookworm을 사용하지만 최종 실행 이미지는 Ubuntu입니다. 실행 중인 컨테이너가 실제로 어느 런타임을 사용하는지는 이미지 생성 시각이나 빌드 단계 이름 대신 다음 명령으로 확인합니다. 아래 `dupesift`은 실제 컨테이너 이름으로 바꿉니다. 저장소의 Compose 기본 이름은 `dupesift-nas`입니다.

```bash
docker exec dupesift cat /etc/os-release
docker inspect --format '{{.Image}}' dupesift
docker image inspect --format '{{.Id}}' ghcr.io/csjin97/dupesift:latest
```

컨테이너의 이미지 ID와 새로 내려받은 태그의 이미지 ID가 다르면 컨테이너는 아직 이전 이미지를 사용하고 있습니다. 두 ID가 같아도 런타임이 Bookworm이면 해당 태그에 Ubuntu 기반 빌드가 게시됐는지 확인해야 합니다. Intel 미디어 패키지의 실제 버전은 해당 이미지 안의 설치 기록이 기준입니다. `/usr/share/dupesift/vaapi-packages.txt`에는 주요 설치 버전이, `installed-packages.txt`에는 전체 설치 목록이 기록됩니다. 실행 중 버전은 아래 `dpkg-query` 결과로 확인합니다.

Unraid 콘솔에서 GPU 장치가 정상적으로 인식되는지 확인합니다:

```bash
# Intel QSV / AMD 장치 확인
ls -la /dev/dri
# 출력 예시:
# drwxr-xr-x  2 root root       100 Sep  6 15:00 .
# crw-rw----  1 root video 226,   0 Sep  6 15:00 card0
# crw-rw----  1 root render 226, 128 Sep  6 15:00 renderD128
```

컨테이너 내부에서 하드웨어 가속 드라이버가 작동하는지 확인:
```bash
docker exec dupesift vainfo --display drm --device /dev/dri/renderD128
```
`Driver version: Intel iHD`와 `VAProfile...` 목록이 나오면 컨테이너에서 VA-API 초기화가 성공한 것입니다. `renderD128`이 없으면 먼저 `ls -la /dev/dri`로 실제 render 노드 이름을 확인해 명령에 반영합니다.

초기화에 실패하면 컨테이너에 GPU가 전달됐는지와 런타임 패키지 버전을 확인합니다:
```bash
docker exec dupesift ls -la /dev/dri
docker exec dupesift dpkg-query -W libva2 libdrm2 libigdgmm12 intel-media-va-driver-non-free
docker exec dupesift cat /usr/share/dupesift/vaapi-packages.txt
```
Unraid 컨테이너 설정의 Device 항목 또는 Extra Parameters에 `/dev/dri` 전달이 있어야 합니다. `vainfo`가 실패하면 로그에 표시된 실제 `libva`/`iHD` 초기화 오류를 먼저 해결해야 합니다.

서버·프런트엔드를 빌드하지 않고 드라이버 환경만 확인하려면 저장소 루트에서 다음을 실행합니다. GPU 확인 명령은 `/dev/dri/renderD128`이 있는 Linux/Unraid 호스트에서 실행합니다.

```bash
docker build --pull --no-cache -f deploy/docker/Dockerfile --target runtime-base -t dupesift-vaapi:local .
docker run --rm --device /dev/dri:/dev/dri dupesift-vaapi:local vainfo --display drm --device /dev/dri/renderD128
```

이 이미지는 드라이버 검증용입니다. 제품 이미지는 저장소 루트에서 `docker build -f deploy/docker/Dockerfile -t dupesift:local .`로 빌드합니다. `Dockerfile`은 `cargo-chef`를 사용해 의존성 레이어가 분리되어 있으므로, 소스 코드 수정 후 재빌드 시 `cargo chef cook` 단계가 `CACHED`로 적중하여 1~2분 내로 증분 빌드가 완료됩니다 (캐시 적중 확인: 소스 수정 후 같은 명령을 다시 실행해 `RUN cargo chef cook` 단계가 `CACHED`로 표시되는지 확인). 완전 클린 재빌드가 필요할 때만 `--no-cache`를 붙입니다. 드라이버 갱신 시 위 명령으로 APT 설치 캐시를 쓰지 않고 다시 빌드하고, 설치 기록의 libva·gmmlib·iHD 조합을 함께 검토합니다. 새 패키지가 필요할 때만 이름 목록과 Dockerfile의 PPA 우선순위 대상을 함께 수정합니다. 버전 숫자를 갱신하는 잠금 파일은 사용하지 않습니다. 초기화 성공 뒤 실제 영상 디코딩도 별도로 확인해야 합니다.

### 이미지 버전 고정과 복구

`Dockerfile`의 기본 이미지 세 개는 digest로 고정합니다. 기본 이미지 보안 업데이트는 digest를 명시적으로 갱신해야 적용됩니다. [Docker 공식 안내](https://docs.docker.com/build/building/best-practices/#pin-base-image-versions)

게시 워크플로는 `image-manifest-<commit>` 아티팩트에 `image-reference.txt`, `source-commit.txt`, 패키지 이름 목록과 실제 설치 목록을 보관합니다. 검증한 배포를 유지하거나 되돌릴 때는 `image-reference.txt`의 `ghcr.io/...@sha256:...` 전체 값을 Unraid Repository 또는 Compose `image`에 사용합니다. `latest` 태그는 다른 빌드로 이동할 수 있습니다.

APT 저장소 스냅샷을 고정하지 않으므로 같은 소스도 재빌드 시 패키지 버전과 이미지가 달라질 수 있습니다. 설치 목록은 이력을 추적하는 증거이며 같은 이미지를 재생성하는 잠금 파일은 아닙니다. 검증한 배포의 재사용·복구는 보관된 이미지 digest를 사용합니다. 패키지 설치 성공만으로 Alder Lake-N 실기기 검증이 완료된 것은 아닙니다. 위 `vainfo`와 실제 디코딩이 성공한 이미지 digest를 배포 기준으로 삼습니다.

---

## 5. 컨테이너 헬스체크 및 트러블슈팅

- **상태 확인**:
  ```bash
  curl -i http://localhost:8080/health
  # 응답: HTTP/1.1 200 OK (ok)
  ```
  `/health`는 DB를 열지 않는 생존 확인입니다. `/health/ready`는 시작 결정 대기·적용 중 또는 엔진 준비 전에는 503을 반환합니다. 업데이트 대기의 503을 자동 재시작 조건으로 사용하지 말고 웹의 결정 화면을 확인합니다. DB·update-state sidecar·lock·백업은 `/data` 영속 볼륨에 함께 보존합니다.
- **실시간 로그 확인**:
  ```bash
  docker logs -f dupesift   # Unraid 템플릿 이름. Compose 배포는 docker-compose.yml의 container_name
  ```
- **Unraid에서 도커 업데이트가 안 되는 경우**:
  1. **Repository 설정 확인**: Unraid Docker 탭에서 `dupesift` 컨테이너 편집 -> **Repository**가 `ghcr.io/csjin97/dupesift:latest`로 설정되어 있는지 확인합니다. (`dupesift:latest`로 되어 있으면 Unraid가 업데이트를 감지할 수 없습니다.)
  2. **GitHub Packages (GHCR) 공개 여부 확인**: GitHub 저장소/프로필의 **Packages** -> `dupesift` -> **Package settings**에서 가시성이 **Public**으로 되어 있어야 Unraid가 인증 없이 업데이트를 받을 수 있습니다. (Private 상태인 경우 401 Unauthorized 오류 발생)
  3. **강제 업데이트 (Force Update)**: Unraid **Docker** 탭에서 `dupesift` 아이콘 클릭 -> **Force Update**를 실행하여 최신 이미지를 강제로 내려받습니다.
  4. **Compose로 배포한 경우 업데이트**: 기존 배포의 Compose 디렉터리에서 실행합니다.
     ```bash
     docker compose pull dupesift
     docker compose up -d --no-deps --force-recreate dupesift
     ```
     `docker restart`는 기존 컨테이너를 재시작하므로 내려받은 새 이미지를 적용하지 않습니다. Unraid 템플릿으로 배포한 컨테이너는 위 Compose 명령 대신 **Force Update**를 사용합니다. 이미지 변경을 적용하려면 기존 볼륨·장치·환경 설정을 유지한 채 컨테이너를 재생성해야 합니다. [Docker Compose 공식 문서](https://docs.docker.com/reference/cli/docker/compose/up/)
- **초기화(DB 리셋)**:
  옵션 화면의 `라이브러리 초기화`를 사용합니다. 업데이트 결정·복구 대기 중에는 먼저 해당 화면의 복구 절차를 확인합니다. DB와 update-state sidecar·백업을 임의로 삭제해 대기를 우회하지 않습니다.

---

## 6. 최대 성능 극대화 튜닝 가이드 (Max Performance Guide)

수만 편 이상의 대용량 라이브러리를 전속력으로 분석하고 싶다면 다음 설정을 권장합니다:

### 1. 전속력 실행 설정
```bash
  --shm-size=1g \
```
- 옵션 화면에서 성능 모드를 `Full`로 고르면 쿨다운을 없애고 사용자 worker 상한과 논리 코어 수 범위에서 작업합니다. 저장장치 gate와 파일 간 충돌 제어도 적용됩니다.
- **하드웨어 가속**: 옵션 화면의 "하드웨어 가속 (FFmpeg)" 토글로 켭니다(기본 꺼짐, `/dev/dri` 매핑 필요). FFmpeg 지문 디코드와 썸네일에 쓰이며 GPU 초기화 성공을 보장하지 않습니다. 일부 GPU 드라이버에서 호스트 정지가 의심된 사례가 있고 GPU 디코드는 기기마다 지문이 달라질 수 있으니 같은 GPU에서 충분히 확인한 뒤에만 켜십시오.
- `--shm-size=1g`는 컨테이너 `/dev/shm` 상한을 정합니다. 이 값만으로 디코드 처리량 향상이나 GPU 버퍼 확보를 보장하지 않습니다.

### 2. 스토리지 I/O 분리 (SSD 캐시 풀 권장)
- **미디어 볼륨(`/media`)**: 대용량 비디오가 저장된 HDD 어레이 (`/mnt/user/video`)
- **데이터 볼륨(`/data`)**: SQLite DB 및 썸네일 캐시는 반드시 **고속 NVMe/SATA SSD 캐시 풀** (`/mnt/user/appdata/dupesift`)에 마운트하십시오.
  DB·썸네일·백업·로그는 모두 `DUPESIFT_DATA_DIR`(이미지 기본값 `/data`) 아래에 저장됩니다. 이전 버전은 썸네일·백업을 컨테이너 임시 폴더에 두었으므로 업그레이드 후 썸네일은 한 번 다시 만들어집니다.
- **효과**: 비디오 읽기와 DB 쓰기가 같은 HDD에서 번갈아 일어나며 생기는 탐색(seek) 경합을 줄입니다. 개선 폭은 장비와 라이브러리에 따라 다르므로 실제 환경에서 확인하십시오.
