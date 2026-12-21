# 문서 안내

현재 사용법·구조와 과거 조사 기록을 구분해 읽는다. 버전·설정 기본값·지원 동작의 정본은 소스와 매니페스트이며, 연구 문서의 작성 당시 수치를 현재 제품 보장으로 해석하지 않는다.

| 목적 | 문서 |
| --- | --- |
| 설치·실행 | [프로젝트 README](../README.md), [Unraid 배포](UNRAID_DEPLOYMENT.md) |
| 개발·검증 명령 | [commands.md](commands.md), [UI 개발](../app/README.md) |
| 구조·제품 경로 | [ARCHITECTURE.md](../ARCHITECTURE.md), [walkthrough.md](walkthrough.md) |
| 보존할 계약·관례 | [invariants.md](invariants.md), [conventions.md](conventions.md), [디자인](../DESIGN.md) |
| 남은 작업 | [plan.md](plan.md)(프로젝트 계획), [tech-debt.md](tech-debt.md), 버린 시도 [rejected-attempts.md](rejected-attempts.md) |
| 성능 판단 절차 | [performance-maintenance.md](performance-maintenance.md) |
| 도구 운영 | [harness/README.md](../harness/README.md), 멀티에이전트·Orca [orchestration.md](../harness/orchestration.md) |

`design/`는 설계 의도와 호환성 결정, `research/`는 조사·실험의 조건과 근거,
`test-runs/`는 테스트 실행기(`scripts/test-run.ps1`·`test-report.ps1`)가 만드는 실행 요약만 담는다.
연구·설계에는 미채택안과 과거 구현 설명도 포함되므로 현재 구현 여부는 위 구조 지도와 소스로 확인한다.
과거 수치나 실패 근거를 최신 수치로 덮어쓰지 않는다. 끝난 설계 메모와 일회성 보고서는 지금도 맞는 사실을
ARCHITECTURE·tech-debt·rejected-attempts로 옮긴 뒤 지우며, 원문은 Git 이력으로 확인한다.

## 설계·조사 문서

| 주제 | 문서 |
| --- | --- |
| 정밀 검사(SSCD·Level-1·오디오 경로) | 설계 [precise-scan](design/precise-scan.md), [precise-audio-route](design/precise-audio-route.md) · 채택 평가 [precise-adoption-eval](research/precise-adoption-eval-2026-11.md) · 속도 측정·계획 [precise-speed-plan](research/precise-speed-plan-2026-11.md) · GPU 런타임 [gpu-runtime-options](research/gpu-runtime-options-2026-11.md), Windows ML 충돌 [winml-catalog-lifetime](research/winml-catalog-lifetime.md) · 장비 대기 측정 계획 [learned-default-mixed-decode](superpowers/plans/2026-12-01-learned-default-mixed-decode-measurement.md) |
| 학습 서술자·멀티모달 조사 | [e1-e2-learned-descriptor](research/e1-e2-learned-descriptor-2026-11.md), [multimodal-multilevel-design](research/multimodal-multilevel-design-2026-11.md), [accuracy-survey](research/accuracy-survey-2026-11.md) |
| pHash 경로 기준선·미탐 | [phash-baselines](research/phash-baselines-2026-11.md), [recall-diag](research/recall-diag-2026-11.md), [partial-union-recal](research/partial-union-recal-antigravity.md) |
| 같은 배경 오탐 | 진행 중 계획 [same-background-fp](superpowers/plans/2026-11-16-same-background-fp.md) · [fp-decomp](research/fp-decomp-2026-11.md), [near-align](research/near-align-2026-11.md), 오디오·프레임 가중치 [audio-veto-frame-quality](research/audio-veto-frame-quality-2026-11.md) |
| 학생 모델·단일 패스 | 모델 교체 [precise-model-swap-candidates](research/precise-model-swap-candidates-2026-11-23.md), [precise-distill-licensing](research/precise-distill-licensing-2026-11-24.md), [student-swap-eval](research/student-swap-eval-2026-11-28.md) · 단일 패스 [split-noref-probe](research/split-noref-probe-2026-11-25.md), [shared-decode-p1](research/shared-decode-p1-2026-11-25.md), [single-pipeline-alternatives](research/single-pipeline-alternatives-2026-11-30.md) |
| 처음 검사 속도 | 진행 중 계획 [perf-direction](superpowers/plans/2026-12-05-perf-direction.md) · [first-scan-bottleneck](research/first-scan-bottleneck.md), SQLite 진행률 트리거·색인 [sqlite-progress-and-edge-index](research/sqlite-progress-and-edge-index-2026-12-04.md), [scan-performance](research/scan-performance-2026-11-21.md), 디코드 [decode-alternatives](research/decode-alternatives-2026-11-23.md), [decode-breakdown](research/decode-breakdown-2026-11-24.md) |
| 시작·유지보수, IPC 기록 | [startup-maintenance](design/startup-maintenance.md)(미구현), [missing-hold](design/missing-hold.md)(구현됨), [ipc-v55](design/ipc-v55.md)(로그 레벨·시각별 썸네일 계약), [ipc-v42](design/ipc-v42.md)(과거 기록) |

문서 역할 구분은 [Diátaxis의 공식 지침](https://diataxis.fr/start-here/)을 참고한다.
사용 절차·참조·설명을 목적에 맞게 연결하고, 같은 설정값이나 명령을 여러 곳에 복제하지 않는다.
생성된 `.agents/skills`·`.claude/skills` 문서는 직접 수정하지 않고
`harness/skills` 원본과 동기화 도구를 사용한다.
