# 프로젝트 계획

dupesift의 남은 작업만 둔다(2026-12-22 정리). 끝난 일과 수치는 `git log`(커밋 메시지 `eval:`)와 볼트 `dupesift/03-Benchmarks/2026-12-21-Commit-Measurement-Log.md`, 버린 시도는 [rejected-attempts.md](rejected-attempts.md), 미해결 결함은 [tech-debt.md](tech-debt.md), 측정 방법은 [performance-maintenance.md](performance-maintenance.md)에 있다. DB·IPC·지문 변경이나 여러 날·멀티에이전트 작업만 착수할 때 `docs/superpowers/plans/`에 단계 계획을 쓰고 병합 시 지운다(AGENTS.md "작업").

## 목표

1. **실제 사용자 라이브러리에서 오탐을 늘리지 않고 정확도를 올린다.** 튜닝에 쓰지 않은 데이터로 확인한다.
2. **전체 검사 시간을 줄인다.** 학습 OFF는 FFmpeg 디코드가 파일 처리 시간의 약 90%, 학습 ON은 학생 모델 추론이 87~91%다(2026-12-06).
3. **큰 라이브러리(1만 파일 이상·Unraid/NAS·분석 중 UI 사용)에서 느려지거나 멈추지 않게 한다.**

채택은 오탐 → 정확도 → 속도 → 자원 순으로 판단한다(AGENTS.md "채택은 측정으로"). 현재 버전 값은 소스가 정본이다: 배포 태그, 지문 `FORMAT_VERSION`(`crates/dupesift-fingerprint/src/format.rs`), DB 스키마(`crates/dupesift-db/src/schema/`), IPC `PROTOCOL_VERSION`(`crates/dupesift-ipc/src/protocol.rs`).

## 현재 위치 (2026-12-22)

- 판정: 전 합성 코퍼스의 진짜 오탐 0(footage60 포함), Dup·Clip recall 손실 0. 실영상(학습 ON) VCSL 145/151, FIVR ND 7/7·DS 9/34, 오탐 0.
- 처음 검사 매칭·DB는 활성 시간의 몇 %뿐이고 나머지는 디코드와 학습 추론이다. 큰 라이브러리 증분 패스는 2026-12-22 최적화(공유 오프닝 병렬·재사용, 역방향 탐색 스트리밍, AVX2 내적)까지 반영됐다.
- 이 PC: Ryzen 5 5600G(비-VNNI), NVIDIA GT 640. NAS·Unraid·2만 파일 실제 라이브러리·학습 GPU·VCDB는 없다.

## 남은 작업

| 순서 | 항목 | 담당·선행 | 완료 기준 |
| --- | --- | --- | --- |
| 1 | [변경 없는 시작 매칭의 재판정 제거](#1-변경-없는-시작-매칭의-재판정-제거) | Codex(2026-12-27 한도 해제 뒤) | 결과 행 해시 동일, 서버 시작 partial·steady 시간 단축 |
| 2 | [혼합 화면비 모음집 recall](#2-혼합-화면비-모음집-recall) | Codex, 합성 코퍼스 사례 추가 | 제품 경로에서 필러박스 클립 검출, 새 오탐 0 |
| 3 | [소형 학생 모델 증류](#3-소형-학생-모델-증류) | 학습 PC | 새 진짜 오탐 0, 코퍼스별 recall 유지, 처음 검사 시간 단축 |
| 4 | [실제 라이브러리 재분석](#4-실제-라이브러리-재분석) | 사용자 실제 라이브러리 | rebuild 흐름·판단 보존 확인, 실제 규모 시간 기록, 리뷰 라벨 회귀 세트 |
| 5 | [장비가 필요한 측정](#5-장비가-필요한-측정) | NAS·GPU·VNNI 장비 | 항목마다 측정 결과와 판단 기록 |
| 6 | [의존성](#6-의존성) | 정기 | 월간 갱신 |

### 1. 변경 없는 시작 매칭의 재판정 제거

합성 3만 파일 DB에서 바뀐 파일이 없어도 서버 시작 partial이 약 2.5초 걸린다(2026-12-22 병렬 판정 `ad91829a` 뒤).

- 원인(시간 분해): 공유 오프닝 마스크를 23만 매치 전체에 다시 판정(약 680 ms), 파일 0개인데 `delete_groups` 실행(약 470 ms), POSSIBLE 엣지 로드(약 390 ms), 오디오(약 310 ms).
- 방향: 변경이 없으면 직전 결과를 재사용하거나 변경 파일에 닿은 매치만 다시 판정한다. `update_executor`·`learned_relations`·`lib.rs` 정리 경로가 POSSIBLE 그룹을 바꾸는 경우를 무효화해야 한다. `groups_revision`은 패스마다 올라가 그대로 쓸 수 없다.
- 검증: 엣지·그룹·멤버 행 해시 동일, 마스크 판정을 바꾸면 eval normal·hard, `scaled_match_bench` steady와 서버 시작 partial 전후 비교. main에서 새로 분기한다(`codex/bootstrap1`은 쓰지 않음).

### 2. 혼합 화면비 모음집 recall

2026-12-26 완료. 부분 지문은 화면 높이를 채우는 4:3 이하 영상의 중앙 좌우 여백이 세 표본 연속 일치하면 구간을 전환한다. 사방 여백이나 더 넓은 장면까지 전환하면 VCSL 한 쌍이 누락됐다(`2380583b`). 버전 7에서 Clip 14/16이었고, 버전 8은 어두운 영상의 중앙 폭에서 맨 위·아래 행의 밝기 실효값을 재검사한다. 이전 지문은 재구축이 필요하다.

`dark-mixed-aspect-af9fb55f`(정밀 끔)에서 오탐 0, Dup 4/4, Clip 16/16(세로 8/8, 4:3 4/4, 16:9 4/4). 정밀 켠 normal·hard·VCSL·FIVR도 오탐 0이며 버전 7 기준 `rem-*-6743954b`의 기존 연결이 모두 유지됐다.

측정(2026-12-24, `c2d2e45c`, `eval_corpus --mixed-aspect`, local map `mixed_aspect`, run `ma-base-c2d2e45c`, 정밀 끔): 오탐 0, Dup 4/4, Clip 9/16. 가운데 필러박스 세로 클립은 세로 원본·박스 사본 모두 6/8을 놓쳤다(4편 중 3편). 가운데 필러박스 4:3 클립은 1/4, 같은 모음집의 16:9 대조 구간은 4/4를 잡았다. 수정 채택 기준은 이 run 대비 Clip 증가와 오탐 0이다.

### 3. 소형 학생 모델 증류

1~3단계 승인(2026-12-21), 1단계 완료.

Small 224 pilot 완료(2026-12-25, RTX 5070 Ti, `scripts/distill/run_training_pc.ps1`, 결과는 origin 브랜치 `pilot-small-224-20261225`):
- 발산·메모리 문제 없음. batch 256까지 들어가고, 5 epoch 학습에 636초 걸렸다.
- DISC21 교사 코사인 평균 0.460. 제품 Medium 256(30 epoch)은 0.613이다.
- pilot 모델은 제품 평가에 쓰지 않는다.
- Small 224 본 학습(125k장·30 epoch, 2026-12-25)은 기각: 오탐 증가·같은 오탐에서 recall 손실([rejected-attempts](rejected-attempts.md)). 다음은 Medium 256 본 학습(`-Preset full -Backbone medium -InputSize 256`).
- Medium 224 Cosine LR + EMA(2026-12-26)도 기각: hard 오탐 0 → 12, 같은 오탐에서 VCSL recall 손실. 1.5~1.9배 빠름. 다음은 같은 레시피(cosine·warmup·EMA 0.999)로 Medium 256 본 학습.
- Medium 256 Cosine LR + EMA(2026-12-27)도 기각: 오탐 normal 0 → 3, hard 0 → 1, 같은 오탐에서 VCSL recall 139 → 130. DISC21 교사 코사인 +0.048이 제품 판정으로 이어지지 않으므로, 새 학습 전에 DISC21 대신 제품 판정과 맞는 학습 지표(예: VCSL·hard 쌍 판정)부터 정한다.

- 1단계 CPU 실측(모델만, ms/frame): 제품 Medium 256 10.87, Medium 224 8.36, Small 256 2.69, **Small 224 1.92(5.66배)**. 처음 검사 절감 상한(추정): Small 224 8.9~19.7%.
- 다음: Small 224 pilot(50k, 5 epoch)으로 발산·메모리 확인 → `train.py --preset full --max-images 125000 --epochs 30 --device cuda --batch-size 64 --seed 20261124 --backbone <후보> --input-size <후보>`와 Medium 256 대조군. 학습 데이터·교사 캐시·누출 필터는 [scripts/distill/README.md](../scripts/distill/README.md).
- 게이트: VCSL·FIVR·VCDB·합성 전 유형을 처음부터 검사해 새 진짜 오탐 0(상계 금지), 유형별 recall 기준선 이상, 임계값 재조정으로 손실을 가리지 않는다. 통과 후보만 처음 검사 시간을 교대로 반복 측정한다.
- 제품 반영(별도 승인): 모델·SHA·매니페스트·골든 테스트 갱신과 `FORMAT_VERSION` 상향, rebuild 게이트·취소·디스크 부족·복구 테스트.
- 이미 기각: PTQ·SSCD 교사 QAT·제품 교사 QAT INT8, 같은 배경 hard-negative 미세조정([rejected-attempts](rejected-attempts.md)).

### 4. 실제 라이브러리 재분석

이 PC 실제 라이브러리를 현재 형식으로 다시 분석한다. 경로가 든 DB 사본은 저장소에 넣지 않고 집계만 남긴다.

- 확인: rebuild 승인 흐름, 리뷰 판단·삭제 이력·설정·등록 폴더 보존, 실제 규모의 처음 검사 시간(학습 ON 포함).
- 리뷰 라벨: `review_decisions`(not_duplicate·keep_both)를 경로 없이 추출해 사용자 오탐 회귀 세트로 쓴다. 같은 배경·같은 인물 쌍을 낮은 등급("비슷한 영상")으로 보일지, 공유 오프닝 stop-list(`partial/opening.rs`)와 공통 오프닝 거부(`open3-80-65`) 시작값을 다시 잴지 이 라벨로 정한다.

### 5. 장비가 필요한 측정

모두 이 PC에서 결론을 낼 수 없다. 속도는 Amdahl 상한 5% 미만이면 착수하지 않고, 지문 동일성은 `t9-parser-hwaccel`·`t9-daemon-gpu`·golden-check로 확인한다.

| 항목 | 장비 | 내용과 통과 기준 |
| --- | --- | --- |
| 큰 라이브러리 운영 | Unraid·NAS, 2~3만 파일 | 스캔 중 서버·브라우저 메모리, 디코드·대기, 느린 검색, partial LSH 상태 고점·UI 지연, 인덱싱·매칭 잠금 대기(`matching_exec.rs`·`indexing/prepare.rs`), 시작 보호 crash·NAS 영속성([tech-debt](tech-debt.md)). 측정 뒤에만 연다: 파일 쌍 판정 재사용, 영향 그룹만 재구성, `build_clusters` 증분화, `task_queue` 메모리 큐화, 패스 사이 Level-1 색인 유지(상주 메모리 1만 파일 약 100 MB, 추정) |
| HDD·NAS 읽기 제어 | NAS | `Unknown` 저장장치 동시 읽기 2~4로 시작해 적응 gate, gate 키를 스캔 루트 단위로, HDD 파일 단위 순차 읽기, 수동 상한. 지연 기반 상한(Gradient 계열) 비교 |
| Level-1 실제 규모 | 2~3만 파일 | 상위 후보 경쟁으로 복사 후보가 빠지는지(IVF vs exact, `EXACT_MAX_WINDOWS` 74,000 유지 여부) |
| GPU 디코드 손익분기 | 최신 NVIDIA·Intel VAAPI | `scripts/measure-decode-throughput.ps1`로 코덱별 GPU 처리량 > 같은 장비 CPU 동시 실행 처리량일 때만 사용. Linux NVDEC·Vulkan, HW 쪽 축소 후 다운로드, HW `-skip_frame noref` 적용 여부 포함 |
| 학습 추론 GPU | Intel iGPU(OpenVINO)·NVIDIA·AMD iGPU | CPU 대비 처리량 ≥ 1.3×, 프레임별 cosine ≥ 0.99. OpenVINO 성능 힌트·모델 캐시·FP16은 장치별 기본값으로만. 2026-12-23 Radeon 780M: Windows ML 런타임(ORT 1.28.3) DirectML은 점검 제한(120초)에 걸려 DirectML 빌드 1.24.4로 교체, 그 런타임으로 점검 통과(2.5초). 남은 측정: 교체된 제품 빌드로 780M GPU 점검과 GPU ON/OFF 실제 분석 시간 |
| 학습 분석 기본값 ON | 1만+ 파일, 2~4 GiB 메모리 제한 | IVF 정확도(새 오탐 0), 처음 검사 시간·피크 RSS, OOM 없음, 백필·취소 누락 0. CPU 전용 장비 배율이 3× 넘으면 기본 OFF + 1-클릭 제안 |
| 흑백 전용 디코드 | `--enable-gray` FFmpeg 빌드 호스트 | 학습 OFF 디코드 단축 ≥ 5%, pHash 비트 동일, 빌드 재현성·고지문 |
| NAS Docker | Unraid | 재분석, `vainfo`·VAAPI 디코드, PC↔NAS 지문 비교 |

### 6. 의존성

절차와 월간 정리 자동화는 [commands.md](commands.md) "저장소 운영"을 따른다. 다음 Node.js LTS는 26 이상을 쓴다.

## 승인 대기 후보

측정해 볼 가치는 있지만 승인이 필요한 변경이다.

- DB 색인 추가(v005 마이그레이션, 2026-12-22 최적화 리뷰 S-03·S-04, 효과 5% 미만 추정).
- IVF 일괄 구축(S-02, 후보 집합이 바뀌어 평가 필요).
- 보호·우선 폴더: 지정 폴더 파일을 원본으로 우선하고 삭제에서 보호(설정·IPC·서버 삭제 검증·UI 설계 승인).
- reflink 대체: EXACT 파일을 btrfs·XFS·ReFS에서 블록 공유로 대체.
- 장기: 시간 요약 표현(TMK+PDQF)·학습 기반 복사 구간 탐지(TransVCL)는 같은 데이터로 짧은 클립 recall·처리량·모델 용량을 재기 전에는 올리지 않는다.

## 실행 순서

무거운 작업(cargo·FFmpeg 인코딩·인덱싱·평가·학습)은 PC 전체에서 하나만 돈다. 빌드 없는 일(계획·리뷰·라벨 추출 SQL)은 병렬로 한다. 순서: 1 → 2(2026-12-27 이후 Codex) → 3(학습 PC가 생기면) → 4·5(장비·데이터가 생기면).
