---
name: machine-check
description: PC를 바꾸거나 빌드·평가·학습 준비 상태를 물을 때 현재 장비와 사용할 수 있는 자원을 읽기 전용으로 확인한다.
---

1. SessionStart의 CPU·논리 스레드·RAM·GPU와 실행 중 작업을 읽는다. 누락 시 저장소 루트에서 아래 명령을 실행한다.
   `node --input-type=module -e "import {machineSummary} from './harness/hooks/session-start.mjs'; console.log(machineSummary())"`
2. `./scripts/dev-env.ps1 doctor`의 checks를 읽는다. 산출물 인수 시 `-ArtifactId <id>`를 붙인다. exit 2면 필요한 항목별로 status와 action을 요약하고 무관한 준비 작업을 실행하지 않는다.
3. GPU 이름만으로 DirectML·CUDA·디코드 지원을 확정하지 않는다. 제품 가속은 gpu-check, 학습은 distill-check로 검증한다. 미확인 상태와 실패를 구분한다.
4. 수행할 작업별로 가능·준비 필요·미확인과 근거를 보고한다. 개인 경로와 호스트 이름은 인계 기록에서 제외한다.
