---
name: harness-review
description: AI 훅, 스킬 원본, 생성본, 도구 설정이 실제 실행 절차와 일치하는지 리뷰한다.
---

1. harness/README.md의 소비 위치와 훅 matcher, 입력 필드, 응답 형식을 대조한다. git grep으로 공통 판정 함수 호출자와 테스트를 찾는다.
2. 실제 스킬의 실행문과 조회 전용 대조군을 판정 함수에 문자열로 넣는다. 파괴적 명령과 무거운 작업은 실제로 실행하지 않는다. 시작 명령과 이미 실행 중인 반대 방향을 모두 검사한다.
3. 수정은 harness/skills 아래 원본에만 하고 node harness/sync.mjs로 생성한다. 리뷰만 할 때는 node harness/sync.mjs --check를 쓴다.
4. t0-harness와 문서 변경 시 t0-doc-baseline을 확인한다. 실제 클라이언트 전달을 확인하지 못했으면 단위 테스트 결과와 구분해 보고한다.
