# 학습 PC 전달: 독립 검증 세트 제외 기준 (2026-12-27)

[학생 모델 재검토](2026-12-27-student-rethink.md)의 1단계(독립 검증 세트) 준비 자료다. 영상은 들어 있지 않다.

## 파일

- [`2026-12-27-student-rethink.md`](2026-12-27-student-rethink.md): 진단 문서. 결론: 새 학습 보류, 독립 검증 세트부터 만든다.
- [`2026-12-27-student-metric.md`](2026-12-27-student-metric.md), `scripts/distill/student_metric.py`: 이전 지표 문서와 스크립트. 지시문은 rethink 문서가 대체한다.
- [`2026-12-27-eval-sources.tsv`](2026-12-27-eval-sources.tsv): 개발 PC 평가 코퍼스 10개의 출처 식별 목록(코퍼스, 플랫폼 또는 종류, 출처 ID). 고유 출처 126개.

## 제외 기준 (원본·채널·시리즈)

독립 검증 후보가 아래 어느 것과 겹치면 제외한다.

| 묶음 | 해당 출처 | 사용 코퍼스 |
|---|---|---|
| The Green Interview 시리즈 | `*_The_Green_Interview` 4명과 같은 이름의 짧은 별칭(Alanna_Mitchell, Brian_Brett) | hard, hard_neg_talk |
| Internet Hall of Fame 2014 시리즈 | Chester_Soong, Dennis_Jennings, John_Cioffi, Mahabir_Pun, Paul_Vixie, Susan_Estrada | hard, hard_neg_talk |
| Blender 공개 영화 | BigBuckBunny, caminandes_gran_dillama, ED_1024(Elephants Dream), tears_of_steel | normal, hard, series 등 |
| 생성 합성 원본 | s1~s5(개발 PC에서 렌더링한 합성 장면) | series, series2 |
| VCSL | bilibili·youtube ID 46개 | vcsl |
| FIVR | youtube ID 55개 | fivr |

- 인터뷰 두 시리즈는 같은 채널의 다른 인물도 제외한다(고정 배경 오탐이 이 유형에서 났다).
- VCSL·FIVR은 같은 업로더 채널과 같은 사건·주제 묶음까지 제외한다. 채널명은 목록에 없으므로 학습 PC에서 ID로 조회해 채널 단위로 넓힌다.

## 학습 대상 모델

비교 대상은 제품 `student_medium256_ep30_v1`과 기존 학생 3개다.

| 이름 | 브랜치 | ONNX SHA-256 |
|---|---|---|
| Small 224 | `origin/full-small-224-20261225` 58c3434 | 학습 PC 기록 확인 |
| Medium 224 EMA | `origin/medium-224-cos-ema` a806db5 | 53295F28… |
| Medium 256 EMA | `origin/medium-256-cos-ema` 8826c24 | B9E8668F…D1D8 |
