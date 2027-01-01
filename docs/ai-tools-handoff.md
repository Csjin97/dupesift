# 다른 PC의 Codex에 전달할 작업

이 PC의 dupesift 개발 환경을 준비하고 결과를 한국어로 보고해 주세요. 개발 PC에서는 Rust·UI 검증을, 학습 PC에서는 CUDA 환경과 독립 검증 데이터 준비 상태를 우선 확인합니다. 새 본학습과 장시간 벤치마크는 시작하지 마세요.

## 1. 변경분 받기

AGENTS.md와 현재 브랜치, 미커밋 변경 및 다른 작업자를 확인합니다. 새로 인수할 때만 깨끗한 작업 트리에서 아래 명령을 순서대로 실행합니다. 이미 해당 변경이 반영된 경우 동기화 검사만 실행합니다. 실패하면 중단하고 기존 작업과 브랜치를 보존합니다. 별도 패치를 중복 적용하지 마세요.

```powershell
git fetch origin
git switch --track origin/chore/multi-pc-ai-harness
node harness/sync.mjs --check
```

## 2. Windows x64 도구 준비

저장소 루트에서 Node.js와 npm, Windows tar.exe와 curl.exe를 확인합니다. setup은 data/harness-tools 아래의 전용 node_modules와 실행 파일을 관리합니다. 앱 의존성은 건드리지 않습니다.

- 캐시가 있으면 아래 기본 명령을 사용합니다. 새 PC에서 다운로드가 허용된 경우 setup에만 `-Online`을 붙입니다. npm 공식 레지스트리와 GitHub 배포본을 사용합니다.
- 개발 PC에서만 필요에 따라 `-RustAnalyzer -Svelte -Context7`을 추가합니다. Rust 설치에는 `-Online`이 필요하며 해당 공유 Rust 도구 체인을 변경합니다. Svelte와 Context7은 현재 사용자 Codex에 등록되므로 한 PC의 대표 checkout에서 한 번만 등록합니다. 이미 같은 이름이 있으면 덮어쓰지 않습니다.
- 학습 PC는 기본 설치로 시작합니다. 문서 조회가 필요하고 허용된 경우에만 `-Context7`을 추가합니다. 원격 질의에 프로젝트 코드·사용자 경로·토큰·학습 데이터를 넣지 마세요.
- GitHub 플러그인은 계정에서 직접 연결하고 필요한 저장소 접근만 허용합니다. 인증 파일과 개인 설정은 PC끼리 복사하지 마세요.

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/setup-ai-tools.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/check-ai-tools.ps1
. ./data/harness-tools/activate.ps1
```

활성화는 현재 PowerShell 프로세스에만 적용됩니다. 선택 항목의 경고를 기록합니다. 업데이트는 검토된 버전이 바뀐 뒤 `scripts/update-ai-tools.ps1`로 적용합니다. 기본은 오프라인이며 다운로드 승인 시에만 `-Online`을 사용합니다. 등록 후 새 Codex 세션에서 MCP 도구 노출과 인증을 확인합니다.

## 3. 검증하고 인계하기

1. `machine-check`와 `./scripts/dev-env.ps1 doctor`로 장비·자산 상태를 확인합니다. 미커밋 변경이 있으면 source 준비 경고가 예상됩니다.
2. 다른 빌드가 없을 때 `./scripts/dev-env.ps1 test -Stage t0-harness,t0-doc-baseline`을 낮은 우선순위로 실행하고 단계별 verdict를 확인합니다.
3. 개발 PC는 `actionlint`를 실행합니다. GPU 디코드와 추론은 별도로 검증합니다. 학습 PC는 `distill-check`로 CUDA와 독립 검증 데이터 출처를 확인합니다. [학습 인계 기준](superpowers/plans/2026-12-27-training-pc-handoff.md)을 따릅니다.
4. SQLite는 정지된 평가·테스트 DB의 사본만 `test-results/sqlite-review/`에 둡니다. WAL이 있으면 같은 시점의 사본을 이름 그대로 함께 둡니다. `python scripts/sqlite-review.py sample.db`로 스키마를 확인하고 두 번째 인자로 조회 SQL을 전달합니다. 최대 100행을 출력합니다. 실제 사용자 DB는 열지 마세요.
5. `handoff` 형식으로 기준 SHA, 미커밋 여부, 장비, 도구·MCP 상태, 검사 결과, 누락 자산, 다음 작업을 보고합니다. 커밋·push·릴리스는 진행하지 마세요.
