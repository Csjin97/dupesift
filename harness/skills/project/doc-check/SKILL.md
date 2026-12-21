---
name: doc-check
description: AI 지도 문서(AGENTS.md, ARCHITECTURE.md, docs/*)의 링크·소스 위치·설명이 현재 저장소와 맞는지 점검하고 보고만 한다. 문서 정리 전이나 큰 변경을 마친 뒤 문서가 낡았는지 확인할 때 쓴다.
disable-model-invocation: true
allowed-tools: Read Grep Glob Bash(git log *) Bash(git ls-files *) Bash(node harness/sync.mjs --check) Bash(powershell -NoProfile -ExecutionPolicy Bypass -File scripts/verify-doc-baseline.ps1)
---

문서를 자동 수정하지 말고 결과만 보고한다.

1. `AGENTS.md`, `CLAUDE.md`, `GEMINI.md`, `DESIGN.md`, `ARCHITECTURE.md`, `harness/README.md`, `harness/orchestration.md`, `docs/invariants.md`, `docs/commands.md`, `docs/conventions.md`, `docs/performance-maintenance.md`, `docs/walkthrough.md`, `docs/plan.md`, `docs/tech-debt.md`를 읽는다.
2. 각 링크·앵커·소스 경로·명령·환경 변수가 실제로 존재하는지 확인하고, 설명한 책임이 실제 매니페스트·진입점과 맞는지 표본 추적한다.
3. `node harness/sync.mjs --check`와 `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/verify-doc-baseline.ps1`로 스킬 생성물 동기화 및 기준선 일치를 함께 확인한다.
4. 버전·상수·줄 번호·완료 이력이 문서에 불필요하게 복제됐는지 찾는다(현재 값의 정본은 코드다).
5. `docs/plan.md`에는 목표·현재 상태·남은 일과 완료 기준만(버린 시도는 `docs/rejected-attempts.md`), `docs/tech-debt.md`에는 실제 미해결 항목만 있는지 확인한다.
6. 정상 항목 수, 끊어진 참조, 구현과 다른 설명, 제거할 중복을 심각도 순으로 보고한다.
