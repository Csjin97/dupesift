# pHash 경로 기준선과 후보 측정 (2026-11-16 ~ 11-17)

기본(pHash) 매칭 경로의 공식 기준선과 그 위에서 잰 후보들의 요약이다. 원래 `docs/test-runs/`의 수기 보고서 7개(2026-11-16 baseline·item1-fixes·static-weight-eval, 2026-11-17 baseline-v2·partial-crop-view-eval·letterbox-format2-eval·stage12-check)였고, 여기에는 이후 결정과 비교에 쓰이는 수치만 남긴다. 표·쌍 목록 전문은 git 이력에 있다. 정밀 검사 채택 게이트의 기준선(A, 기본 thorough)은 [precise-adoption-eval](precise-adoption-eval-2026-11.md) 9절이 최신이다.

공통 조건: Windows 11, AMD Ryzen 12 논리 코어, BelowNormal, 단일 순차 실행, `scripts/eval-index.ps1`·`eval-real-index.ps1`로 제품 서버를 새 DB에 인덱싱한 뒤 `eval_precision`·`eval_real`로 채점. 합성 코퍼스 시드 `0x0E7A_1C0B`, 127개 파일(정탐 원본 5개: BigBuckBunny, ED_1024, caminandes, tears_of_steel, Paul_Vixie, 음성 전용 대담 원본 9개), 5-fold(원본별), dev/holdout 분할. VCDB는 외부 홀드아웃으로 기준선에서 한 번만 잰다.

## 1. 기준선 변화

| 항목 | v1 (2026-11-16, `agy/baseline`) | v2 (2026-11-17, `8db8711`) | format 2 (`27ab989`, 채택) |
| --- | --- | --- | --- |
| 바뀐 점 | 오디오 보존 typed 코퍼스, `_pos`/`_neg` 분리, 대담 원본을 정탐 목록에서 제외 | 부분 크롭 동종 뷰(`e9f8cf4`, partial `v9;sameview=1`) + 합성 레터박스를 scale+pad(`letterbox_pos`)로 | 테두리 열 평균에서 이미 찾은 가로 바 제외, `FORMAT_VERSION` 2 |
| 합성 Dup | 676/689 (98.1%) | 689/689 | 689/689 |
| 합성 Clip | 173/180 (96.1%) | 175/180 (97.2%) | 176/180 (97.8%) |
| 레터박스 | `bars_pos` 81/95(lbox60 마스킹, ToS 13쌍 누락) | `letterbox_pos` 90/95 | 91/95 |
| 합성 FP | 27 (Near 13, Partial 14) | 27 | 27 |
| └ same_background_neg | 23/243 (9.5%) | 23/243 | 23/243 |
| └ series_intro_neg | 3/35 (8.6%) | 3/35 | 3/35 |
| └ black_screen_neg | 0/81 | 0/81 | 0/81 |
| └ partial_clip_pos 안 FP | 1 | 1 | 1 |
| Dev / Holdout (Dup·Clip) | Dup 100%·96.8%, Clip 94.7%·97.1%, FP 12·15 | Dup 100%·100%, Clip 100%·95.2% | Clip 100%·96.2% |
| 최악 폴드 | Fold 3 (Dup 90.6%, Clip 91.2%) | Fold 2 FP 12 (Clip 단독은 Fold 4 Paul_Vixie 88.2%) | Fold 2 FP 12, Clip 100% (Fold 4 88.2% 유지) |
| VCSL (151 pos, 315 neg) | 126/151 (83.4%), FP 0 | 129/151 (85.4%), FP 0 | 129/151, FP 0 |
| FIVR ND / DS (12 neg) | 6/7, 5/34, FP 0 | 6/7, 5/34, FP 0 | 6/7, 5/34, FP 0 |
| VCDB (5,612 pos, 1,134 neg) | 2,087 (37.19%), FP 0, 209.0 s, 피크 396.7 MB | - | - |
| 합성 / VCSL / FIVR 시간 | 20.36 / 35.50 / 25.40 s | 33.24 / 37.35 / 27.31 s | 45.75 / 60.90 / 40.67 s |
| 합성 / VCSL / FIVR DB | - | 776 / 816 / 624 KiB | 924 / 808 / 628 KiB |

- v1 이전 코퍼스는 60초 대담 원본을 `source`로 등록해 partA·partB가 원본과 20초씩 겹쳐 정탐으로 셌다. v1에서 대담 원본을 하드 네거티브 전용으로 돌려 partA↔partB가 겹침 0의 음성 쌍이 됐고, 그 결과가 same_background 23/243이다.
- v1의 lbox60(640×360 위아래 60 px를 덮는 마스킹)은 실제 레터박스가 아니라 크롭+마스킹이라 v2에서 `scale=640:240,pad=640:360:0:60`으로 바꿨다.
- 시간은 실행마다 조건(코퍼스 재생성, 측정 시점)이 달라 열끼리 속도 비교로 쓰지 않는다. format 2 후보의 시간 증가는 같은 표에서 별도 A/B로 확인하지 않았다.
- DB 색인 파라미터(v2): near `bands=7;distance=6;scene_verify=2;crop=1;mirror=1;fp_profile=1`, partial `v9;src=Partial;bands=8;maxd=10;cov=1000;mm=3;ms=3;me=380;miss=12;union=1;crop=1;stride=2;keys=1;mih=4;mirror=2;equal=1;sameview=1;fp_profile=1`, whole `v8:bands=8:...:distance=6:miss=20`. format 2에서는 `fp_profile=2`. 현재 값은 DB `system_metadata`와 matcher 소스에서 확인한다.

## 2. 남은 pHash 미탐 (v2·format 2, `recall_diag`)

- **레터박스 4쌍**(format 2 뒤): 모두 Paul_Vixie 레터박스 60초 ↔ 레터박스 없는 20초 클립. 장면이 7·2~3개뿐이고 종횡비 차이로 최소 장면 거리 14~16이라 1단계(거리 ≤ 10) 후보가 없다(`c10=0`, `lsh=false`). format 2가 고친 ED_1024 1쌍은 어두운 프레임에서 바 행까지 열 평균에 넣어 전체 프레임으로 폴백하던 결함이었다. 남은 4쌍은 정밀 검사가 회수한다(precise-adoption-eval 9절, Clip 180/180).
- **VCSL 22쌍**: News 15/20, Animation 6/28, Music 1/1. **FIVR**: ND 1(`V_QD1cKljf0`↔`kDhqq5io9tU`, 1단계 거리 12), DS 29(1단계 27, 2단계 1, 10초 가드 1). 단계 분해는 [recall-diag](recall-diag-2026-11.md).

## 3. 부분 크롭 동종 뷰 (`codex/partial-crop-view` `e9f8cf4`, 채택)

Full↔Crop85/70 비대칭 관계만 보던 partial 탐색에 Crop85↔Crop85, Crop70↔Crop70을 더했다(서로 다른 배율 혼합은 금지). 기준 `main` `4427c38` 대비: 합성 FP 27 → 27, Clip 173 → 174/180(`bars_pos` +1), VCSL 126 → 129/151(TV 4 → 5/5, News 3 → 5/20), FIVR 그대로, 시간 +1.8~3.5 s. 회수한 뉴스 `ac92d0ea`↔`5f8a7efa`는 기준선에서 하단 자막 때문에 일치 장면 4개로 10초 가드에 걸렸고, Crop85 동종 뷰에서 장면 10개로 통과했다. 같은 묶음의 `ac92d0ea`↔`ef65e0f6`은 설명 시간 19.6% < 38%로, `5f8a7efa`↔`ef65e0f6`은 2단계 후보 우선순위로 남았다.

## 4. 정밀 검사 1·2단계 리팩터링 동일성 (`6ebd333` 대 `141b242`)

Stage 1(`SampleMatcher`, `339240e`)과 Stage 2(whole 후보 계층 `candidate.rs`, `141b242`)가 결과를 바꾸지 않는지 확인했다. 합성 v2·VCSL·FIVR에서 `system_metadata`, `duplicate_groups`(868/132/34), `similarity_edges`(1,417/155/34)가 행·속성 단위로 같았다. `scaled_match_bench`(Baseline v2 합성 지문 DB를 8·32·128·240벌로 복제, 3회 교차) 중앙값:

| 벌 (파일 수) | cold | steady | 하나 추가 | 하나 삭제 | DB+WAL |
| --- | --- | --- | --- | --- | --- |
| 8 (1,016) | 585 → 573 ms | 15 → 15 ms | 55 → 56 ms | 33 → 34 ms | 6.56 MB |
| 32 (4,064) | 2,293 → 2,310 ms | 65 → 59 ms | 194 → 194 ms | 126 → 122 ms | 24.67 MB |
| 128 (16,256) | 11,180 → 11,213 ms | 243 → 250 ms | 787 → 782 ms | 499 → 509 ms | 98.51 MB |
| 240 (30,480) | 24,306 → 24,041 ms | 506 → 508 ms | 1,521 → 1,526 ms | 954 → 951 ms | 184.95 MB |

240벌 whole cold는 3,263 → 3,172 ms(스캔 3,012 → 2,937, 쓰기 67 → 65). 모두 측정 변동 안이다.

## 5. 같은 기준선에서 미채택한 후보

- **정적 런 감쇄**(`codex/static-weight` `bda7630`): w_min 0.10·0.25·0.50 모두 FP 27 그대로, recall·실데이터 그대로. 대담 영상은 정적 런이 1~3장면이라 가중치가 0.5 아래로 내려가지 않는다. 기록은 [rejected-attempts](../rejected-attempts.md).
- **오디오 거부권**(`c326ff0`): [audio-veto-frame-quality](audio-veto-frame-quality-2026-11.md) 9절.

## 6. 코드 준비만 한 변경 (`codex/item1-fixes`, 기반 `15cfb1f`)

장면 수가 같으면 파일 ID가 작은 쪽을 클립으로 정해 메모리·durable cold·재시작·증분 경로가 같은 결과를 내게 했고(partial provenance v7 → v8 `equal=1`), EXACT 동치류가 Possible·비전이 관계를 클러스터 카드와 실데이터 채점기에서 전파한다(Near는 동치류를 만들지 않는다). 테스트 단계만 통과했고 코퍼스 측정은 하지 않았다. 위 v1 기준선의 `v8;...;equal=1`이 이 변경이다.
