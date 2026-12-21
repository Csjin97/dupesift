# 같은 배경·같은 인물 오탐 — 작업 계획

목표: `docs/plan.md` 2번. 같은 장소·고정 구도·같은 인물의 다른 영상이 near·whole·partial에서 묶이는 오탐을 없애고 기존 recall을 지킨다. 채택 순서는 오탐 → recall → 속도 → 자원.

근거: Claude 검토와 Antigravity 리뷰(2026-11-16, main `b753135`). 이 계획이 이전 코퍼스 명세(`docs/research/same-background-fp-corpus.md`, 2026-11-19 삭제, git 이력)의 manifest 형식(6열·`ground_truth.json`)과 `VIDCULL_FFMPEG_DIR`을 대체한다.

## 전제(릴리스 뒤 규칙)

- DB 변경은 새 마이그레이션 버전과 승격 테스트, 지문 계산 변경은 `FORMAT_VERSION` 상향과 `fingerprint_profile::requires_rebuild` 게이트(현재 번호는 소스에서 확인).
- 지문·스키마가 그대로인 매칭 규칙 변경도 파생 색인 버전을 올린다: near `NEAR_SCENE_VERIFY_VERSION`·`NEAR_CROP_VERSION`(`near.rs`), whole `WHOLE_INDEX_ALGORITHM_VERSION`, partial `partial/durable.rs` `params_fingerprint`의 버전 문자열(`partial_index_params_fp`).

## 단계

1. **오탐 코퍼스 생성** (`eval_corpus` 확장 또는 `--hard-neg` 모드, 원본은 `scripts/fetch-eval-sources.ps1`에 SHA-256 고정)
   - 원본: 고정 구도 대담·강의(Blender Studio·Conference CC-BY 4.0, Wikimedia·Pexels CC0/CC-BY) 10편, 그중 같은 스튜디오 다른 회차 2쌍 이상. 기존 Blender 영화 4편은 검은 화면·페이드·로고·정적 타이틀 합성용.
   - 음성 쌍: 같은 세션 겹치지 않는 구간 A↔B 10, 같은 채널 다른 회차 6, partial 수준(A의 30초 클립 ↔ B·다른 회차) 20, 검은 화면·페이드·공통 로고·정적 슬라이드 파일 18개(서로 모두 None).
   - 양성 대조군: Dup 15(재인코딩·크롭·색보정), Clip 15(45·60초).
   - 정답: 현행 3열 `manifest.tsv`(`<file>\t<hard|->\t<source:start-end,...>`, `eval.rs:219`). 채움·로고·페이드는 segment에서 빼서 관계가 자동 계산되게 한다.
   - 확인: `eval_precision`이 manifest를 읽고, 양성 대조군이 현재 형식에서 검출된다.
2. **현재 형식으로 원인 분해**
   - 오탐 코퍼스 단독과 normal(140)+hard(100) filler 혼합 두 조건으로 인덱싱·채점한다.
   - `near_verify_probe` 확장: 장면 순서 일치율, 연속 정적 장면 비율(phash 반복 런), `edge_hash`·`center_crop_phash` 거리, crop 후보 edge.
   - 오탐 쌍마다 통과 단계(near·whole·partial)와 matched_scenes, clip_dense_ms, 최대 missed 간격, 키 빈도(df)를 파일 ID로 집계한다(경로 없음).
   - 확인: 오탐마다 원인 단계와 지표가 표로 남는다.
3. **가설 시험** (2단계 결과로 순서를 정한다)
   - 가설 A, 시간 정렬: near가 순서·시차를 보지 않는 점(`near.rs:709-750`)과 whole·partial의 넓은 missed 허용(whole 20·partial 12)을 보완한다. 단순 축소는 VCSL 편집본·클립 recall을 깎으므로, 정적 장면 기여만 줄이고 동적 장면의 간격 허용은 유지한다.
   - 가설 B, 흔한·정적 장면 가중: 파일 안 연속 정적 런 감쇄와 파일 간 IDF를 2단계 투표·설명력에 적용한다(1단계 LSH 후보 선별 아님). 하한 w_min을 둬 사본이 많은 원본의 클립을 지킨다(`many_copies_of_a_source_keep_its_clip_as_a_candidate`).
   - 가설 C, 보조 해시: 파일당 하나라 partial 위치 검증에는 못 쓴다. near·whole에서 분리력이 실제로 있는지 2단계 수치로 먼저 확인한다.
   - 채택 게이트: 오탐 코퍼스 오탐 0, normal·hard Dup/Clip recall 하락 0, VCSL·FIVR 오탐 증가 0, 그다음 매칭 시간·DB 크기. 같은 조건 전후 비교, 수치는 커밋 메시지에, 미채택은 rejected-attempts에.
4. **실제 라벨 교차 확인** (사용자 라벨이 생기면)
   - 운영 DB 사본에서 `review_decisions`(not_duplicate·keep_both)가 붙은 쌍이 아직 어느 등급으로 묶이는지 채점하고, 합성 코퍼스가 같은 현상을 재현하는지 비교한다.
5. **정리**: 채택분 병합 시 이 파일과 `docs/plan.md` 2번을 함께 지우고, 같은 배경 명세를 지우거나 결과로 갱신한다. 볼트에 결론을 기록한다.

## 열린 결정

- 원본 영상 내려받기 허용 여부(CC0·CC-BY).
- 실제 오탐 쌍 라벨 제공 시점.
