---
name: test-stages
description: 저장소 테스트 실행기(scripts/dev-env.ps1 test → scripts/test-run.ps1)로 테스트 단계를 낮은 우선순위로 하나씩 돌리고, 결과 파일(summary.json·단계 로그)에서 실패를 찾아 보고한다. 커밋·푸시 전 검증, 여러 crate에 걸친 변경 확인, "전체 테스트 돌려줘" 요청에 쓴다.
argument-hint: "[단계 id나 tier를 쉼표로, 예: T1,T2 또는 t1-db,t3-daemon-lib]"
allowed-tools: Bash(powershell *) PowerShell Read Grep
---

단계 정의는 `scripts/test-stages.json`, 실행기 설명은 `docs/commands.md`의 "공통 환경 진입점"·"테스트 실행기"에 있다. AGENTS.md "검증"대로 `scripts/dev-env.ps1 test -Stage`로 변경과 가장 가까운 단계부터 돌린다. dev-env는 `-Stage` 없는 전체 실행을 거부한다.

## 실행

수십 분 걸리므로 세션이 끊겨도 계속 돌도록 독립 프로세스로 띄우고, 프로세스가 끝나기를 기다린다.

```powershell
New-Item -ItemType Directory -Force test-results | Out-Null
$p = Start-Process -FilePath powershell -WorkingDirectory (git rev-parse --show-toplevel) -WindowStyle Hidden -PassThru `
  -RedirectStandardOutput test-results/test-run.out -RedirectStandardError test-results/test-run.err `
  -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-Command','& ./scripts/dev-env.ps1 test -Stage <단계 id 쉼표 목록>'
$p.PriorityClass = 'BelowNormal'
```

- 단계 목록은 `-File`로 넘기면 배열로 전달되지 않는다. 위처럼 `-Command`로 넘긴다.
- 실행기가 거는 우선순위·스레드·환경 변수는 `docs/commands.md`의 "테스트 실행기"가 정본이다. 다른 cargo 빌드와 겹치지 않게 한다.
- 예외: 다른 PC와 공유할 기록(`docs/test-runs/`)이 필요할 때만 `scripts/test-run.ps1`을 직접 부른다(`docs/commands.md` "테스트 실행기"). 이때 결과는 `test-results/<실행 ID>/`에 남고 요약(`summary.*`, `run.json`)이 `docs/test-runs/<실행 ID>/`로 복사되며 `docs/test-runs/README.md` 비교표가 갱신된다. 커밋에 함께 넣는다.

## 결과 읽기

- dev-env 실행 폴더: `data/dev-env/test-<guid>/<실행 ID>/`(게시하지 않음). `summary.json`의 `stages[]`에 단계별 `verdict`·passed·failed·ignored가 있고, `exitCode`는 `stages/<단계 id>.json`에 있다.
- **병합·완료 전 확인**: 각 단계의 `verdict`가 `"passed"`인지 반드시 확인한다(`failed`·`failed-empty`·`failed-timeout`·`failed-build` 등 `failed-*`는 모두 실패). 어느 한 단계라도 실패하면 실행기는 0이 아닌 종료 코드로 끝나야 하며, 실패한 단계가 있는 상태에서 성공으로 보고하거나 병합해서는 안 된다.
- 실패 원인은 `stages/<단계 id>.log`에서 `FAILED`와 `panicked at` 주변을 본다.

## 알려진 함정

- 기본 분석 경로나 표본 방식이 바뀌면 `scripts/test-stages.json`과 해당 테스트의 실행 조건을 확인해 기본 경로와 유지 중인 대체 경로를 각각 검증한다. 문서·주석에 남은 과거 단계 이름이나 환경 변수(예: 지금은 없는 `t3-*-native`)를 그대로 쓰지 않는다.
- FFmpeg가 필요한 테스트는 `PATH`의 ffmpeg가 아니라 번들(`vendor/ffmpeg`)이나 `DUPESIFT_FFMPEG_DIR`로 찾는다. 테스트에 `FfmpegBinaries::new("ffmpeg", ...)`을 새로 쓰지 않는다.
- 실패한 단계만 다시 돌려 확인하고, 나머지 단계 결과와 함께 보고한다.
