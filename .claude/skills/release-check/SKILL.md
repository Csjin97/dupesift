---
name: release-check
description: Windows·Linux 배포 산출물과 FFmpeg·ONNX 런타임 및 제3자 고지를 검토한다.
---

1. scripts/release/make-release.ps1과 해당 workflow에서 버전·태그·대상 플랫폼·압축 파일 구성을 추적한다.
2. test-stages로 t0-release-verify, t0-notices를 순서대로 확인한다. FFmpeg LGPL 고지와 번들 해시, 모델·ONNX Runtime manifest와 플랫폼별 실제 파일을 각각 대조한다.
3. 기존 산출물이 없으면 검증 스크립트 테스트 범위만 보고한다. 실제 릴리스 생성·태그·업로드를 검증과 구분한다.
