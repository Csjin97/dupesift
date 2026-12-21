---
name: eval-corpus
description: 합성 코퍼스를 실제 dupesift-server 경로로 인덱싱해 유형별 정밀도·recall·오탐·놓친 Dup, 매칭 시간, DB 크기를 측정하고 이전 결과와 비교한다. 매칭·표본·지문·DB 구조 변경을 채택하기 전후, 또는 "평가 돌려줘", "재현율 비교" 요청에 쓴다.
argument-hint: "[비교 라벨, 예: dbA]"
allowed-tools: Bash(python *) Bash(powershell *) Bash(pwsh *) Read
---

전체 과정은 15~20분(코퍼스 재생성 포함 시 1시간 이상) 걸린다. 무거운 빌드는 한 번에 하나만 돌린다. 긴 작업 실행 방식은 도구에 따라 다르다: 완료 알림을 받는 에이전트(Claude Code)는 백그라운드로 실행하고 알림을 기다릴 수 있지만, 완료 알림을 받지 못하는 에이전트(Antigravity)는 백그라운드로 띄운 채 턴을 끝내면 멈추므로 포그라운드로 기다린다. Orca 워커라면 `scripts/run-notify.ps1 -Run <run_id> -Label <이름> -Script <스크립트> [인자]`로 끝날 때 코디네이터에 알린다(단독 세션에는 알릴 대상이 없어 쓰지 않는다, `harness/orchestration.md` "Orca 오케스트레이션·브라우저·세션 검색" 참고).

## 1. 준비

- 공통 진입점(`docs/commands.md` "공통 환경 진입점")으로 서버와 채점기를 같은 소스에서 새 artifact ID로 빌드한다(작업 트리는 커밋된 상태여야 한다, 다른 cargo가 돌고 있으면 기다린다): `./scripts/dev-env.ps1 build -ArtifactId <id> -Targets all`. 채점기만 낡으면 오래된 기준으로 채점되므로 서버와 함께 빌드한다. 전후 비교는 변경 전·후 커밋에서 각각 다른 ID로 빌드하고, 같은 채점기를 쓰려면 `-ScorerArtifactId <id>`를 붙인다.
- 코퍼스 이름(`normal` 등)과 경로는 local map(`dupesift-dev-env.json`)의 `corpora`에 있다. 준비 상태는 `./scripts/dev-env.ps1 doctor`와 `./scripts/dev-env.ps1 prepare -For eval -ArtifactId <id> -Corpus normal`로 확인한다.
- `crates/dupesift-membench/src/bin/eval_corpus.rs`의 사례를 바꿨을 때만 코퍼스를 다시 만든다(별도 승인 작업, `docs/commands.md` "합성 코퍼스 정확도 평가"). 모든 파일을 다시 렌더링하므로 오래 걸리고 libx264가 있는 생성용 FFmpeg가 필요하다. 세션이 끊기면 `manifest.tsv`가 없어지므로 독립 프로세스로 띄우고 로그를 파일로 남긴다.

## 2. 실행

```powershell
./scripts/dev-env.ps1 eval -ArtifactId <id> -Corpus normal -RunId <새 run ID>   # data/eval/<RunId>/ 에 DB·report.txt·server.out.log
python scripts/eval_summary.py --run data/eval/<RunId>
```

`eval-index.ps1`을 인자 없이 직접 부르지 않는다(암묵 바이너리 경로가 없어 바로 실패한다). run ID는 새 이름이어야 하며 기존 run을 덮어쓰지 않는다. 비교 기준은 이전 run 폴더의 `report.txt`를 그대로 쓴다(`$ARGUMENTS`를 run ID에 넣어 구분한다).

`report.txt`는 UTF-8이다. 콘솔 기본 인코딩에 기대지 말고 요약 스크립트나 `Get-Content -Encoding UTF8`로 읽는다. 스크립트는 보고서 본문, `server.out.log`의 매칭 단계 시간 합(whole·partial), DB 크기와 posting 행 수를 출력한다. 표별 크기가 필요하면 `--tables`를 붙인다(DB 사본에서 표를 하나씩 지우고 VACUUM해 줄어든 크기를 잰다).

## 3. 판단

- 비교는 같은 코퍼스·같은 조건에서 한다. 이전 값은 이전 run 폴더(`data/eval/<RunId>/report.txt`)와 커밋 메시지에서 찾는다.
- 채택은 우선순위 순서로 판단한다: 오탐 → 정확도(recall) → 속도 → 성능 비용(AGENTS.md "채택은 측정으로"). 앞 순위가 나빠지면 뒤 순위가 좋아져도 채택하지 않는다. 새 오탐은 쌍별로 원인을 본다(정답 기준이 애매한 경우와 실제 오탐을 구분).
- 결과 수치는 커밋 메시지에, 버린 시도는 이유와 수치를 `docs/rejected-attempts.md`에 남긴다.

## 보조 도구 (서버 재인덱싱 없이 같은 DB로 다시 계산)

- near 후보의 장면 일치율: `... --bin near_verify_probe -- <db> <manifest>`
- 다시 채점만: `... --bin eval_precision -- <db> <manifest>` (DB를 최신 스키마로 올리므로 원본 대신 사본에 쓴다)
