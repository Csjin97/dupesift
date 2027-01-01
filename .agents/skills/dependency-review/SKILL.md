---
name: dependency-review
description: Cargo.lock·npm lockfile·배포 의존성 변경의 보안, 출처, 라이선스와 호환성을 검토한다.
---

1. 변경된 직접·전이 의존성과 출처·버전·기능을 대조한다. CI의 cargo audit와 npm audit 결과를 확인한다.
2. cargo-deny와 검토된 정책 파일이 있으면 cargo deny check licenses bans sources를 실행한다. 새 라이선스 허용이나 예외를 자동 추가하지 않는다.
3. docs/commands.md의 제3자 고지 생성 규약과 t0-notices를 확인한다. 번들 FFmpeg는 별도로 검토한다. staging 비밀 검사는 Gitleaks가 있으면 gitleaks git --staged --redact로 실행하고 원문을 출력하지 않는다.
