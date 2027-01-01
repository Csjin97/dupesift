---
name: distill-check
description: 학습 PC의 CUDA·데이터·교사 캐시·학생 모델 실험 준비 상태 및 채택 근거를 검토한다.
---

1. docs/plan.md의 현재 목표와 docs/superpowers/plans/2026-12-27-training-pc-handoff.md의 독립 검증 제외 기준을 먼저 확인한다. 보류 중인 본학습을 준비 점검으로 시작하지 않는다.
2. scripts/distill/README.md와 run_training_pc.ps1의 인자·기본 경로를 현지 환경과 대조한다. 지정된 Python 환경에서 torch.cuda.is_available(), ONNX Runtime 공급자와 여유 공간을 확인한다. CUDA 미지원과 미설치를 구분한다.
3. 데이터 manifest·누출 필터·교사 캐시와 모델 SHA를 확인한다. torch·onnx가 준비되면 t0-python-distill을 실행한다.
4. 교사 유사도와 제품 FP·recall을 구분하고 handoff 형식으로 남긴다. 제품 모델 교체는 별도 승인 대상이다.
