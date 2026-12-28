---
name: golden-check
description: dupesift-fingerprint의 golden bit 결정성 테스트를 실행하고 테스트별 pass/fail을 보고한다. 지문 계산 경로(crates/dupesift-fingerprint)를 고친 직후, 또는 지문 바이트가 바뀌었는지 확인해야 할 때 쓴다.
allowed-tools: Bash(pwsh -NoProfile -File scripts/dev-env.ps1 test -Stage t2-fingerprint) PowerShell(./scripts/dev-env.ps1 test -Stage t2-fingerprint) Bash(git diff *) Read Grep Glob
---

`docs/invariants.md`의 지문 결정성 규칙을 검증한다.

1. 다른 cargo 빌드가 돌고 있지 않은지 확인한 뒤 `pwsh -NoProfile -File scripts/dev-env.ps1 test -Stage t2-fingerprint`를 실행한다(무거운 빌드는 한 번에 하나, 실행기가 낮은 우선순위·스레드 제한을 건다). 이 단계는 `--lib`(`tier1.rs`의 golden·SIMD 테스트)와 `--test format`(golden 바이트)을 포함한다.
2. 단계 로그 `data/dev-env/test-<guid>/<실행 ID>/stages/t2-fingerprint.log`에서 `golden_*`, `simd_*_is_bit_identical_to_scalar_reference` 계열 테스트를 찾아 하나하나 pass/fail을 적는다. "전체 통과"로 뭉뚱그리지 않는다.
3. 실패가 있으면 실패한 테스트와 직전 변경(`git diff --stat`)을 함께 보고한다. golden 기대값을 실패에 맞춰 바꾸지 않는다.
4. 지문 형식이 의도적으로 바뀌는 변경이면 `FORMAT_VERSION`을 올렸는지, 서버의 rebuild 승인 게이트(`fingerprint_profile::requires_rebuild`)로 구버전 라이브러리를 거부·재분석하게 했는지 확인한다(`crates/dupesift-fingerprint/src/format.rs`, `crates/dupesift-daemon/src/fingerprint_profile.rs`). 이때만 golden 값을 갱신하고 그 이유를 커밋 메시지에 쓴다. `FORMAT_VERSION`을 올리면 rebuild 게이트 테스트가 있는 `t2-server`(`bootstrap_tests`)와 `t3-daemon-lib`도 같은 검증에 넣는다. 형식 번호를 하드코딩한 테스트는 7·8 상향 뒤 `t2-server`를 돌리지 않아 한동안 실패한 채 남았다.
