---
name: handoff
description: 개발·학습·장비 검증 PC 사이에 실험이나 빌드 결과를 인계하거나 인수할 때 사용한다.
---

1. 송신 측에서 `git rev-parse HEAD`와 브랜치, 미커밋 변경 유무를 확인한다. 미커밋 결과를 커밋으로 재현 가능하다고 표시하지 않는다.
2. docs/commands.md의 산출물 인계 규약대로 manifest와 전체 파일 해시를 대조한다. 모델·런타임·코퍼스·GT 버전, 옵션, CPU/GPU, 반복 횟수와 FP·recall·시간·자원 수치를 남긴다.
3. 인수 측에서 machine-check와 `./scripts/dev-env.ps1 doctor -ArtifactId <id>`로 출처와 준비 상태를 확인한다. 해시·데이터가 다르면 같은 조건의 비교로 합치지 않는다.
4. 아래 형식으로 대화에서 전달한다. 원본 영상·사용자 DB·개인 경로를 첨부하지 않는다. 공유 테스트 요약은 test-stages 규약을 따른다.

```text
목적 / 기준 SHA / 브랜치 / 미커밋 여부
장비 / artifact ID / manifest SHA256 / 모델과 데이터 식별자
실행 옵션 / 결과 / 미실행·차단 이유
다음 작업 / 채택 기준 / 보류한 작업
```
