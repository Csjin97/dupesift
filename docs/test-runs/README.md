# 테스트 실행 기록

`scripts/test-report.ps1`이 `docs/test-runs/*/summary.json`에서 만든다. 보고서는 최근 실행 3개만 요약·비교한다(디스크 기록은 삭제하지 않으며 이전 기록은 git 이력과 폴더에 보존). 상세 로그는 실행한 PC의 `test-results/<실행 ID>/`에 있다.

## 최근 실행

| 시작 | PC | 커밋 | 통과 | 실패 | 미실행 | 요약 |
| --- | --- | --- | --- | --- | --- | --- |
| 2026-11-10T22:26:49 | CJS | `7c8acc8` | 8 | 0 | 0 | [summary](20261110-222649-CJS-7c8acc8/summary.md) |
| 2026-11-02T09:15:31 | CJS | `ebc4df8` | 8 | 0 | 0 | [summary](20261102-091531-CJS-ebc4df8/summary.md) |
| 2026-10-30T09:46:42 | CJS | `422e3a4` | 2 | 0 | 0 | [summary](20261030-094642-CJS-422e3a4/summary.md) |

## 커밋별 PC 비교

### `7c8acc8`

| 단계 | CJS | 비고 |
| --- | --- | --- |
| t0-fmt | passed |  |
| t1-clippy | passed |  |
| t1-db | passed |  |
| t2-matcher | passed |  |
| t2-membench | passed |  |
| t3-daemon-lib | passed |  |
| t3-daemon-indexing | passed |  |
| t3-daemon-it | passed |  |

### `ebc4df8`

| 단계 | CJS | 비고 |
| --- | --- | --- |
| t0-fmt | passed |  |
| t1-clippy | passed |  |
| t1-ipc | passed |  |
| t2-server | passed |  |
| t3-daemon-lib | passed |  |
| t3-daemon-it | passed |  |
| t8-ui-check | passed |  |
| t8-ui-unit | passed |  |

### `422e3a4`

| 단계 | CJS | 비고 |
| --- | --- | --- |
| t3-daemon-indexing | passed |  |
| t3-daemon-it | passed |  |
