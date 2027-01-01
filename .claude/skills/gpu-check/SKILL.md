---
name: gpu-check
description: Windows DirectML·CPU 추론과 FFmpeg 하드웨어 디코드를 분리해 GPU 가속을 검증할 때 쓴다.
---

1. machine-check 결과와 vendor/onnxruntime/MANIFEST.toml, vendor/ffmpeg/MANIFEST.toml을 확인한다. 작업이 겹치면 기다린다.
2. 디코드는 docs/commands.md의 수동 T9 조건을 갖추고 t9-parser-hwaccel, t9-daemon-gpu를 순차 실행한다. SKIP은 통과 수에 넣지 않는다.
3. 추론은 crates/dupesift-daemon/src/precise/gpu_probe.rs의 제품 점검 결과와 선택된 공급자·CPU 대체 여부를 확인한다. 디코드 성공과 따로 보고한다.
4. 동일 artifact와 실제 평가 코퍼스로 dev-env.ps1 eval의 기본 실행과 -GpuInference 실행을 서로 다른 RunId로 교대한다. docs/performance-maintenance.md의 측정 조건과 docs/plan.md의 채택 기준을 적용한다. 모델 단독 측정은 별도 표기한다.
5. FP·recall·시간·메모리, 점검 실패·타임아웃·취소 시 복구 여부를 기록한다. 장비 간 절대 시간으로 개선을 주장하지 않는다.
