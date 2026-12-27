# 빌드·테스트·검증 명령

명령의 단일 출처는 Rust 매니페스트, `app/package.json`, 실행 스크립트와 `.github/workflows/`다. 이 문서는 자주 쓰는 진입점만 제공한다.

## 로그 선택과 비교 이미지

옵션의 로그 레벨은 서버 설정에 저장되어 재시작 뒤 복원된다. 저장 선택은 환경의 기본 레벨보다 우선하고, `RUST_LOG`의 target/span/field 필터는 보존한다. 화면은 저장값·적용값·환경 기본값을 구분한다. 비교 화면의 시각 표시는 직접 검증된 일치 장면에만 붙으며, 근거 없는 미리보기는 대표 이미지로 표시한다. 시각별 썸네일 요청 계약은 [IPC 55 기록](design/ipc-v55.md)에 있고, 현재 IPC·설정 blob 버전은 `crates/dupesift-ipc/src/protocol.rs`가 정본이다.

## 실행 원칙

### 공통 환경 진입점 (Windows)

자기 source checkout의 entry를 사용한다. 아래 명령은 각각의 build/test/eval 실행 창과 작업 승인을 대체하지 않는다. `doctor` 단독은 읽기 전용이며 actual build/eval/install을 하지 않는다. build/test는 필요한 prerequisite만 준비하고 기존 낮은 우선순위·Job·timeout 실행기를 호출한다. 검증된 자산은 같은 app tree+lock+Node/npm에서 복사 재사용한다. 미검증 dist는 채택하지 않으며 기존 dist를 소유된 보존 폴더로 옮긴 뒤 기존 source로 재생성한다. 누락 의존성은 owned node_modules에 `npm ci --offline --no-audit --no-fund`로만 준비한다. 오프라인 캐시가 부족하면 실패를 보존하고 네트워크 설치·upgrade로 우회하지 않는다.

```powershell
./scripts/dev-env.ps1 doctor
./scripts/dev-env.ps1 prepare -For config  # 없을 때만 local map 생성; 기존 map 덮어쓰기 금지
./scripts/dev-env.ps1 prepare -For build
./scripts/dev-env.ps1 build -ArtifactId review-001 -Targets all
# server/scorers를 별도로 요청하려면 -Targets server 또는 scorers, 각각 새 ID
./scripts/dev-env.ps1 test -Stage T0
./scripts/dev-env.ps1 prepare -For test -Stage T2
./scripts/dev-env.ps1 prepare -For eval -ArtifactId review-001 -Corpus normal
./scripts/dev-env.ps1 eval -ArtifactId review-001 -Corpus normal -RunId normal-001
./scripts/dev-env.ps1 eval -ArtifactId review-001 -Corpus vcsl -RunId vcsl-001
# 양쪽 서버에 같은 검증된 scorer를 쓰려면 eval/prepare -For eval에 -ScorerArtifactId <id> 추가
Get-Help ./scripts/dev-env.ps1 -Examples
```

`-Workspace`는 해당 entry가 있는 source root이며 생략하면 script 위치에서 결정한다(cwd 무관). 다른 checkout을 지시하면서 현재 runner를 재사용하면 거부한다. `-Config`로 외부 local map을 명시할 수 있고, 기본은 `git rev-parse --git-common-dir` 아래 `dupesift-dev-env.json`이다. 공통 root는 그 Git metadata의 부모 또는 명시적 `-CommonRoot`로 결정한다. 개인 절대경로는 이 local map에만 두고 tracked 문서·소스에는 넣지 않는다.

Local map schema1 (아래 `<...>`는 실제 로컬 값으로 한 번 채우는 자리표시자):

```json
{
  "schema": 1,
  "ffmpeg": "<absolute existing manifest-pinned bundle>",
  "artifactRoot": "<absolute immutable artifact store>",
  "ownedTargets": [{"workspace": "<absolute fixed checkout>", "path": "<absolute existing exclusive target>"}],
  "corpora": {
    "normal": {"kind": "synthetic", "path": "<absolute corpus directory>", "manifest": "<same directory>/manifest.tsv"},
    "vcsl": {"kind": "real", "dataset": "vcsl", "path": "<absolute videos directory>", "manifest": "<absolute ground_truth.json>"}
  }
}
```

`ownedTargets`는 기존 target junction이 있을 때만 필요하다. 새 junction을 만드는 기능은 없다. target의 실제 소유 기록과 다른 등록 worktree의 target을 읽기 전용으로 비교한다. broken/shared target, shared data links, output collision은 workload 전에 거부한다. `doctor`는 lock/도구/FFmpeg pin marker·필수 DLL/자산 provenance/roots·links/named corpus·GT 상태와 단일 복구 action을 출력한다(준비 부족은 exit2). `doctor -ArtifactId <id>`는 완료 artifact도 검사한다. archive marker는 파일 자체의 공식 배포 무결성 인증을 대신하지 않으며 실행 인계 때 전체 파일 해시도 비교한다.

build는 server와 scorer의 explicit Cargo target을 별도 단계로 실행하고 새 ID로 원자 발행한다. `manifest.json`과 그 digest를 담은 `.complete`가 모두 맞아야 소비할 수 있다. 실패한 `.partial-*`와 run 로그는 보존하며 자동 삭제하지 않는다. `fresh=true`도 정상 Cargo cache 결과일 수 있어 mtime 변경·강제 재링크를 요구하지 않는다. artifact는 source cleanSHA/tree/config/toolchain, asset/FFmpeg, 요청·emitted target, exit와 output hash를 연결하며 로컬 manifest를 SLSA 인증으로 주장하지 않는다.

mutable 준비·test/build 로그는 `data/dev-env/`, eval은 `data/eval/<RunId>/`에 남는다. eval은 기존 run을 지우지 않고 새 ID를 요구하며 기존 하위 runner의 경로·링크 guard를 유지한다. 낮은 단계의 `-BinaryDir`는 명시적 fixture/유지보수용으로 남지만 기본 평가 entry는 artifact ID만 받는다. real 평가는 indexing 후 정지 DB+WAL 사본을 만들어 동결 `eval_real`로 채점한다. synthetic도 정지 사본에서만 채점하며 원래 결과 DB를 migration/metadata 기록으로 바꾸지 않는다.

현재 등록된 비교 ID: `reset-base-8a2ccd4`. 후속 infrastructure 커밋은 이 기준 바이너리를 바꾸지 않는다. 기존 evidence-backed 두 단계 handoff만 `import -ImportDir <owned frozen directory> -ArtifactId <new ID>`로 등록할 수 있으며 raw EXE만의 import는 거부한다.

### 기존 하위 실행기

- 변경과 가장 가까운 crate·test부터 실행하고 필요할 때만 workspace 전체로 넓힌다.
- 무거운 명령은 PC 전체에서 한 번에 하나만 낮은 우선순위로 실행한다. 직접 실행할 때 빌드 동시성은 `$env:CARGO_BUILD_JOBS = "2"` 이하로 제한하고 테스트·rayon 스레드도 별도로 제한한다. 단계 실행기의 더 낮은 제한(각 1)은 유지한다.
- 세션 중단 뒤 재실행하기 전에는 남은 `cargo`, `rustc`, linker, 앱 프로세스를 확인한다.
- Windows 평가·채점(`eval-index.ps1`)은 Job committed memory 기본 4GiB, 단계 실행기(`test-run.ps1`)는 6GiB 상한 안에서 돈다(`-MemoryLimitMB`로 조정). 테스트는 직렬 rustc 외에 링커·테스트 하네스가 겹치는 여유를 평가보다 크게 잡았다. 16GiB PC 기준의 보수적 운영값이며 모든 빌드의 최대 사용량을 실측한 보장은 아니다. 프로세스를 suspended로 만들고 Job에 넣은 뒤 시작하므로 초기 자식도 제한·Idle/BelowNormal을 상속한다.
- 메모리 감시는 약 1초마다 current·peak committed를 state JSON에 남기며, peak가 상한의 75%(`-MemoryWarningPercent`)에 닿거나 OS가 할당 초과를 통지하면 Job 전체를 중단한다. 평가의 `memory-state.json`·`metrics.json`·`result.json`, 테스트의 `stages/*.memory.json`·단계 JSON·로그에서 원인과 peak를 확인한다. Job 상한은 할당을 거부하므로 감시 사이의 급증도 상한을 넘지 못하며, 실행기가 닫히면 남은 자식도 종료한다.
- 환경 의존 검사를 건너뛰었다면 이유와 필요한 환경 변수·도구를 결과에 남긴다.

## 테스트 실행기(단계별, 결과 파일)

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/test-run.ps1 -Stage T0,T1        # tier 또는 단계 id
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/test-run.ps1 -Resume test-results/<실행 ID>
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/test-run.ps1 -Audit                # 단계에 속하지 않은 test target
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/test-report.ps1                    # docs/test-runs/README.md 재생성
```

- 단계 정의는 `scripts/test-stages.json`이다. T0 Job 메모리(`t0-job-memory`)·실행기(`t0-runner`)·공통 환경(`t0-dev-env`)·평가 경로(`t0-eval-paths`·`t0-eval-real-safety`)·디코드 인자(`t0-decode-args`)·릴리스 검증(`t0-release-verify`)·남은 부품 검사(`t0-orphans`: 배포·도구 목록에 없는 실행 파일, 엔진이 읽지 않는 `DaemonSettings` 필드, 원시 tracing 경로)·하네스(`t0-harness`)·기준선 검증기(`t0-doc-baseline`)·dev-env 종료 코드(`t0-dev-env-exit`)·증류 Python 단위(`t0-python-distill`, torch·onnx 필요)·제3자 고지문(`t0-notices`: `Cargo.lock`·`package-lock.json`이 바뀌면 `scripts/gen-third-party-notices.py`로 다시 생성)·rustfmt(`t0-fmt`), T1 clippy(CI와 같은 명령)·core·ipc·scanner·db·cli, T2 지문·매칭·합성·membench(FFmpeg 필요)·실제 데이터셋 채점 Python(`t2-python-eval-real`)·서버, T3 FFmpeg가 필요한 parser·thumb·daemon(lib·indexing·it), T8 UI(check·unit·e2e), T9 수동(FFmpeg 대량·GPU·실영상·합성 렌더·매칭 e2e·OS 상태 변경·daemon 부하, 실영상 폴더가 필요한 부분 클립 백필 측정 `t9-daemon-partial-bench`, daemon GPU 디코드 동치성 `t9-daemon-gpu`). GPU·정밀 모델 테스트는 `DUPESIFT_REQUIRE_HWACCEL`(`t9-daemon-gpu`·`t9-parser-hwaccel`)·`DUPESIFT_REQUIRE_PRECISE`(실행기가 `vendor`에 모델·ONNX Runtime이 있으면 FFmpeg 단계에 설정)가 있으면 SKIP 대신 실패한다. libx264로 테스트 영상을 만드는 T9 테스트(daemon stall·keepalive, 매칭 `partial_reframe_e2e`)는 생성 전용 FFmpeg(`DUPESIFT_GEN_FFMPEG_DIR`, 기본 `data/eval/ffmpeg`)로 만들고 핀 번들로 디코드한다.
- 단계는 하나씩 Idle 우선순위로, `CARGO_BUILD_JOBS`·`RUST_TEST_THREADS`·`RAYON_NUM_THREADS`=1, `DUPESIFT_DATA_DIR=<실행 폴더>/data`로 돈다. 시간을 넘기면 프로세스 트리를 끝내고 `failed-timeout`으로 남긴다. cargo 단계는 먼저 `--no-run`으로 빌드만 따로 재고(`buildTimeoutMin`, 기본 120분, 로그 `stages/<id>.build.log`), 빌드 실패는 `failed-build`·`failed-build-timeout`으로 테스트 실패와 구분한다. 시작할 때 다른 cargo·rustc·링커·vitest가 돌고 있으면 시작하지 않는다.
- 실행된 테스트가 0개면(필터 오타·feature 누락) `failed-empty`다. FFmpeg가 필요한 단계는 `DUPESIFT_REQUIRE_FFMPEG=1`로 SKIP 대신 실패한다. `manual` 단계는 `-IncludeManual`이나 단계 id·tier(`-Stage T9` 등)를 직접 지정했을 때만 돈다.
- 병합 전에는 `summary.json`의 각 단계 `verdict`가 `"passed"`인지 반드시 확인한다(`not-run`은 실행되지 않은 것이다). 실행기는 실패 단계가 있으면 1, 실행된 단계가 없으면 2로 끝난다.
- UI 테스트의 JUnit 결과 파일이 없으면 종료 코드가 0이어도 `failed-empty`다. 프로세스 시작이나 결과 파싱 중 예외는 `failed-runner`로 기록하고 단계 환경변수를 복구한다.
- 상세 결과는 `test-results/<실행 ID>/`(git 제외)에 남는다: `run.json`(PC·도구 버전·커밋), `stages/<id>.log`·`.json`·`.junit.xml`, `summary.md`. 요약(`summary.*`, `run.json`)은 `docs/test-runs/<실행 ID>/`에 복사돼 커밋으로 다른 PC와 공유되고, `docs/test-runs/README.md`에 PC·커밋별 비교표가 생긴다. `-NoPublish`로 끈다.
- 무거운 테스트는 cargo feature 뒤에 있어 기본 `cargo test`가 빌드·실행하지 않는다: `heavy-tests`(대량 FFmpeg·실제 영상·벤치), `gpu-tests`(GPU 디코드), daemon `os-tests`(휴지통·레지스트리·프로세스 우선순위). FFmpeg 대체 경로 검사(`t9-parser-fallback-batch`)의 H.264 테스트 영상은 libx264가 필요해 생성 전용 FFmpeg(`DUPESIFT_GEN_FFMPEG_DIR`, 기본 `data/eval/ffmpeg`)로 만든다. 디코드는 핀 번들로 한다.
- 실행기는 Windows(PowerShell 5.1·7)용이다. CI(`doc-baseline`, Windows)는 자체 검사와 `-Audit`만 돌린다(단계 실행의 프로세스 트리 종료·`cmd.exe` 사용은 Windows 기준).
- `-Audit`는 Cargo target의 단계 포함 여부를 검사하며, target 내부의 `#[ignore]` 실행까지 보장하지 않는다. 사용자 실영상 검사는 `-Stage t9-fingerprint-user-corpus -IncludeManual`로 별도 실행하며 `fixtures/real`에 서로 다른 영상 2개 이상이 필요하다. 선택한 영상의 디코드·변형 생성 실패는 SKIP하지 않는다.
- daemon·matcher·parser·db의 통합 테스트는 crate마다 `tests/it` 한 바이너리다. 파일 하나만 돌릴 때는 모듈 이름으로 거른다: `cargo test -p dupesift-daemon --test it -- indexing::`.

### 작업 중 시스템 응답성 확보

`CARGO_BUILD_JOBS`(= `build.jobs`)는 **병렬 rustc 프로세스 수만** 정한다. 테스트 하네스
스레드와 rayon 스레드풀은 제한하지 않으므로, 이 값만 낮춰도 `cargo test`가 코어를 전부
점유해 작업 중인 PC가 멈출 수 있다. 실행 병렬도는 따로 묶는다.

| 대상 | 변수 |
| --- | --- |
| 병렬 rustc 프로세스 | `CARGO_BUILD_JOBS` |
| 테스트 하네스 스레드 | `RUST_TEST_THREADS` 또는 `-- --test-threads=N` |
| rayon 스레드풀 (`dupesift-matcher`) | `RAYON_NUM_THREADS` |

매번 지정하기 번거로우면 **저장소 밖 상위 디렉터리**에 `.cargo/config.toml`을 둔다.
cargo가 현재 디렉터리에서 위로 올라가며 설정을 병합하므로 저장소 설정과 CI에 영향이 없다.

```toml
# 예: <저장소 부모 디렉터리>/.cargo/config.toml
[build]
jobs = 2

[env]
RUST_TEST_THREADS = { value = "2", force = false }
RAYON_NUM_THREADS = { value = "2", force = false }
```

`force = false`이므로 셸에서 환경변수를 지정하면 그 값이 우선한다. 무거운 실행은 낮은
우선순위로 띄우면 작업 중인 PC 응답성을 지키기 쉽다(PowerShell: `cmd /c "start /low /wait /b cargo test ..."`).

## 프로젝트 기준선

```powershell
powershell -NoProfile -File scripts/verify-doc-baseline.ps1
powershell -NoProfile -File scripts/test-doc-baseline.ps1
```

파일명은 기존 자동화와의 호환성을 위해 유지하지만, 검증 대상은 문서에 복제한 숫자가 아니라 앱 버전, IPC, DB migration, Rust와 Node 설정의 소스 간 일치다.

## Rust

```powershell
$env:CARGO_BUILD_JOBS = "2"
cargo fmt --check
cargo check -p <crate-name>
cargo test -p <crate-name>
cargo clippy -p <crate-name> --all-targets --all-features -- -D warnings
```

`<crate-name>`, `<test-name>`, `<bin-name>` 같은 꺾쇠 표시는 실제 대상 이름으로 바꿔 실행한다.

통합 전 전체 기준은 다음과 같다.

```powershell
cargo check --workspace
cargo test --workspace
cargo clippy --workspace --all-targets --all-features -- -D warnings
```

CI의 플랫폼·MSRV·보안 검사 조합은 `.github/workflows/ci.yml`을 그대로 따른다(Windows 축은 PR·수동·주 1회 일정). 문서·스킬만 바뀐 push는 `.github/workflows/docs-check.yml`이 하네스 동기화와 기준선을 검사한다.

## 웹 서버 (dupesift-server)

```powershell
cargo run -p dupesift-cli -- status
cargo run -p dupesift-cli -- groups --format json
cargo run -p dupesift-cli -- groups --format csv
cargo run -p dupesift-cli -- rescan "D:\\Videos"
```

기본 주소는 `http://127.0.0.1:8080`이며 `--url http://host:port`로 변경한다(하위 명령보다 앞에 두며 https는 지원하지 않는다). 서버 토큰이 설정된 경우 `DUPESIFT_API_TOKEN` 환경 변수에 토큰을 지정한다. 그룹 내보내기는 기존 `list_clusters` RPC를 페이지 끝까지 호출한다.

`dupesift-server`는 `app/dist`를 컴파일 시점에 포함한다(`crates/dupesift-server/src/assets.rs`의 RustEmbed, `crates/dupesift-server/build.rs`가 `../../app/dist` 변경을 추적). 서버 run·test·build 전에 그 worktree의 `app/dist`가 있는지, UI 소스보다 오래되지 않았는지 확인하고, 아니면 `app`에서 `npm run build`로 만든다(`scripts/windows/build-server.bat`과 같은 순서). 다른 worktree의 dist를 링크하지 않는다. 다른 무거운 빌드가 돌고 있으면 이 UI 빌드도 기다린다.

```powershell
# 개발 실행 (기본 바인딩은 src/config.rs, DUPESIFT_HOST·DUPESIFT_PORT로 변경)
cargo run -p dupesift-server

# 외부 바인딩 실행 (토큰 필수)
$env:DUPESIFT_HOST = "0.0.0.0"
$env:DUPESIFT_API_TOKEN = "your-secure-token"
cargo run -p dupesift-server

# 서버 단위 테스트 (src 안: 루프백·토큰 검증, Origin 차단, 경로 탐색 등)
# 401 재시도 화이트리스트는 UI의 app/src/lib/ipc/rpc.test.ts에서 검증한다.
cargo test -p dupesift-server

# 백그라운드 구동 및 정상 종료 스크립트 (Windows)
.\scripts\windows\start-web.bat
.\scripts\windows\stop-web.bat        # 정상 Graceful RPC 종료 (드레인 계약은 invariants.md)
.\scripts\windows\stop-web.bat /force # 강제 프로세스 종료
```

## UI

```powershell
Set-Location app
npm run check
npm test
npm run e2e
npm run dev
```

사용 가능한 `verify:*` 실제 흐름은 `app/package.json`에서 확인해 변경 영역에 맞는 것만 실행한다. 브라우저 설치 같은 최초 준비 조건은 Playwright 출력과 설정을 따른다.

## FFmpeg·회귀·성능

- parser 테스트 영상 생성 스크립트는 [`scripts/fixtures/`](../scripts/fixtures/README.md)에 있다. 현재 테스트가 사용하는 자료만 유지하며, 재생성은 추적 중인 영상·기준 프레임을 덮어쓰므로 일반 검증에서는 실행하지 않는다.
- 핀과 checksum: `vendor/ffmpeg/MANIFEST.toml`
- 다운로드·검증: `scripts/fetch-ffmpeg.ps1`. 업스트림 빌드가 지워지면 MANIFEST의 `mirror_url`(dupesift 비공개 Release)에서 `gh`로 받는다(로컬은 `gh auth login`, CI는 `GH_TOKEN`).
- FFmpeg가 필요한 통합 테스트는 바이너리를 찾지 못하면 `SKIP`을 출력하고 통과한다(실행기는 SKIP을 막는다). 직접 실행할 때 실제로 검증하려면 `$env:DUPESIFT_FFMPEG_DIR = (Resolve-Path vendor/ffmpeg/windows-x86_64).Path`로 지정하고, `$env:DUPESIFT_REQUIRE_FFMPEG = "1"`을 함께 주면 못 찾을 때 SKIP 대신 실패한다. `DUPESIFT_FFMPEG_DIR`을 주면 그 폴더의 ffmpeg·ffprobe만 쓴다(PATH와 섞지 않는다).
- 정밀 검사(precise scan) 모델·런타임: 핀은 `vendor/models/model.json`·`vendor/models/MANIFEST.toml`(증류 학생 ONNX `student_medium256_ep30_v1.onnx`, 저장소에 직접 포함)·`vendor/onnxruntime/MANIFEST.toml`(Windows ONNX Runtime DirectML 1.24.4 + DirectML 1.15.4, Linux ONNX Runtime 1.32.0 + OpenVINO plugin 1.8.1, 파일별 SHA-256), 준비·검증은 `scripts/fetch-precise-assets.ps1`다. 로컬 사본은 모델 `-ModelFrom <파일>`, 주 런타임 `-RuntimeFrom <nupkg>`, Linux 플러그인은 `-OpenVinoFrom <nupkg>`로 줄 수 있다. Docker 빌드는 모델을 `vendor/models/`(대체 `vendor/models/files/`), Linux nupkg를 `vendor/onnxruntime/linux-x86_64/`의 MANIFEST URL 파일명에서 먼저 찾고 같은 SHA-256으로 확인한다. 데몬은 `DUPESIFT_MODEL_DIR`·`DUPESIFT_ONNXRUNTIME_DIR`, 없으면 실행 파일 옆(`models/`, 라이브러리), debug 빌드는 `vendor/`를 찾는다. OpenVINO C++ 런타임은 telemetry를 보내지 않으며, Linux 데몬과 tar.gz는 `$HOME`의 OpenVINO 동의 파일을 만들거나 변경하지 않는다. Docker 이미지만 컨테이너 내부에 opt-out 파일을 둔다. 모델이 없으면 실제 모델 테스트는 `SKIP`을 출력한다. PCA-128 행렬(`vendor/models/sscd_pca128_v2.bin`, 평가와 겹치지 않는 공개 영상으로 적합)은 저장소에 있고 같은 매니페스트의 `pca_sha256`으로 확인한다(없으면 512-d 창, 다른 버전 문자열). Level-1 색인 백엔드 벤치(빌드·파일당 질의·전수·색인 메모리·exact 대비 후보 재현율, 시간·메모리 상한을 넘는 조합은 건너뛰고 표시): `cargo run --release -p dupesift-matcher --example learned_window_bench -- [파일 수,...] [exact,ivf] [초] [상한 초] [색인 상한 MiB]`. 기본은 무작위 단위 벡터이고, `DUPESIFT_BENCH_REAL_WINDOWS=<f32 파일>`(실제 영상의 512-d 풀링 창, little-endian f32 행)을 주면 PCA(`DUPESIFT_BENCH_PCA`, 기본은 저장소 행렬)로 투영한 실제 분포 창을 파일마다 이어 쓴다. 결과 줄에 색인 매개변수(IVF 목록 수·nprobe 등)가 함께 나온다.
- 정밀 검사 평가용 덮어쓰기는 환경 변수 하나 `DUPESIFT_PRECISE_EVAL`(쉼표로 구분한 `key=value`, 데몬 `precise/eval.rs`)로만 준다. 없으면 제품 기본값이다. `backend=exact|ivf|auto`(Level-1 색인, 기본 창 수로 자동), `threshold=<f32>`(Level-1 창 임계값, 기본 `LEVEL1_THRESHOLD`; 검증 θ와 별개이며 값이 바뀌면 관계 버전이 바뀌어 전부 다시 검증), `top_k=<n>`·`route_cap=<n>`(파일당·경로 후보 상한, 기본은 라이브러리 크기에 비례), `sessions=<n>`·`intra_threads=<n>`(추출 세션 수·세션당 스레드, 기본은 작업자 예산·코어 수/2·사용 가능한 물리 메모리의 동시 세션 예산). 학생 모델 VCSL 실측 한계 증가량 32.4 MiB/session에 약 98% 여유를 둔 64 MiB 추정치와 여유 메모리의 절반을 사용하며 조회 실패 시 기본 세션은 1개다. 명시적 `sessions=`은 이 상한보다 우선한다. 예: `$env:DUPESIFT_PRECISE_EVAL = "backend=ivf,threshold=0.62"`. `dev-env eval`, `eval-index.ps1`, `eval-real-index.ps1` 모두 `-Precise -PreciseBackend <exact|ivf|auto> -PreciseSessions <n>`을 지원하며, 실행 전 모델과 PCA를 한 run-local 폴더에 hardlink·대체 복사하고 시작 전 환경값, 정밀 완료/실패/pending, PCA fallback을 같은 공통 검증으로 기록한다. 백엔드는 검증 뒤 최종 관계(오탐 → 재현율 → 속도 → 자원)로 비교한다.
- 정밀 평가에서 `$env:DUPESIFT_PRECISE_EVAL = "spin=0"`은 ONNX Runtime의 intra-op 스레드 대기 중 회전을 끄고, `spin=1`은 켠다. `split_decode_threads=<1..=8>`은 학습 split FFmpeg 입력 디코더의 `-threads:v`만 평가할 때 덮어쓰며, 생략하면 제품 기본 `FFMPEG_VIDEO_DECODE_THREADS`(현재 2)를 유지하고 다른 FFmpeg 경로의 스레드 수·split 출력 인코더 `-threads:v 1`은 바꾸지 않는다. 평가 스크립트는 환경값에서 유효한 `spin`·`split_decode_threads`만 전달하며 백엔드와 세션 수는 실행 인자를 따른다.
- parser 실영상·hardware 검사: `crates/dupesift-parser/tests/`
- 합성 렌더 단계 `t9-synth-render`는 `libx264`가 있는 생성용 FFmpeg가 필요하다. 제품용 LGPL 번들의 `libopenh264`로 대체하면 기존 코퍼스 바이트 기준선이 달라지므로 대체하지 않는다. `scripts/fetch-eval-sources.ps1`로 준비한 뒤 `$env:DUPESIFT_FFMPEG_DIR = (Resolve-Path data/eval/ffmpeg).Path`로 지정하고 `scripts/test-run.ps1 -Stage t9-synth-render -IncludeManual -NoPublish`를 실행한다. 별도 worktree에서는 외부 생성용 폴더를 환경 변수로 가리키고 junction을 만들지 않는다.
- 지문 Criterion benchmark: `crates/dupesift-fingerprint/benches/`
- 썸네일 하드웨어 가속 측정: `crates/dupesift-daemon/examples/thumb_hwaccel_bench.rs`
- 지문 디코드 CPU·하드웨어·혼합 처리량: `scripts/measure-decode-throughput.ps1 -Dir <영상 폴더> -Parallel <제품 동시 FFmpeg 수> -Modes cpu,mix -HwFormats <codec[/pix_fmt]> -Rounds 3 [-Repeat N] [-Budget 10000] [-HwAccel <종류>] [-Device <장치>] -Out <csv>`. 컴파일 없이 제품 표본 인자(`uniform_stream.rs`)와 같은 1초/stride 표본 필터, 회전·`hwdownload` 조건을 써서 FFmpeg만 돌린다. 서로 다른 파일의 공용 큐를 빈 슬롯이 가져가며, `mix`는 하드웨어 작업이 `-HwSlots`보다 적고 지정 형식 파일이 있고 대기 파일이 `-HwMinQueue` 이상일 때만 하드웨어에 준다(실패는 같은 슬롯에서 소프트웨어 재시도). 모드는 라운드마다 순서를 돌려 번갈아 잰다. 장치 종류는 OS별 제품 기본값(d3d11va·vaapi)이며 cuda·qsv 등도 지정할 수 있다. `-Parallel`은 `ffmpeg_decode_slots`(최대 모드 코어/2, 균형 모드 유휴 코어/4)에 맞추고 배치 완료 시간·초당 파일 수로 판단한다. 큰 큐와 `-Parallel` 정도의 작은 큐를 둘 다 잰다. `-Verify`도 같은 인자로 파일마다 소프트웨어와 하드웨어의 제품 흑백 출력을 프레임별 MD5로 비교해 형식별 혼합 가능 여부를 낸다. `cpu-skip-loop-filter`는 과거 인자를 다시 재는 명시적 비제품 비교 모드이며 기본 측정에 넣지 않는다. `t0-decode-args`가 두 경로의 기본 인자 계약을 검사한다.
- matcher benchmark: `crates/dupesift-matcher/benches/`
- 메모리·확장성 측정: `crates/dupesift-membench/src/bin/`

예:

```powershell
cargo test -p dupesift-parser --test it -- <module-name>::
cargo bench -p dupesift-fingerprint --bench fingerprint
cargo run -p dupesift-daemon --example thumb_hwaccel_bench --release
cargo run -p dupesift-membench --bin <bin-name> --release
```

평가 DB 재매칭 검증은 먼저 SQLite backup API로 사본을 만든 뒤 `cargo run -p dupesift-membench --release --bin rematch_copy_check -- <사본 경로> 10`으로 실행한다. 마지막 인자는 해당 DB의 partial 거리 설정이다. 이 명령은 입력 사본에 migration·재매칭·VACUUM을 수행하므로 운영 DB를 직접 지정하지 않는다. 기존 그룹의 등급·전이성·구성 파일 집합이 동일한지 검사한다.

큰 라이브러리의 매칭 비용은 `scaled_match_bench`로 잰다. 평가 DB를 벌 수만큼 복제(벌마다 해시를 같은 마스크로 XOR해 벌끼리는 무관)하고 제품 매칭 경로로 cold·steady·파일 하나 추가·삭제를 잰다. `BENCH_ADD_COPIES=k`를 주면 마지막에 k벌을 한 번에 추가하는 큰 증분(첫 인덱싱 중 패스)도 재 `add_batch_ms`로 남긴다(`BENCH_ADD_BATCHES=n`이면 n번의 패스로 나눠 넣고 합계). 부분 클립 증분이 처음 검사와 같은지는 아래 `partial_replay_check`로 본다. 판정과 무관한 DEBUG 계산이 섞이므로 시간 비교는 `RUST_LOG=dupesift_matcher=info,dupesift_daemon=info`로 한다. 입력 DB는 도구가 migration할 수 있으므로 사본을 쓰고, 작업 폴더는 `data/eval/bench-<변경 이름>-<벌 수>`로 둔다. 결과는 작업 폴더의 `bench.json`(파일 수, 각 단계 ms, WAL 포함 DB 크기)에 남는다. 단계별 시간은 `RUST_LOG=dupesift_daemon=info,dupesift_matcher=info`의 "match pass timings" 로그에 나온다.

```powershell
target/release/scaled_match_bench.exe <평가 DB 사본> data/eval/bench-<변경 이름>-4 4
```

정밀 검사(learned) 증분 패스 비용은 `precise_incr_bench <learned 평가 DB> data/eval/bench-<변경 이름>-<벌 수> <벌 수>`로 잰다. 평가 DB를 작업 폴더로 복사해 벌마다 임베딩 차원 순열·오디오 word XOR로 무관한 벌을 만들고, cold 패스 결과를 `prepared.db`로 남겨 재사용한 뒤 스레드(`BENCH_THREADS`, 기본 `1,6`)마다 파일 `BENCH_DIRTY`개(기본 3)를 하나씩 dirty로 만들어 단계별 시간(색인 read·project·insert 포함)과 `learned_relations` digest를 출력한다(모델은 `DUPESIFT_MODEL_DIR`, 없으면 평가 폴더의 `precise-models`).

ignored 실기기 테스트는 테스트 소스의 요구 환경 변수를 먼저 확인한다. 실행 파일을 찾은 뒤 발생한 decode·지문 불일치는 환경 누락으로 숨기지 않는다.

### 합성 코퍼스 정확도 평가

r2의 `footage60` 기존 오탐 1,109건 중 458건은 짧은 공유이고, 공유 0초 651건 중 650건은 인접 샷이 있다. 나머지 한 쌍(`av1_g12_00002.mp4`, `h264_g12_00054.mp4`)의 최소 간격은 src2의 378~384초와 420~426초 사이 36초다. 인접 여부는 맥락을 설명하는 보조 지표이며 오탐에서 자동 제외하지 않는다. 정제판 `ivfclean`도 함께 비교한다.

합성 채점의 `report.txt`에서 **진짜 오탐**은 기존 음성 예측 중 매니페스트에 같은 원본의 겹치는 시간이 없는 경우다. **짧은 공유**는 교집합이 있지만 정답 기준에 못 미치거나 공통 인트로·아웃트로만 일치하는 경우다. 같은 원본의 반복된 교집합은 합집합으로 한 번만 센다. 짧은 공유를 정밀도 계산에서 빼며 Dup·Clip 정답과 경계 제외 규칙은 유지한다. 유형별로 중복을 제거하므로 같은 쌍이 Near와 Partial에 있으면 두 건이다. 진짜 오탐과 짧은 공유의 합이 기존 오탐이다.

상세 행의 마지막 두 열은 공유 시간(ms)과 같은 원본에서 겹치지 않는 두 샷 사이 간격이 0~30초인 경우가 있는지다. 인접 표시는 두 분류 모두에 붙을 수 있다. 원본 ID가 달라도 같은 도입부를 쓸 수 있으므로 새 오탐은 영상 근거를 함께 검토한다. VCSL·FIVR은 자체 정답과 `eval_real`을 유지한다.

기존 실행을 새 채점기로 비교할 때는 `python -B scripts/research/rescore.py --scorers <채점기 폴더> --map <평가 설정 JSON> --out <새 폴더> <실행 폴더> ...`를 사용한다. 완료된 실행의 `scoring-input` 복사본만 열고 정답 파일 SHA-256, 기존 음성 예측 목록과 합계, Dup·Clip 수치, 실영상 점수의 일치 여부를 검사한다. 결과는 실행별 `score.json`과 합성용 `report.txt`에 남는다.

공개 영상(CC-BY, Blender Foundation)으로 정답이 정해진 코퍼스를 만들고 실제 서버 경로의 정밀도·recall을 잰다. 모든 데이터는 gitignore된 `data/eval/` 아래에 둔다. 오탐 수는 이 코퍼스가 담은 오답 쌍(서로 다른 영화, 같은 영화의 겹치지 않는 구간, 공통 인트로, 검은 화면·컬러 바가 대부분인 서로 다른 영상, 화면 대부분을 가린 서로 다른 영상) 범위에서만 의미가 있다. 양성에는 재인코딩·크기·워터마크·크롭·짧은 다른 장면 삽입 등이 있다. 실제 라이브러리의 정밀도 근거로 일반화하지 않는다.

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/fetch-eval-sources.ps1
$env:DUPESIFT_FFMPEG_DIR = "$PWD\data\eval\ffmpeg"   # 생성 전용(libx264·libx265 포함)
cargo run -p dupesift-membench --release --bin eval_corpus -- data/eval/sources data/eval/corpus
Remove-Item Env:DUPESIFT_FFMPEG_DIR
./scripts/dev-env.ps1 build -ArtifactId corpus-check-001 -Targets all
./scripts/dev-env.ps1 eval -ArtifactId corpus-check-001 -Corpus normal -RunId corpus-check-001
```

같은 생성기의 별도 모드는 `--hard-edits`·`--hard-neg`·`--series`·`--mixed-aspect`(`<모드> data/eval/sources <출력 폴더>`)다. `--mixed-aspect`는 가운데 구간에만 필러박스(좌우 검은 띠)가 있는 세로·4:3 모음집 24편을 만들어 파일 단위 테두리 추적이 놓치는 클립을 잰다. local map `hard_neg_p3_2` 코퍼스는 `scripts/eval/build-hard-neg-corpus.ps1 -SourcesDir data/eval/sources -OutDir <출력 폴더> -FfmpegExe <생성용 ffmpeg>`로 만든다.

코퍼스 생성·다운로드는 별도 승인된 작업이며 common prepare가 자동으로 실행하지 않는다. 기본 평가에는 위 artifact/named corpus entry를 쓴다. 기존 `eval-index.ps1 -BinaryDir <폴더>`는 명시적 하위 유지보수 호출이며 암묵 target/release 기본값은 없다. `RunDir`는 저장소 test-results/ 또는 data/eval/ 아래에서 코퍼스와 겹치지 않아야 한다. common/artifact 경로는 기존 run 충돌을 먼저 거부하고, 하위 실행기의 기존 재분석·링크·삭제 guard는 완화하지 않는다.

balanced·eco는 사용자 활동에 따라 실제 worker 수가 달라진다. `-WorkerLimit 1`은 기존 `idle_worker_count` 상한을 고정하지만 balanced의 활동별 cooldown까지 없애지는 않는다. 시간 비교는 `-ThrottleMode full -WorkerLimit 1`로 한 worker만 사용하고 활동별 cooldown도 제거한다(`throttle.rs::effective_cooldown`). 상한 0(기본)은 제품의 적응형 동작을 유지하며 이런 실행의 시간은 활동 상태가 다르면 직접 비교하지 않는다. full을 worker 상한 없이 실행하는 것과 구분한다.

full 설정 적용은 제품 안에서 프로세스를 Normal로 복원한다. Windows 평가 실행기는 `eval-priority.ps1`의 Job 제한으로 서버와 그 자식이 BelowNormal을 유지하게 하고 매 관측 시 확인한다. 이 제한을 적용하지 못하면 측정을 실패로 처리하며, 다른 프로세스의 우선순위는 바꾸지 않는다. [Windows Job 우선순위 계약](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-jobobject_basic_limit_information)을 따른다.

`metrics.json`의 `job_peak_committed_bytes`는 서버와 자식 프로세스를 포함해 Windows가 계속 추적하는 Job의 메모리 고점이다([API 계약](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-jobobject_extended_limit_information)). RSS로 해석하지 않는다. `server_observed_private_bytes`는 별도로 1초마다 읽은 서버 자체의 관측 최댓값이며 순간 고점과 자식 메모리를 놓칠 수 있다. 시간은 `elapsed_to_idle_seconds`(인덱싱 시작부터 유휴가 처음 관측된 시각, 이후 5초 유휴 확인은 빼고)를 쓴다. `elapsed_to_observed_idle_seconds`는 확인 꼬리까지 포함하며, 2026-12-26 이전 run에는 이 값만 있고 꼬리가 10~15초였다.

판정 기준을 바꾸기 전후로 `data/eval/<RunId>/report.txt`를 비교한다. 매칭만 바꾼 경우에도 인덱싱을 다시 돌린 DB에서 `cargo run -p dupesift-membench --release --bin eval_precision -- data/eval/<RunId>/dupesift.db data/eval/corpus/manifest.tsv`로 다시 채점한다. 기존 DB 사본 전체 재매칭 및 단계별(Exact/Near/Whole/Partial/Ranking) 시간 측정은 `cargo run -p dupesift-membench --release --bin stage1_rematch -- <db_path>`로 수행한다. 처음 검사 처리량 격자 측정은 `powershell -File scripts/measure_g1_grid.ps1`로 수행한다. near 판정 규칙을 바꿀 때는 `cargo run -p dupesift-membench --release --bin near_verify_probe -- data/eval/<RunId>/dupesift.db data/eval/corpus/manifest.tsv`로 near 후보 쌍마다 정답 관계와 장면 일치율을 먼저 본다. 부분 클립 처음 검사와 증분 결과의 동등성은 평가 DB 사본에서 `cargo run -p dupesift-membench --release --bin partial_replay_check -- <db_path>`(`PROBE_REPLAY_ORDER=rev`로 역순)로 확인한다.

### 실데이터셋(VCSL·FIVR) 정확도 평가

VCSL 또는 FIVR-200K 실영상 데이터셋의 정답(`ground_truth.json`)과 제품 DB(`dupesift.db`)의 판정 결과를 `eval_real` 바이너리로 채점한다.

```powershell
# 1. 단일 실행 평가 (텍스트 요약)
./scripts/dev-env.ps1 eval -ArtifactId review-001 -Corpus vcsl -RunId vcsl-001

# 2. 별도 승인된 기존 stopped owned copy의 진단/C3 채점: 검증된 scorer만 사용
. ./scripts/dev-env-common.ps1
$context = Get-DevContext -Workspace (Get-Location).Path
$artifact = Resolve-DevArtifact $context.ArtifactRoot review-001
$gt = (Get-DevCorpus $context vcsl).manifest
# <owned_db_copy>는 Copy-DevScoringDatabase로 보존된 DB/WAL 사본이어야 한다.
# 이 하위 직접 호출도 별도 저우선순위·Job 실행기를 사용한다. 일반 평가는 위 eval entry를 쓴다.

# eval_real args: <owned_db_copy> $gt --json --out-json <out.json> [--rescue <rescue.json>]
# executable: Join-Path $artifact.Directory eval_real.exe

# 4. 제품 C1/C2 실행 비교 스크립트 실행
# eval_real은 DUPESIFT_EVAL_REAL(검증된 동결 artifact의 eval_real.exe)로 지정한다. 없으면 target/의 파일을 찾고, 그것도 없으면 cargo로 빌드한다.
$env:DUPESIFT_EVAL_REAL = '<artifact 디렉터리>\eval_real.exe'
python scripts/real_datasets/run_comparison.py --dataset-dir <dataset_dir> --dataset <vcsl|fivr> --c1-run <c1_run_dir> --c2-run <c2_run_dir> --out-json <out.json>
```

정답 라벨·채점 경계 회귀 테스트(`scripts/real_datasets/requirements.txt`만 필요, eval_real은 위와 같이 지정):

```powershell
cd scripts/real_datasets; python -m unittest test_ground_truth
```

## 버전·패키징·릴리스

```powershell
powershell -NoProfile -File scripts/set-version.ps1 -Version <x.y.z>
# clean source를 검증된 소스 commit으로 만들고 승인된 build 창에서 실행:
./scripts/release/make-release.ps1 -Version <x.y.z> -Source main
```

- 릴리스 산출물은 플랫폼별 아카이브(`dupesift-server`, `dupesift` CLI, FFmpeg, ONNX Runtime, `models/`)와 `SHA256SUMS`다. `make-release.ps1`은 댓글 제거·경로 정리까지 끝낸 실제 릴리스 트리에서 UI check/build, workspace release build, workspace test, 고지 검증을 항상 실행한 뒤에만 릴리스 commit과 tag를 만든다. Windows·Linux 패키징과 스모크 테스트 조건은 `.github/workflows/release.yml`이 정본이다.
- 컨테이너 이미지는 `deploy/docker/Dockerfile`과 `.github/workflows/docker-publish.yml`에서 확인한다.
- Intel VAAPI 패키지 목록(`deploy/docker/vaapi-packages.list`)·PPA 우선순위, 드라이버 검증·제품 이미지 직접 빌드 명령, 실기기 `vainfo`·디코딩과 이미지 digest 복구 절차는 [배포 안내](UNRAID_DEPLOYMENT.md#4-intel-quicksync--gpu-가속-확인)가 정본이다.
- 폴더 선택은 웹 폴더 선택기(서버의 `list_directories`)만 쓴다. Linux 빌드에 GTK 개발 패키지가 필요 없다.
- 배포 빌드에는 `/playground`가 들어가지 않는다(개발 서버에서만 열림). 디자인 토큰 확인 `npm run verify:visual`은 `npm run dev`를 띄운 뒤 실행한다. 앱 안의 가짜 데이터 모드는 없다: 화면을 데이터와 함께 보려면 `dupesift-server`를 합성 코퍼스로 띄우고, e2e는 `app/e2e/rpc-mock.ts`(RPC 응답 목업)를 쓴다.
- 제3자 고지는 `Set-Location app; npm run verify:notices`로 검증한다. `app/package-lock.json`이나 FFmpeg MANIFEST가 바뀌면 `python scripts/gen-third-party-notices.py`로 다시 만든다. 생성 파일의 해시만 손으로 고치지 않는다.
- 서명 키와 비밀번호는 사용자 환경 변수나 CI secret으로만 제공하고 저장소·명령 로그에 값을 쓰지 않는다.

## 저장소 운영

- **dependabot PR의 제3자 고지**: dependabot은 lockfile만 바꾸므로 `.github/workflows/dependabot-notices.yml`이 PR 브랜치에서 `cargo bundle-licenses`·`license-checker`·`scripts/gen-third-party-notices.py`로 고지를 다시 만들어 커밋하고 CI를 다시 실행한다(첫 CI의 `verify:notices` 실패는 정상). 이 커밋이 붙은 PR은 dependabot이 더는 rebase하지 않으므로, 충돌하면 아래처럼 `main` 위에 다시 적용한다. 여러 PR을 한 브랜치로 묶을 때는 고지를 손으로 다시 만든다.
  - PR보다 `main`이 앞서 lockfile이 충돌하면 PR을 병합하지 말고 같은 버전을 `cargo update -p <crate> --precise <ver>`·`npm install <pkg>@<ver>`로 `main` 위에 다시 적용한다(캐럿 범위로 `npm install`만 하면 PR보다 새 버전이 들어온다). 반영한 PR은 커밋 링크와 함께 닫는다.
  - `@types/node`는 `app/package.json` `engines.node`의 메이저(현재 24)에 맞춘다. 더 높은 메이저 PR은 닫는다.
  - Playwright를 올리면 맞는 브라우저 빌드가 필요하다. `dev-env.ps1 test`가 e2e 전에 설치한다.
- **dependabot PR 정리 자동화(예약 작업)**: dependabot은 매월 1일 04:00~05:00(Asia/Seoul)에 PR을 올린다. 클라우드 예약 작업(`/schedule`)으로 같은 날 06:30에 정리한다.
  - 선행 조건: Claude 계정에 GitHub를 연결하고(https://claude.ai/connect-github) `Csjin97/dupesift` 접근을 허용한다.
  - 작업: 열린 dependabot PR마다 CI가 모두 통과하고 메이저 버전 업이 아닌 PR만 main에 squash 병합한다. 실패한 PR은 원인 요약 댓글을 남기고 열어 두며, 메이저 버전 업은 "검토 필요" 댓글만 남긴다. 병합 뒤 main CI를 확인하고 결과를 요약한다.
  - 하지 않는 것: 강제 푸시, 릴리스 게시, dependabot 브랜치 외 브랜치 삭제.
  - 만든 뒤 한 번 즉시 실행해 클라우드 환경에서 병합·댓글 권한이 되는지 확인한다. 안 되면 결과 보고만 하도록 바꾼다.
