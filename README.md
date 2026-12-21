# dupesift

로컬 및 NAS/홈서버에 쌓인 대용량 영상 라이브러리에서 **중복 영상을 찾아 정리**하는 초경량 웹 기반 중복 영상 정리 도구.

단일 서버 바이너리(`dupesift-server`)가 백그라운드에서 폴더를 인덱싱하고 웹 대시보드(`http://localhost:8080`)를 제공합니다. 영상을 옮기거나 복사하지 않고 **있는 자리에서 그대로** 분석합니다. 웹 폴더 선택기는 서버·컨테이너 내부 경로를 탐색합니다.

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](#라이선스)

---

## 무엇을 찾나

파일이 똑같은 경우뿐 아니라, **눈으로 보면 같은 영상인데 파일은 다른** 경우까지 찾는다.

- **완전 동일** — 바이트까지 같은 파일
- **재인코딩 / 포맷 변환** — 코덱·비트레이트·컨테이너만 바뀐 같은 영상
- **크기·크롭·워터마크 변형** — 리사이즈, 잘라내기, 로고 삽입
- **부분 클립** — 긴 원본에서 잘라낸 짧은 영상이나 하이라이트 편집본
- **강하게 변형된 사본** — 색 보정·강한 크롭·자막·화면비 변경으로 pHash가 크게 달라진 사본(심층 분석)

기본 검사(pHash)는 위의 앞 네 가지(완전 동일·재인코딩·크기 변형·부분 클립)를 항상 찾는다. 강하게 변형된
사본은 옵션의 **심층 분석**을 켰을 때만 찾는다(기본 꺼짐).

| 검사 | 찾는 것 | 비용 |
| --- | --- | --- |
| 기본 검사 | 완전 동일 + 재인코딩·크기 변형 + 부분 클립 | 파일마다 영상 표본 디코드 |
| **심층 분석**(옵션, 기본 꺼짐) | + 학습된 시각 특징과 오디오 지문으로 찾는 변형된 사본 | 처음 검사 시간과 메모리가 크게 늘어남(아래 요구사항) |

심층 분석은 같은 검사 과정에서 영상 특징을 함께 뽑고, 인덱싱이 끝나면 후보 쌍을 검증한다. 기존 결과를
지우지 않고, 심층 분석만 찾은 관계는 **POSSIBLE** 묶음으로 더하며 기존 관계에는 **심층 분석 일치 / 검토 필요**
등급을 붙인다. 진행 상태·일시정지와 저장된 심층 분석 데이터 정리는 **옵션** 화면에 있다. 이미 검사한
라이브러리에서 켜면 모든 파일을 다시 분석한다.

## 특징

- **백그라운드 동작** — 성능 모드와 작업량에 따라 실행량을 제한합니다. 유휴 상태의 UI CPU 표시는 실제 프로세스 CPU 사용량이 항상 0%임을 보장하지 않습니다.
- **단일 서버 아키텍처** — 서버 실행 파일에 웹 UI와 엔진을 통합합니다. 실행 파일 크기와 FFmpeg 등 부속 파일은 빌드·배포 구성에 따라 달라집니다.
- **서버 폴더 탐색** — 웹 폴더 선택기로 서버의 폴더를 탐색하거나 경로를 입력합니다.
- **끊겨도 이어서** — 파일이 추가·변경되면 자동 반영하고, 중단된 스캔은 다음에 이어서 진행합니다.
- **HDD·NAS·도커 지원** — 저장장치별 읽기 상한과 Docker 배포 구성을 제공합니다. 처리량과 하드웨어 가속 지원은 장치·드라이버에 따라 달라집니다.
- **대규모 재스캔 최적화** — near 후보 인덱스는 SQLite에 유지하고, whole-file은 매칭 때마다 메모리에서 표본 키 색인을 만들며, 부분 클립은 메모리 LSH로 후보를 골라 변경 파일 중심으로 판정합니다. exact도 영향받은 해시 버킷만 다시 만듭니다.
- **명확히 구분된 삭제 방식** — 기본값은 복원 가능한 OS 휴지통 이동이며, 별도 경고와 추가 확인을 거친 경우에만 영구 삭제를 수행합니다.
- **FFmpeg 디코드** — 영상 디코드·썸네일·오디오는 핀된 FFmpeg 번들을 사용합니다. 컨테이너·비트스트림 메타데이터만 자체 파서로 읽습니다.
- **오프라인 심층 분석** — 복사 탐지용 학습 모델(SSCD를 증류한 MobileNetV4 학생 모델, Apache-2.0)과 ONNX Runtime을 배포본에 함께 넣어 네트워크 없이 동작합니다(GPU 추론의 Windows ML 제조사 모듈만 예외로 내려받을 수 있음). 오디오 지문(FFmpeg Chromaprint)은 시각 후보를 보강할 뿐, 오디오만으로 중복을 정하지 않습니다. ONNX Runtime 텔레메트리는 꺼져 있습니다.
- **GPU 추론(선택, 기본 꺼짐)** — 옵션의 **GPU 추론**을 켜면 심층 분석 추론에 GPU를 씁니다. 처음 쓸 때 별도 프로세스로 GPU 결과를 CPU와 비교하는 검사를 하고, 그동안과 검사 실패·분석 중 GPU 오류 때는 CPU로 분석하며 사유를 옵션·대시보드에 표시합니다. 영상 디코드의 **하드웨어 가속**과는 별개 설정입니다. Windows는 Windows ML(DirectML, Windows 11 24H2 이상은 제조사 전용 모듈), Linux·Docker는 Intel GPU(OpenVINO)를 지원합니다. NVIDIA·AMD Linux 지원은 추후 별도 배포판으로 제공합니다. 실제 GPU에서의 속도·정확도는 아직 측정 전입니다.
- **다시 나타난 영상 정리** — 이전에 삭제한 영상과 내용이 같은 파일이 다시 생기면 대시보드에 알리고, 목록에서 하나씩 또는 여러 개를 골라 한 번에 삭제할 수 있습니다.

## 동작 방식

```
┌──────────────────────────┐      HTTP / JSON      ┌──────────────────────────┐
│  웹 브라우저 (Web UI)     │ ◄──────────────────► │  dupesift-server (단일)   │
│  Chrome, Edge, NAS, 모바일│                      │  Axum 초경량 웹 서버     │
│  - 중복 그룹 검토 및 삭제 │                      │  + 인덱싱·매칭·디코딩    │
│  - 서버 폴더 선택       │                      │  + SQLite DB            │
└──────────────────────────┘                      └──────────────────────────┘
```

웹 서버와 인덱싱 엔진이 단일 프로세스 내부에서 동작하여 IPC 오버헤드 없이 고속으로 데이터를 제공합니다.
설계 세부는 [ARCHITECTURE.md](ARCHITECTURE.md)에 정리돼 있다.

## 시스템 요구사항

| 항목     | 최소                           | 권장                    |
| -------- | ------------------------------ | ----------------------- |
| OS       | Windows 10 (64-bit) 또는 Linux | Windows 11 / 최신 Linux |
| CPU      | 64-bit 듀얼 코어(x86-64는 POPCNT 지원 필요) | 쿼드 코어 이상          |
| RAM      | 4 GB                           | 8 GB 이상               |
| 저장공간 | 라이브러리와 별도로 메타데이터·썸네일용 여유 공간 | —        |
| 디스크   | HDD / SSD / NAS 모두 가능       | SSD 또는 빠른 NAS       |
| FFmpeg   | 정상 분석 시작 및 fallback·썸네일·오디오 처리에 필요 | 핀된 번들 사용 |
| 심층 분석 | RAM 여유 1 GB 이상 | RAM 16 GB, 쿼드 코어 이상 |
| 심층 분석 GPU(선택) | 없음(CPU로 동작) | Windows: DirectX 12 GPU / Linux: Intel GPU와 `/dev/dri` |

- CPU 코어 외에도 저장장치 I/O, 코덱과 GPU 경로가 인덱싱 속도에 영향을 준다.
- 심층 분석을 켜면 처음 검사 시간이 CPU 기준 약 2.8–3.8배, 최대 메모리가 약 4.9–6.6배가 된다(평가 코퍼스 측정, 라이브러리·장비에 따라 다름). 추출 세션 수는 작업자 예산과 사용 가능한 메모리로 자동 제한된다.
- 라이브러리 원본은 복사하지 않고 제자리에서 인덱싱한다.
- macOS도 동작하지만, 일부 운영 지표가 집계되지 않는 best-effort 지원이다.

## 실행 및 사용 방법

### 방법 1 — 간편 실행 (Windows)

- **백그라운드 실행 (소스 빌드)**: `target/release/dupesift-server.exe`를 빌드한 뒤 `scripts/windows/start-web-background.vbs`를 더블클릭합니다.
  - 콘솔 창 없이 해당 실행 파일을 시작합니다. 브라우저 자동 열림은 서버 환경 설정을 따릅니다.
- **콘솔 로그 보며 실행**: `scripts/windows/start-web.bat`을 실행합니다(배포 패키지에서는 압축을 푼 폴더의 `start-web.bat`). 배포 패키지(`dupesift-server.exe`)와 로컬 빌드 경로(`target/release`, `target/debug`)를 자동으로 감지하여 실행합니다.
- **서버 안전 종료**: `scripts/windows/stop-web.bat`은 RPC(`/api/rpc/shutdown_server`)로 종료를 요청하고 10초간 기다립니다. blocking 작업이 남으면 서버 종료가 더 걸릴 수 있으며 스크립트는 경고를 출력합니다. 강제 종료는 `stop-web.bat /force`입니다.
- **윈도우 시작 시 자동 실행**: `Win + R` → `shell:startup` 입력 후, `scripts/windows/start-web-background.vbs`의 바로가기를 생성해 넣으면 PC 부팅 시 자동 실행됩니다.

### 방법 2 — Docker / NAS 환경 실행

단일 바이너리(`dupesift-server`)이므로 시놀로지 NAS, TrueNAS, Unraid, Docker 컨테이너 등에서 포트 8080을 포워딩하여 바로 실행할 수 있습니다. Unraid 템플릿·VAAPI·업데이트 방법은 [Unraid 배포 안내](docs/UNRAID_DEPLOYMENT.md)를 참고합니다.

Intel VAAPI 패키지 버전 기록, 이미지 직접 빌드와 digest 고정·복구는 [Unraid 배포 안내](docs/UNRAID_DEPLOYMENT.md#4-intel-quicksync--gpu-가속-확인)를 따릅니다.

이미지에는 PC 배포본과 같은 고정 LGPL FFmpeg(`vendor/ffmpeg/MANIFEST.toml`의 Linux 빌드, Chromaprint 포함)와 심층 분석용 모델·PCA 행렬·ONNX Runtime, Intel GPU용 OpenVINO 플러그인·GPU 런타임이 SHA-256 확인을 거쳐 들어 있습니다. Intel GPU로 심층 분석을 하려면 `/dev/dri`를 컨테이너에 연결하고 옵션의 GPU 추론을 켭니다. 장치가 없거나 GPU 검사를 통과하지 못하면 CPU로 돕니다.

> [!IMPORTANT]
> **외부 바인딩 시 보안 토큰 필수**: 로컬 루프백(`127.0.0.1`)이 아닌 외부 주소(`0.0.0.0` 또는 LAN IP)로 바인딩할 때는 비인가 원격 접근을 차단하기 위해 **`DUPESIFT_API_TOKEN` 설정이 필수**입니다. 토큰이 설정되지 않으면 서버 기동이 안전하게 거부됩니다.

```bash
# 기본 로컬 실행 (포트 8080, 127.0.0.1 바인딩)
./dupesift-server

# 외부/NAS 환경 실행 (0.0.0.0 바인딩 및 인증 토큰 필수 설정)
DUPESIFT_HOST=0.0.0.0 DUPESIFT_PORT=8080 DUPESIFT_API_TOKEN=your-secret-token DUPESIFT_MEDIA_DIR=/media ./dupesift-server
```
브라우저에서 접속 시 웹 로그인 화면에 `DUPESIFT_API_TOKEN` 값을 입력하면 안전한 HTTP 전용 세션 쿠키(`HttpOnly; SameSite=Strict`)를 발급받아 로그인됩니다. 브라우저 저장소에는 토큰이 남지 않으며, 옵션 화면에서 언제든지 세션을 로그아웃할 수 있습니다. 인터넷 등 공용망을 통해 원격 접속할 때는 Nginx, Caddy, Cloudflare Tunnel 등의 역방향 프록시(Reverse Proxy)를 앞단에 두어 HTTPS 암호화를 적용하세요(프록시가 전달하는 `X-Forwarded-Proto: https` 헤더에 따라 세션 쿠키에 `Secure` 플래그가 자동 부여됩니다).

IP 주소나 `localhost`로 직접 접속하면 같은 출처 요청은 자동 허용됩니다. 역방향 프록시 또는 사용자 지정 DNS 이름으로 접속할 때는 `DUPESIFT_ALLOWED_ORIGINS`에 정확한 출처를 쉼표로 구분해 지정하세요(예: `https://dupesift.example`). 와일드카드 `*`는 허용되지 않습니다.

그 밖의 환경 변수입니다. 분석 동작은 옵션 화면에서 바꾸고, 아래는 배포 환경을 맞출 때만 씁니다.

| 변수 | 기본값 | 용도 |
| --- | --- | --- |
| `DUPESIFT_DATA_DIR` | Windows `%LOCALAPPDATA%\dupesift`, 그 밖에는 임시 폴더 아래 `dupesift`(이미지는 `/data`) | DB·썸네일·백업·로그를 두는 폴더. Linux에서 직접 실행할 때는 임시 폴더가 지워질 수 있으니 지정한다 |
| `DUPESIFT_DB` | 시작 화면에서 고른 위치, 없으면 `<DUPESIFT_DATA_DIR>/dupesift.db` | DB 파일 경로만 따로 지정(고른 위치보다 우선) |
| `DUPESIFT_THUMB_DIR` | `<DUPESIFT_DATA_DIR>/thumbs` | 썸네일 캐시 폴더만 따로 지정 |
| `DUPESIFT_MEDIA_DIR` | `/media`가 있으면 `/media`, 없으면 루트(`C:\` 또는 `/`) | 웹 폴더 선택기의 기준 폴더 |
| `DUPESIFT_TRUSTED_PROXIES` | 없음(loopback 프록시만) | `X-Forwarded-For`를 믿을 프록시 IP/CIDR, 쉼표 구분 |
| `DUPESIFT_FFMPEG_DIR` | 실행 파일 폴더 → `PATH` | ffmpeg·ffprobe 폴더. 지정하면 그 폴더만 쓴다 |
| `DUPESIFT_NO_BROWSER` | 없음 | 설정하면 시작할 때 브라우저를 열지 않음 |
| `DUPESIFT_NO_TRAY` | 없음 | 설정하면 Windows 트레이 아이콘을 만들지 않음 |
| `DUPESIFT_HEADLESS` | 없음 | 위 두 가지를 함께 끔(서비스·컨테이너용) |
| `DUPESIFT_HDD_MODE` | 자동 | `off`면 HDD로 판별된 폴더에도 동시 읽기 상한을 두지 않음 |
| `DUPESIFT_HDD_IO_BUDGET` | `2` | HDD 폴더의 작업 예산 상한(2면 동시 디코드 1개) |
| `DUPESIFT_UNION_FS_CLASS` | `hdd` | 디스크 종류를 알 수 없는 묶음 파일 시스템(Unraid `/mnt/user`의 `shfs`, mergerfs) 폴더를 어떤 저장장치로 볼지(`hdd`·`ssd`·`unknown`). SSD 캐시 공유만 검사하면 `ssd` |
| `DUPESIFT_HWACCEL_DEVICE` | Linux: `/dev/dri/renderD128`(있으면), Windows: 기본 어댑터 | 하드웨어 디코드 장치. Linux는 VAAPI 장치 경로, Windows는 D3D11 어댑터 번호(`0`, `1` …). 하드웨어 가속은 옵션 화면에서 켤 때만 씀. 옵션 화면의 장치 선택보다 우선함. 심층 분석 GPU 장치는 ONNX Runtime이 고름 |
| `DUPESIFT_MODEL_DIR` | 실행 파일 옆 `models/` | 심층 분석 모델(`model.json`·`student_medium256_ep30_v1.onnx`)과 PCA 행렬을 둔 폴더 |
| `DUPESIFT_ONNXRUNTIME_DIR` | 실행 파일 옆 | ONNX Runtime 라이브러리 폴더 |

탐색 폴더·성능 모드·하드웨어 가속·디코드 시간 상한은 옵션 화면에서 정합니다.

dupesift는 새 데이터 폴더와 `dupesift.db`를 사용합니다. 기존 vidcull 데이터·설정·환경변수·로그인·자동 시작 항목을 읽거나 이전하지 않으며, 기존 폴더는 그대로 둡니다. 같은 라이브러리를 분석하기 전에 기존 vidcull을 종료하고 자동 시작을 직접 해제하세요. Docker/Unraid도 기존 볼륨을 재사용하지 말고 새 dupesift 데이터 디렉터리나 볼륨을 지정하세요.

### 방법 3 — 소스에서 빌드

사전 요구: **Rust 1.92+**, **Node.js 24.14+**.

```bash
# 1. 프론트엔드 정적 애셋 빌드 (app/dist 생성)
cd app
npm ci
npm run build
cd ..

# 2. 초경량 웹 서버 바이너리 빌드
cargo build -p dupesift-server --release
```

Windows 빌드 결과물은 `target/release/dupesift-server.exe`, Linux는 `target/release/dupesift-server`로 생성됩니다. 배포 파일 구성은 `.github/workflows/release.yml`을 기준으로 확인합니다.

FFmpeg 바이너리와 심층 분석 자산을 아직 받아둔 적이 없다면 먼저 한 번 받아둔다:

```powershell
.\scripts\fetch-ffmpeg.ps1
.\scripts\fetch-precise-assets.ps1
```

`fetch-precise-assets.ps1`은 런타임(Windows: Windows ML, Linux: ONNX Runtime과 OpenVINO 플러그인)을 공식 NuGet 패키지에서 받고, 저장소에 포함된 모델·PCA 행렬의 SHA-256을 확인한다.
로컬 사본은 `-ModelFrom`·`-RuntimeFrom`·`-OpenVinoFrom`으로 준다.

서버는 `DUPESIFT_FFMPEG_DIR`, 실행 파일 폴더, `PATH` 순으로 FFmpeg를 찾는다(못 찾으면 분석이 꺼진 Degraded 상태로 뜬다).
직접 빌드했다면 `vendor/ffmpeg/<platform>/*`을 `target/release/`로 복사하거나(`scripts/windows/build-server.bat`이 수행) `DUPESIFT_FFMPEG_DIR`을 지정한다.

실제 FFmpeg를 사용하는 daemon 테스트는 `DUPESIFT_FFMPEG_DIR`이
설정되어 있으면 그 값을 우선한다. 별도 설정이 없으면 위 스크립트가 내려받은
`vendor/ffmpeg/<platform>`의 체크섬 고정 번들을 사용하고, 번들도 없을 때만 시스템 `PATH`를 확인한다.
따라서 테스트 전용 실행 파일을 별도로 복사하거나 저장소에 커밋할 필요가 없다.

동일한 과정을 PowerShell에서 직접 실행하려면:

```powershell
Set-Location app; npm ci; npm run build; Set-Location ..
cargo build -p dupesift-server --release
```

## 사용법

1. **폴더 추가** — 옵션 화면에서 감시할 디렉터리를 등록한다. 강하게 변형된 사본까지 찾으려면 **심층 분석**을 켠다.
2. **작업 현황 확인** — 대시보드에서 인덱싱 진행률, 처리량, 폴더별 스캔 현황과 실패 작업을 확인하고 시작·일시정지·재개·전체 정지를 제어한다. 재스캔·강제 재스캔·라이브러리 초기화와 폴더 등록은 옵션 화면에서 관리한다.
3. **중복 영상 리뷰** — 리뷰 화면에서 탐지된 그룹을 썸네일과 신뢰도(EXACT / VERY_LIKELY / POSSIBLE)와 함께 비교한다. 화질·용량 기준으로 보존본이 자동 추천된다. 묶음마다 **모두 보관·중복 아님·보류**를 고르면 미검토·보류·완료 탭으로 나뉘고 다음 묶음이 열린다. 판단은 파일 쌍 단위로 저장돼 다시 매칭해도 유지되며, 파일 크기나 수정 시각이 바뀌면 다시 미검토가 된다. "중복 아님"으로 고른 관계는 목록에서 빠진다. 인덱싱 중 새로 찾은 묶음은 보고 있는 목록 순서를 흔들지 않고 "새 결과 N개 · 갱신" 버튼으로 받는다.
4. **안전 정리** — 리뷰 화면에서 그룹 하나씩 또는 목록에서 여러 그룹을 체크(현재 불러온 그룹 전체 선택 지원)해 **일괄 정리**할 수 있다. 기본 삭제는 OS 휴지통으로 보내며 복원된 파일을 감지한다. **영구 삭제**는 휴지통을 거치지 않아 파일을 되돌릴 수 없으므로 별도 경고와 추가 확인을 요구한다. 두 방식 모두 DB soft-delete와 삭제 저널을 거친다. 휴지통 삭제 직후 나오는 **실행 취소**는 그 화면에서 지운 묶음만 복원한다. 그 뒤에 다른 화면에서 또 삭제했다면 더 최근 삭제를 대신 되돌리지 않고 되돌릴 수 없다고 안내한다.
5. **다시 나타난 영상** — 삭제한 영상과 같은 내용의 파일이 다시 생기면 대시보드 알림에서 목록을 연다. 항목별로 지우거나, 체크박스·전체 선택으로 골라 한 번에 휴지통 또는 영구 삭제한다.

### 업그레이드

릴리스에서 플랫폼에 맞는 아카이브와 `SHA256SUMS`를 같은 폴더에 받는다. Linux에서는
`sha256sum --ignore-missing -c SHA256SUMS`를 실행해 받은 파일명 옆에 `OK`가 표시되는지 확인한다.
Windows에서는 `Get-FileHash <파일>`의 결과를 `SHA256SUMS`에서 해당 파일명 옆의 값과 비교한다.

지문 형식이나 DB 스키마가 바뀐 버전으로 올리면 서버가 시작할 때 업데이트(마이그레이션 또는 재분석) 승인을 요청한다.
승인 전에는 라이브러리를 바꾸지 않고, 승인 뒤에도 리뷰 판단·삭제 이력·설정·등록 폴더는 유지된다.
dupesift는 이전 제품(vidcull)의 데이터 폴더와 DB를 읽지 않는다. 다른 앱의 DB를 가리키면 파일을 건드리지 않고
시작 화면에서 새 위치를 고르게 한다(다시 시작하면 적용, `DUPESIFT_DB`를 쓰면 그 값을 바꾼다).

### 성능 모드

기본값은 **균형 모드**다. 설정 화면의 워커 수는 **최대 성능 모드의 상한**이며, 자동 조정을 사용하면
논리 CPU 수를 상한으로 삼는다. 기존 사용자가 명시적으로 저장한 모드는 업그레이드 후에도 유지된다.

설정을 저장하면 값은 즉시 영속화되지만, 진행 중인 파일 작업의 실행 조건은 바뀌지 않는다. CPU 모드·워커 수·
저장장치 I/O 상한·심층 분석·하드웨어 가속·GPU 추론·보존본 기준은 **다음 파일 작업 경계**에서 한꺼번에 적용된다.
보존본 기준 변경은 그 경계에서 기존 그룹의 보존본만 다시 고르며 재인덱싱하지 않는다. 감시 폴더 추가·제거와
부팅 시 실행 등록은 저장 직후 처리되고, 실행 일시정지 상태는 일반 설정 저장으로 변경되지 않는다.

| 모드 | 컴퓨터가 유휴 상태 | 사용자가 작업 중 | 썸네일 FFmpeg·프리워밍 | 모드별 순차 I/O 상한 |
| --- | --- | --- | --- | --- |
| 최대 성능 | 설정한 워커 전부 | 설정한 워커 전부 | CPU 수 기준 최대 8개 | 제한 없음 |
| 균형 | 설정한 워커의 약 1/2 | 최대 2개 | CPU 수의 약 1/2, 최대 4개 | 256 MiB/s |
| 절약 | 설정한 워커의 약 1/4 | 1개 | 1개 | 64 MiB/s |

절약 모드는 작업 사이에 최소 200ms를 쉰다. 실제 동시성은 디코더·저장장치별 안전 게이트에 의해 더 낮아질 수 있다. HDD나 NAS에서 다른 작업과 함께 사용할 때는 균형 또는 절약, 전용 SSD/NVMe에서 가장 빠르게 끝내려면 최대 성능이 적합하다.

로컬 볼륨은 물리 디스크별로, NAS는 UNC 공유별로 읽기 동시성을 따로 조절한다. 심층 분석은 옵션 화면에서
따로 일시정지할 수 있다. GPU 추론을 켜면 검사를 통과한 GPU를 이 순서로 시도한다: 제조사 전용 모듈(Windows 11
24H2 이상의 Windows ML 인증 모듈, 처음 쓸 때 Microsoft에서 받을 수 있음 / Linux OpenVINO) → Windows DirectML →
CPU. GPU를 쓰면 추출 세션은 1개다.

## 개발

```bash
# 1. 프론트엔드 개발 서버 (Vite HMR, RPC 프록시가 없어 화면·디자인 확인용.
#    실제 데이터는 npm run build 후 아래 서버의 :8080에서 본다)
cd app
npm ci
npm run dev           # http://localhost:5173

# 2. 백엔드 웹 서버 개발 실행 (기본 포트 8080)
cargo run -p dupesift-server

# 3. HTTP RPC CLI (선택)
cargo run -p dupesift-cli -- status
cargo run -p dupesift-cli -- groups --format csv
cargo run -p dupesift-cli -- rescan "D:\\Videos"

# 4. 테스트 실행 (단계별로 하나씩, 결과는 test-results/와 docs/test-runs/에 남는다)
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/test-run.ps1 -Stage T0,T1
```

릴리스 아카이브의 `dupesift`/`dupesift.exe`와 Docker 이미지의 `/app/dupesift`에도 같은 CLI가 포함된다. CLI 기본 주소는 `http://127.0.0.1:8080`이며 `--url http://host:port`로 변경할 수 있다(하위 명령보다 앞에 두며 https는 지원하지 않는다). 서버에 API 토큰이 설정되어 있으면 같은 값을 `DUPESIFT_API_TOKEN` 환경 변수로 지정한다.

단계 구성과 결과 공유 방법은 [docs/commands.md](docs/commands.md#테스트-실행기단계별-결과-파일)에 있다.

## 라이선스

이 프로젝트는 **[MIT License](LICENSE)** 로 배포된다. 번들된 FFmpeg 등 제3자 구성요소는 각자의 라이선스(고지 파일 참고)를 따른다.
