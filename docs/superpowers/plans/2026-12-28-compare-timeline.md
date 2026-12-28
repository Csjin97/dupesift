# 비교 화면 시간축 근거·구간 타임라인·동기 재생 구현 계획

- 작성일: 2026-12-28
- 기준 커밋: `f405ff27` (`main`), 브랜치: `agy/compare-timeline`
- 상태: **Phase 1 승인·구현 진행 중 / Phase 2 보류(미승인 — 별도 보안 설계 필요)**
- 승인 결과:
  1. **Phase 1 승인**: IPC 프로토콜 확장 (`PROTOCOL_VERSION` 73 → 74, `ComparisonFramePair`에 `segments`·`summary`·`differing_scenes` 추가), A/B 이중 시간축 타임라인(시작·종료·길이·커버리지 %·비일치 구간), 구간 점프 버튼, 5종 근거 요약 패널, 고정 배경 주의 시 서로 다른 장면 우선 노출, **동기 썸네일 스크러빙**(`/api/thumbnail/{file_id}?timestamp_ms=...`).
  2. **Phase 2 미승인(보류)**: `GET /api/media/{file_id}` HTTP 미디어 스트리밍 라우트 및 `<video>` 동기 재생은 이번 단계에서 제외한다. 추후 별도 보안 설계(인증·Range 남용 방지·원본 경로 노출 경계·NAS/Docker 스트리밍 정책) 및 사전 승인 후 진행한다.
  3. **DB 마이그레이션**: **불필요** (`v005` 스키마 유지, 메타 예산 증가 없음).

---

## 1. 목표

비교 화면(`CompareView.svelte`)에서 **두 영상 파일 A·B가 왜 중복으로 판정되었는지**를 시간축 위에서 직관적으로 검증할 수 있게 한다.

1. **A·B 이중 시간축 타임라인**: 일치 구간을 파일 A·B 각각의 막대로 표시하고 시작·종료·길이·커버리지(%)를 제시한다.
2. **비일치 구간 명시**: 일치하지 않는 앞·중간·뒤 구간을 시각적으로 구분해 "일부만 겹치는지, 전체가 같은지"를 오인하지 않게 한다.
3. **구간 점프 + 동기 재생**: 각 일치 구간(및 차이 장면)으로 즉시 이동하는 점프 버튼과 A·B 시차 보정 동기 재생을 제공한다(브라우저 미지원 코덱은 동기 프레임 스크러빙으로 안전 폴백).
4. **근거 요약 패널**: 화면 일치, 오디오 일치, 연속 시간 정렬, 고정 배경 주의, 보관 추천 사유 5가지를 한눈에 보여 준다.
5. **고정 배경 주의 시 다른 장면 우선 노출**: 고정 카메라·정적 배경 의심 쌍은 일치 프레임보다 **서로 다른 장면 쌍을 최우선으로** 노출해 오탐 삭제를 예방한다.

---

## 2. 현행 코드 조사 결과 (`f405ff27`)

### 2.1 이미 존재하는 것

| 영역 | 파일 | 현재 제공 기능·데이터 |
| --- | --- | --- |
| 비교 화면 UI | `app/src/lib/components/CompareView.svelte` | `relation` 1줄 요약(`describeRelation`), 정책별 추천 사유(`keepReason` — `group.reasonByMode[activeMode]`, best 카드 내부에 표시), `POSSIBLE`일 때만 `OverlapTimeline` 표시, `comparison_evidence`로 **단일 프레임 쌍 1개**(`left.timestampMs`, `right.timestampMs`)와 `learned_alignment`일 때 단일 외곽 범위(`leftEndMs`, `rightEndMs`, `matchedScenes`, `clipScenes`) 표시 + 정지 프레임 라이트박스 |
| 부분 겹침 타임라인 | `app/src/lib/components/OverlapTimeline.svelte`, `app/src/lib/model/timeline.ts` | `POSSIBLE` 그룹의 `ClipOverlap[]`을 기준 파일 **단일 트랙** 위에 표시(`startMs..endMs`, `matchedScenes/clipScenes`), 클릭 시 멤버 포커스 전환 |
| 프론트엔드 IPC·모델 | `app/src/lib/data/rpc-datasource.ts`, `app/src/lib/model/types.ts`, `app/src/lib/ipc/validate.ts` | `comparisonEvidence(left, right)` → `ComparisonFramePair \| null`, `partialOverlaps(groupIds)` → `ClipOverlap[]`, `thumbnailUrl(fileId, rev, timestampMs)` → `/api/thumbnail/{file_id}?rev=...&timestamp_ms=...` |
| IPC 프로토콜 (v73) | `crates/dupesift-ipc/src/protocol.rs` | `Request::ComparisonEvidence { left_file_id, right_file_id }` → `Response::ComparisonEvidence(Option<ComparisonFramePair>)` (`left`, `right`, `kind: scene_match \| learned_alignment`, `alignment: Option<AlignmentExtent>`), `ClipOverlap` |
| 데몬 증거 계산 | `crates/dupesift-daemon/src/bridge.rs:1192-1475` | `comparison_evidence_cancellable`: DB에서 `files`, `similarity_edges`, `learned_relations`, `tier1`/`tier2`/`partial` 지문 blob을 읽어 `near`/`whole`/`partial` 매처를 읽기 전용·취소 가능으로 실행한 뒤 **가장 이른 1쌍만 반환** (`select_earliest_scene_pair`) |
| 매처 내부 계산 | `crates/dupesift-matcher/src/{partial,whole,near,learned_verify,audio_gate}.rs` | `partial::matched_scene_pairs_for_alignment` 및 `learned_verify::align`이 이미 전체 일치 `(left_ts, right_ts)` 쌍·`ClipAlignment`(`clip_max_gap_ms`, `clip_dense_ms`, `is_hollow`)을 계산함. `audio_gate.rs`에 `eval_shift`/`views_offmin_at`/`has_usable_audio_pair`, `learned_verify.rs`에 `static_share_holds`/`LearnedMatch::is_static`가 이미 구현되어 있음 |
| DB 스키마 (`v005`) | `crates/dupesift-db/src/schema/v001.sql..v005.sql` | `fingerprint_blobs`(tier1/tier2/partial), `learned_embeddings`(blob + `phashes`), `learned_relations`(`matched`, `veto_hit`, `grade`, `score_x1000`, `explained_x1000`, span), `fingerprint_signals`(`audio_fingerprint` AUD2), `similarity_edges`(`intro_outro`, span) **모두 이미 저장됨** |
| HTTP 서버 | `crates/dupesift-server/src/main.rs:135-145`, `rpc.rs:1596-1663` | `/api/rpc/{cmd}`, `/api/thumbnail/{file_id}`(인증·`rev`·`timestamp_ms`·ETag·디스크 개정 검증 포함)만 존재 |

### 2.2 현재 부족한 것 (Gap 목록)

1. **다중 일치 구간(세그먼트) 미노출**:
   - `partial_overlaps`와 `learned_relations`는 쌍당 1개의 외곽 span만 저장하고, `comparison_evidence_cancellable`은 매처가 계산한 전체 일치 장면 쌍을 버리고 첫 1쌍만 반환한다.
   - `VERY_LIKELY`(near/whole) 및 `EXACT`가 아닌 `learned` 그룹에는 시간축 타임라인 자체가 렌더링되지 않는다(`OverlapTimeline`은 `group.trust === "POSSIBLE"` 전용).
2. **A·B 이중 트랙·구간 길이·비일치 구간 표시 부재**:
   - `OverlapTimeline`은 기준 파일 1개 트랙만 그리며, 비교 대상 B의 시간축 위치(`rightStartMs..rightEndMs`), 각 구간의 길이(`end - start`), A/B 각각의 커버리지 %, 비일치(공백) 구간 표시가 없다.
3. **근거 요약 5종 중 4종이 비교 응답에 없음**:
   - 화면 일치 세부(경로·일치 장면/비율), 오디오 일치 판정(`confirmed | mismatch | unavailable`), 연속 시간 정렬 여부(`continuous | fragmented | none`), 고정 배경 주의 플래그(`static_background_caution`)가 IPC 응답에 없다(보관 추천 사유만 `group.reasonByMode`로 이미 존재).
4. **고정 배경 주의용 '서로 다른 장면 쌍' 추출·반환 없음**:
   - 정적 배경 의심 쌍에서 가장 차이가 큰 비일치/고거리 시각 쌍(`differing_scenes`)을 추출해 반환하는 경로와 UI 우선 노출이 없다.
5. **동기 영상 재생 경로 부재**:
   - `dupesift-server`에 브라우저 `<video>`가 Range 요청으로 읽을 수 있는 `/api/media/{file_id}` 엔드포인트가 없다(브라우저는 로컬 파일 경로를 직접 열 수 없고, NAS/Docker 원격 브라우저 환경에서는 서버 경유가 필수).

---

## 3. 화면 설계 (`DESIGN.md` 준수 — `1280×800` / `390×844`)

`DESIGN.md`의 모든 규칙을 따른다:
- **색**: `tokens.css` 토큰만 사용. 평상시 빨강 금지(`--color-warning-*`는 고정 배경 주의·오디오 불일치 경보에만 제한적 사용). 선택·활성 구간은 `--color-selection-ring` 2px inset 링. 일치 막대는 `--color-info-icon`(인트로·아웃트로 의심은 `--color-accent-yellow`), 비일치 구간은 `--color-canvas-soft` 바탕 + 1px `--color-hairline` 대각선 해치/점선 패턴(그라데이션·글로우·카드 그림자 금지).
- **타이포**: 순수 시각(`01:12–02:40`)·경로는 `--font-mono`, 한글이 섞인 길이·비율·근거 문구(`1분 28초 · 48%`, `일치 구간 2개`)는 `--font-sans` + `font-variant-numeric: tabular-nums`. 글자 크기 3단계(`rem`), 굵기 토큰 3종(`--font-weight-body/display/strong`)만 사용.
- **레이아웃·반응형**: 미디어 기준점은 `720px`·`860px`만 사용, 패널 내부 접힘은 `@container` 기준(`560px`, `380px`). 조작 영역은 데스크톱 `>= 28px`, 폰(`<= 720px` 및 `pointer: coarse`) `>= 44px`. 모달·하단 바(`--mobile-nav-clearance`) 겹침 방지.

### 3.1 데스크톱 (`1280×800`, 좌측 목록 + 우측 비교 패널)

```text
┌─ CompareView (우측 분할 패널, 폭 ~720–820px) ────────────────────────────────────────┐
│ [유사(재인코딩)] [정밀 분석] 그룹 #42 (2개 사본)         [차이만 보기] [<] [>] [닫기] │
├──────────────────────────────────────────────────────────────────────────────────────┤
│ 관계 요약 (relation)                                     보존 기준 미리보기 [v]       │
│  파일 A·B가 2개 구간에서 일치합니다.                      [둘 다 보관 1] [아님 2] [3] │
├──────────────────────────────────────────────────────────────────────────────────────┤
│ ▼ 고정 배경 주의 배너 (staticBackgroundCaution === true일 때만 노출)                  │
│   "고정된 배경이 많아 다른 영상이 비슷하게 보일 수 있습니다. 아래 다른 장면을 먼저    │
│    확인하세요."  [다른 장면 #1 (00:42) 보기] [다른 장면 #2 (03:15) 보기]             │
├──────────────────────────────────────────────────────────────────────────────────────┤
│ 근거 요약 (CompareEvidenceSummary — <dl> 5항목 가로 그리드)                           │
│  화면 일치       │ 오디오 일치      │ 시간 정렬       │ 고정 배경     │ 보관 추천     │
│  pHash·정밀 72%  │ 일치 (88%)       │ 연속 정렬       │ 정상(동적)    │ 높은 해상도   │
├──────────────────────────────────────────────────────────────────────────────────────┤
│ 시간축 일치 비교 (CompareTimeline)                       [A: master.mp4] [B: copy]   │
│  범례: [■ 일치 구간] [▨ 비일치 구간] [▲ 차이 장면(주의 시)]   비교 대상: [copy.mp4 v] │
│                                                                                      │
│  A (05:00) │░░░░│████████████│░░░│████████│░░░░░│  일치 72% (3분 36초) · 비일치 28%  │
│            │    ▲            │   │        │     │  (현재 재생선 | )                   │
│  B (04:10) │████████████│░░░│████████│░░░░░░░░░░│  일치 86% (3분 36초) · 비일치 14%  │
│            00:00       01:15       02:30       03:45       05:00                     │
│                                                                                      │
│  일치 구간 바로가기 (<ul> of <button>)                                                │
│  [구간 1] A 00:30–02:30 · B 00:00–02:00 · 길이 2분 0초 (A 40% / B 48%)   [▶ 동기 재생]│
│  [구간 2] A 03:00–04:36 · B 02:20–03:56 · 길이 1분 36초 (A 32% / B 38%)  [▶ 동기 재생]│
├──────────────────────────────────────────────────────────────────────────────────────┤
│ 장면 비교 · 동기 재생 (SyncedComparePlayer)                                           │
│  [탭/모드: 다른 장면 먼저(주의 시 기본) | 일치 구간 재생]  [▶/⏸] [-5s][+5s] [1×] [🔊A]│
│  ┌──────────────────────────┐  ┌──────────────────────────┐                          │
│  │  File A (프레임 or video) │  │  File B (프레임 or video) │   (클릭 시 확대 라이트박스)│
│  │  master.mp4 · 00:30.0    │  │  copy.mp4 · 00:00.0      │                          │
│  └──────────────────────────┘  └──────────────────────────┘                          │
├──────────────────────────────────────────────────────────────────────────────────────┤
│ 사본 비교 카드 그리드 (기존 member 카드들 — 해상도·길이·크기·비트레이트·코덱·선택)      │
├──────────────────────────────────────────────────────────────────────────────────────┤
│ 고정 푸터: 1개 선택됨 · 최대 1.1 GB 회수 가능                         [휴지통으로 이동]│
└──────────────────────────────────────────────────────────────────────────────────────┘
```

### 3.2 모바일 (`390×844`, 단일 패널 + 하단 고정 내비게이션 바 위)

- `@media (max-width: 720px)` 및 `@container (max-width: 560px)`에서 **기능을 숨기지 않고 세로 스택**으로 전환한다.
- **근거 요약(`<dl>`)**: 2열(좁으면 1열) 컴팩트 카드 목록으로 접힘. 항목당 `<dt>`(라벨) + `<dd>`(값), 수평 오버플로 없음.
- **이중 시간축 타임라인**:
  - Track A 상단 + Track B 하단 배치(눈금자는 `@container (max-width: 340px)`에서 25%·75% 중간 눈금 생략, 0%·50%·100% 유지 — 기존 `OverlapTimeline` 패턴 준수).
  - 트랙 높이 `22px`(터치 시 막대 직접 탭 가능하거나 아래 구간 점프 버튼 리스트 `min-block-size: 44px`로 조작).
  - 구간 점프 행은 2줄 플렉스 래핑: 1줄 `[구간 1] 길이 2분 0초 · A 40% / B 48%`, 2줄 `A 00:30–02:30 / B 00:00–02:00` + 우측 `44×44px` 이상 점프·재생 버튼.
- **고정 배경 주의**: 배너가 타임라인·프레임 영역 **최상단**에 배치되며, 차이 장면 점프 칩들이 `min-block-size: 44px`로 가로 줄바꿈 배치된다.
- **동기 재생/프레임 비교**: `1280×800`의 좌우 2열이 `390×844`에서는 **위(A)·아래(B) 1열 스택**으로 전환된다(최대 높이 `28dvh` 제한으로 A·B를 한 화면 스크롤 안에서 대조 가능). 재생 컨트롤 바는 줄바꿈 가능한 44px 버튼 군으로 배치(재생/정지, ±5s, 오디오 A/B 토글, 배속).
- **하단 여백**: `.compare__foot`가 기존 `--mobile-nav-clearance` 위에 고정되어 하단 내비게이션 바가 재생 버튼이나 삭제 CTA를 가리지 않는다.

### 3.3 상태 화면 설계 (`DESIGN.md` "상태 화면")

| 상태 | 동작 |
| --- | --- |
| **조회 중** | `delayedFlag`(200ms) 이후 스켈레톤 플레이스홀더 표시, `aria-busy="true"`. 진행 중인 전환은 `AbortController`로 이전 요청 취소. |
| **EXACT 그룹** | 바이트 동일 안내 표시, 근거 요약에 "화면·오디오: 바이트 완전 동일 (100%)"·"연속 정렬: 전체 일치"·"보관 추천 사유" 표시. 타임라인·비디오 스트리밍 RPC 생략(불필요 I/O 방지). |
| **근거 없음 / 조회 실패** | 비일치/불충분 안내 + 인라인 `다시 시도` 버튼(`aria-busy`). 대표 썸네일 비교는 계속 유지. |
| **다중 구간 많음(> 50개)** | 타임라인 막대는 상위 200개 상한(`DEFAULT_MAX_SEGMENTS`), 점프 목록은 20개 단위 페이지네이션으로 DOM 폭증 방지. |
| **코덱 미지원 / 파일 변경(404/415)** | `<video>` 오류 시 오류 경보 대신 중립 안내(`"브라우저에서 직접 재생할 수 없는 형식입니다. 프레임 비교 모드로 전환했습니다."`)와 함께 `/api/thumbnail/{file_id}?timestamp_ms=...` 동기 프레임 스크러빙(구간 시작·중간·끝 이동)으로 자동 폴백. |

---

## 4. UI 요소별 필요 데이터 매핑

| UI 요소 | 필요한 필드 | 현재 제공 여부 | 원천 |
| --- | --- | --- | --- |
| **A·B 트랙 전체 길이** | `left.durationMs`, `right.durationMs` | **기존 제공** | `DuplicateGroup.members` (`FileEntry.durationMs`) |
| **일치 구간 막대 (A·B 시작/종료/길이/비율)** | `segments[]: { leftStartMs, leftEndMs, rightStartMs, rightEndMs, matchedScenes, totalScenes, introOutro }` | **부족 (신규)** | `comparison_evidence` 응답 확장 (매처의 `matched_scene_pairs`를 연속 세그먼트로 묶어 산출). 구간 길이와 A/B 커버리지(%)는 TS 순수 함수에서 `durationMs`로 계산 |
| **비일치 구간 표시** | `unmatchedLeft[]`, `unmatchedRight[]` (`startMs`, `endMs`, `lengthMs`) | **파생 계산 가능** | TS 순수 함수에서 `[0, durationMs]`에서 `segments`의 합집합을 차집합으로 계산(와이어 필드 불필요) |
| **화면 일치 요약** | `summary.picture: { kind: "exact" \| "phash" \| "learned" \| "phash_and_learned", matchedScenes, totalScenes, leftCoverageX1000, rightCoverageX1000 }` | **부분 존재 → 통합 확장** | `comparison_evidence` (`has_near`, `has_whole`, `has_partial`, `learned_relations`, `segments`) |
| **오디오 일치 요약** | `summary.audio: { status: "confirmed" \| "mismatch" \| "unavailable", similarityX1000?: number }` | **부족 (신규)** | DB `fingerprint_signals.audio_fingerprint`(AUD2) + `audio_gate::eval_shift` / `local_hits` 재사용 |
| **연속 시간 정렬 요약** | `summary.alignment: { continuity: "continuous" \| "fragmented" \| "none", maxGapMs: number, offsetMs: number \| null }` | **부족 (신규)** | `ClipAlignment.clip_max_gap_ms`, `is_hollow`, 세그먼트 개수 및 시차 일관성 |
| **고정 배경 주의** | `summary.staticBackgroundCaution: boolean` | **부족 (신규)** | `audio_gate::views_offmin_at <= PHASH_MAX_OFFMIN` (pHash) 또는 `LearnedMatch::is_static` / `learned_relations.veto_hit` (learned) |
| **보관 추천 사유** | `group.reasonByMode[activeMode]` + `keepReason()` | **기존 제공** | `ClusterSummary.group_best[].reason_by_mode` (IPC 변경 불필요) |
| **고정 배경 시 다른 장면 우선 노출** | `differingScenes[]: { leftTimestampMs, rightTimestampMs, leftThumbnailRevision, rightThumbnailRevision, distanceX1000 }` (최대 3쌍) | **부족 (신규)** | `comparison_evidence`가 이미 로드한 `tier2`/`partial` views 또는 `learned_embeddings` + `phashes`에서 정렬 시차 기준 **정보 있는 프레임 중 거리 최댓값 / 비일치 구간 대표 쌍** 최대 3개 산출 |
| **구간 점프 동기 재생** | `GET /api/media/{file_id}?rev=...` (`Range` 206 스트리밍) + 폴백용 `/api/thumbnail/{file_id}?rev=...&timestamp_ms=...` | **스트리밍 라우트 부족 (신규)** / 썸네일은 기존 제공 | `dupesift-server` 신규 HTTP 라우트 + 기존 썸네일 라우트 |

---

## 5. IPC · HTTP · DB 변경 여부 및 최소 제안 (**사전 승인 필요**)

### 5.1 DB 스키마 변경: **불필요 (0건)**

- 현재 `v005` 스키마가 이미 필요한 모든 지문·임베딩·pHash·오디오·관계 행을 보관하고 있다:
  - `fingerprint_blobs` (`tier1`, `tier2`, `partial`)
  - `learned_embeddings` (`blob`, `phashes`)
  - `learned_relations` (`matched`, `veto_hit`, `grade`, `score_x1000`, `explained_x1000`, span)
  - `fingerprint_signals` (`audio_fingerprint` AUD2)
  - `similarity_edges` (`intro_outro`, span)
- 사용자가 비교 화면에서 **지금 열어 둔 1쌍**에 대해서만 `comparison_evidence_cancellable` 안에서 읽기 전용·취소 가능으로 세그먼트·오디오 요약·고정 배경 여부·차이 장면을 계산한다.
- 따라서 **DB 마이그레이션 없음**, **파일당 메타 예산 증가 0바이트**(`docs/invariants.md` 준수), **재인덱싱/rebuild 불필요**.

### 5.2 IPC 프로토콜 변경: **필요 — 사전 승인 필요 (`PROTOCOL_VERSION` 73 → 74)**

새 RPC 명령을 여러 개 추가하지 않고, 기존 `Request::ComparisonEvidence { left_file_id, right_file_id }`의 응답 구조체 `ComparisonFramePair`를 **최소 필드만 추가 확장**해 1회 왕복(round-trip)으로 타임라인·근거 요약·차이 장면을 모두 받는다.

> `AGENTS.md` 및 `ipc-change` 스킬에 따라 `crates/dupesift-ipc/src/protocol.rs`의 `PROTOCOL_VERSION`과 `app/src/daemon.ts`의 `EXPECTED_PROTOCOL_VERSION`을 함께 `73 → 74`로 올리고, `app/src/lib/ipc/validate.ts` 런타임 검증을 동시 갱신한다.

#### 제안 최소 Rust IPC 구조 (`crates/dupesift-ipc/src/protocol.rs`)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonSegment {
    pub left_start_ms: u64,
    pub left_end_ms: u64,
    pub right_start_ms: u64,
    pub right_end_ms: u64,
    pub matched_scenes: u32,
    pub total_scenes: u32,
    #[serde(default)]
    pub intro_outro: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PictureMatchSource {
    Phash,
    Learned,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioMatchStatus {
    Confirmed,
    Mismatch,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlignmentContinuity {
    Continuous,
    Fragmented,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonEvidenceSummary {
    pub picture_source: PictureMatchSource,
    pub matched_scenes: u32,
    pub total_scenes: u32,
    pub audio_status: AudioMatchStatus,
    #[serde(default)]
    pub audio_similarity_x1000: Option<u32>,
    pub continuity: AlignmentContinuity,
    pub max_gap_ms: u64,
    pub static_background_caution: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComparisonSceneSample {
    pub left_timestamp_ms: u64,
    pub right_timestamp_ms: u64,
    pub left_thumbnail_revision: String,
    pub right_thumbnail_revision: String,
}

// 기존 ComparisonFramePair에 최소 3필드 추가:
pub struct ComparisonFramePair {
    pub left: ComparisonFrameSide,
    pub right: ComparisonFrameSide,
    pub kind: ComparisonEvidenceKind,
    pub alignment: Option<AlignmentExtent>,
    // 신규 (v74):
    pub segments: Vec<ComparisonSegment>,
    pub summary: ComparisonEvidenceSummary,
    /// 고정 배경 주의일 때 우선 노출할 서로 다른 장면 쌍(최대 3개, 거리 내림차순).
    pub differing_scenes: Vec<ComparisonSceneSample>,
}
```

- **크기 제한·안전성**:
  - `segments`는 최대 `200`개 상한, 모든 타임스탬프는 `is_valid_timestamp_ms` 검증, `left_start_ms <= left_end_ms`, `right_start_ms <= right_end_ms` 보장.
  - `differing_scenes`는 최대 `3`개(고정 배경 주의가 `false`이면 빈 벡터 `[]`로 응답 최소화).
  - 비일치 구간은 UI가 `[0, durationMs]`와 `segments`로부터 결정론적으로 계산하므로 와이어에 중복 전송하지 않는다.

### 5.3 HTTP 미디어 스트리밍 라우트 추가: **Phase 2 보류 (미승인 — 별도 보안 설계 필요)**

> **결정 사항**: `GET /api/media/{file_id}` 라우트와 `<video>` 동기 재생은 Phase 1에서 구현하지 않는다. Phase 1에서는 기존 `/api/thumbnail/{file_id}?timestamp_ms=...` 경로를 활용한 **동기 썸네일 스크러빙**(구간 점프, 시작·중간·끝, ±5초, 슬라이더)만 제공한다. 아래 설계는 Phase 2 별도 보안 검토용 초안으로만 보존한다.

동기 `<video>` 재생을 위해 `crates/dupesift-server/src/main.rs`의 보호된 `rpc_routes`(부트스트랩 게이트 + `auth::guard_requests` 아래)에 읽기 전용 엔드포인트 1개를 추가한다:

- `GET /api/media/{file_id}?rev=<thumbnail_revision>`
- **보안·불변식 준수 (`docs/invariants.md`)**:
  1. raw 파일 경로를 쿼리로 받지 않고 DB `files.id` 조회 + `deleted_at IS NULL` 확인만 허용.
  2. `state.auth.check(&headers, &Method::GET)` + 기존 `Host`/CORS/`429` 브루트포스 제한 레이어 그대로 적용.
  3. `file_matches_on_disk_revision` 및 `rev` 불일치 시 `404`/`409` 반환(파일 교체 후 엉뚱한 파일 스트리밍 방지).
  4. 브라우저 재생 가능 컨테이너 화이트리스트(`.mp4`, `.m4v`, `.webm`, `.mov`, `.ogv` / `video/mp4`, `video/webm`, `video/quicktime`, `video/ogg`)만 서빙하고, 미지원 컨테이너(`.mkv`, `.avi`, `.wmv`, `.flv`, `.ts` 등)는 즉시 `415 Unsupported Media Type`을 반환해 UI가 프레임 스크러빙으로 즉시 폴백하게 한다.
  5. `Range: bytes=start-end` 헤더 파싱 → `206 Partial Content` + `Content-Range` + `Accept-Ranges: bytes` + `Content-Length` + `Cache-Control: private, no-store` + `X-Content-Type-Options: nosniff` (`HEAD` 지원 포함).
  6. 대용량 파일을 메모리에 올리지 않고 `tokio::fs::File` + bounded `ReaderStream`(64 KiB 청크)로 스트리밍하며, `state.shutdown` 트리거 시 새 요청을 `503`으로 거절한다.

> **단계별 승인 옵션**: 사용자가 원하면 **Phase A(IPC v74 + 타임라인 + 근거 요약 + 고정 배경 차이 장면 우선 노출 + 동기 프레임 점프)**와 **Phase B(`GET /api/media/{file_id}` + 동기 `<video>` 재생)**로 나누어 승인·적용할 수도 있고, 둘 다 한 번에 승인해 순차 커밋할 수도 있다.

---

## 6. 구현 단계 (승인 후 진행)

1. **Step 1 — Matcher 증거 추출 순수 함수 (`crates/dupesift-matcher`)**:
   - `partial`/`whole`/`near`/`learned_verify`에 읽기 전용 헬퍼 추가: 전체 일치 `(left_ts, right_ts)` 쌍을 연속 세그먼트(`Vec<MatchedSegment>`)로 병합(허용 간격 초과·시차 점프 시 분리), 연속성(`continuity`, `max_gap_ms`) 산출.
   - `audio_gate`에 읽기 전용 `summarize_pair_audio(left, right, offset_ms)` 추가(기존 `eval_shift`/`local_hits` 재사용, 매칭 판정 규칙 무변경).
   - 정적 배경 판정 + `select_differing_scene_pairs(left, right, offset_ms, max_count=3)` 추가(정보 있는 프레임 중 거리 내림차순, 시간 간격 최소 5초 이격해 중복 프레임 방지).
2. **Step 2 — IPC v74 & 데몬 핸들러 (`dupesift-ipc`, `dupesift-daemon`)**:
   - `PROTOCOL_VERSION` 73 → 74, `ComparisonFramePair` 확장.
   - `bridge.rs::comparison_evidence_cancellable`에서 `fingerprint_signals.audio_fingerprint`와 `learned_embeddings`(`phashes` 포함)를 함께 조회해 `segments`, `summary`, `differing_scenes` 채움(모든 단계에 `cancel` 체크 유지).
3. **Step 3 — HTTP Range 미디어 라우트 (`dupesift-server`)**:
   - `GET /api/media/{file_id}` 핸들러 구현(인증·`rev`·디스크 일치·컨테이너 화이트리스트·`206 Partial Content`·`416 Range Not Satisfiable`·`415` 폴백).
4. **Step 4 — UI 모델 & 런타임 검증 (`app/src/daemon.ts`, `app/src/lib/ipc/validate.ts`, `app/src/lib/model/`)**:
   - `EXPECTED_PROTOCOL_VERSION` 73 → 74, `validateComparisonEvidence` 신규 필드 런타임 검증(`as` 단언 금지).
   - 순수 모델 `app/src/lib/model/compare-timeline.ts`: 세그먼트 길이·A/B 커버리지 %·비일치 구간 차집합 계산·시차 기반 B 목표 시각 매핑(`mapLeftToRightMs`).
5. **Step 5 — UI 컴포넌트 (`CompareTimeline.svelte`, `SyncedComparePlayer.svelte`, `CompareView.svelte`, `Icon.svelte`, `ko.ts`, `en.ts`)**:
   - 근거 요약 `<dl>` 5항목 + 고정 배경 주의 배너 & 차이 장면 우선 노출.
   - A·B 이중 트랙 타임라인 + 비일치 구간 + 구간 점프 목록(20개 페이지네이션).
   - 동기 재생 덱(`<video>` 시차 동기화·오디오 A/B 전환·배속·±5s·코덱 미지원 시 동기 프레임 스크러빙 자동 폴백) + 기존 라이트박스 연동.
   - `CompareView.svelte`에서 `POSSIBLE`뿐 아니라 `VERY_LIKELY`·`learned` 그룹에도 이중 타임라인 표시(다중 클립 그룹은 비교 대상 B 선택기와 연동).

---

## 7. 테스트 계획

### 7.1 Rust 테스트 (`t1-core`, `t4-ipc`, `t6-server`)
- **`dupesift-matcher` 단위 테스트**:
  - 다중 구간 병합(연속 1구간, 중간 공백으로 2구간 분리, 시차 다른 2구간 분리) 및 `continuity` 판정(`Continuous` vs `Fragmented`).
  - `summarize_pair_audio`: 일치(`Confirmed`), 불일치(`Mismatch`), 오디오 없음/짧음(`Unavailable`).
  - 고정 배경 판정(`static_background_caution = true`) 및 `select_differing_scene_pairs`가 검은 프레임/중복 인접 프레임을 제외하고 가장 다른 장면 쌍을 결정론적으로 반환하는지 검증.
- **`dupesift-ipc` 테스트**:
  - `PROTOCOL_VERSION == 74`, `ComparisonFramePair` JSON/postcard 왕복 직렬화, `MAX_SAFE_TIMESTAMP_MS` 경계 검증.
- **`dupesift-daemon` 통합 테스트 (`bridge/tests.rs`)**:
  - `near`, `whole`, `partial`, `learned` 각 경로에서 `comparison_evidence_cancellable`이 `segments`, `summary`, `differing_scenes`를 정확히 채우고 취소 토큰(`cancel`)을 즉시 존중하는지 검증.
  - `EXACT` 그룹 및 `NotDuplicate` 판단 쌍에서 `None` 반환 유지.
- **`dupesift-server` HTTP 테스트 (`rpc.rs` 테스트)**:
  - `GET /api/media/{file_id}`: `401`(미인증), `403`(비인가 Origin/Host), `404`(삭제됨/없는 ID/디스크 불일치), `415`(MKV 등 미지원 컨테이너), `200`/`206 Partial Content`(Range 바이트 정확성), `416`(범위 초과), `503`(종료 중).

### 7.2 UI 단위 테스트 (`npm --prefix app run check`, `t8-ui-unit`)
- `compare-timeline.test.ts`: 세그먼트 길이·A/B 커버리지 %·비일치 구간 차집합(앞/중간/뒤 공백, 0%·100% 경계, 겹치는 세그먼트 정규화)·`mapLeftToRightMs` 시차 동기화 계산.
- `validate.test.ts`: v74 `ComparisonFramePair` 정상/누락/역전 타임스탬프(`end < start`)/오버플로 타임스탬프 거부 검증.
- `CompareTimeline.svelte.test.ts`: A·B 이중 막대, 비일치 구간, 시작·종료·길이·커버리지 % 표시, 구간 점프 콜백, 고정 배경 차이 장면 핀 및 우선 버튼.
- `SyncedComparePlayer.svelte.test.ts`: 구간 점프 시 A·B 목표 시각 시차 동기화, 오디오 A/B 음소거 토글, `<video>` 에러 시 프레임 스크러빙 모드 자동 폴백.
- `CompareView.svelte.test.ts`: 5종 근거 요약(화면·오디오·정렬·고정 배경·보관 추천 사유), 고정 배경 주의 시 **다른 장면 쌍이 일치 프레임보다 먼저** 렌더링되는지, 그룹 전환/취소 시 이전 응답 폐기.
- `i18n.test.ts`, `no-korean-literals.test.ts`, `tokens.test.ts`, `contrast.test.ts`: 한/영 키 동기화, 하드코딩 한글 없음, 토큰/대비 규칙 통과.

### 7.3 UI E2E 및 시각·접근성 테스트 (`t8-ui-e2e`)
- `comparison-evidence.spec.ts` 확장 (`1280×800`, `390×844`):
  - 다중 구간 타임라인 막대·비일치 구간·5종 근거 요약 렌더링 확인.
  - 구간 점프 버튼 클릭 시 A·B 재생 위치 및 타임코드 동기 이동 + 코덱 미지원(415 모킹) 시 프레임 스크러빙 폴백 동작 확인.
  - 고정 배경 주의 모킹 시 주의 배너와 **서로 다른 장면 쌍이 최상단/우선 노출**되고 클릭 시 해당 시각으로 이동하는지 확인.
- `a11y.spec.ts`: `1280×800` 및 `390×844`에서 확장된 비교 화면의 WCAG 2 A/AA axe 위반 0건.
- `responsive.spec.ts` / `overflow.spec.ts`: `320×568`, `360×740`, `390×844`, `1280×800`에서 수평 오버플로·텍스트 클리핑 0건, 폰 터치 타깃 `>= 44px`, 하단 바 비간섭 확인.
- `visual.spec.ts`: 데스크톱·모바일 기준선 영향 확인(의도된 변경만 검토 후 갱신).

### 7.4 검증 단계 목록 (승인·구현 완료 시 순차 실행)
- `scripts/dev-env.ps1 test -Stage t1-core`
- `scripts/dev-env.ps1 test -Stage t4-ipc`
- `scripts/dev-env.ps1 test -Stage t6-server`
- `npm --prefix app run check`
- `scripts/dev-env.ps1 test -Stage t8-ui-unit`
- `scripts/dev-env.ps1 test -Stage t8-ui-e2e`
