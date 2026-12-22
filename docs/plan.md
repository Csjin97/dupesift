# 프로젝트 계획

dupesift의 남은 큰 계획이다. 끝난 일은 `git log`, 개별 작업의 단계별 계획은 착수할 때 `docs/superpowers/plans/`에 쓴다(AGENTS.md "작업"). 버린 시도는 [rejected-attempts.md](rejected-attempts.md), 미해결 결함은 [tech-debt.md](tech-debt.md), 측정 방법은 [performance-maintenance.md](performance-maintenance.md)에 있다.

## 목표

1. **실제 사용자 라이브러리에서 오탐을 늘리지 않고 정확도를 올린다.** 테스트 코퍼스 수치가 아니라 튜닝에 쓰지 않은 데이터에서 확인한다. 사용자가 보고한 "같은 배경·같은 인물의 다른 영상" 오탐을 없앤다.
2.  **전체 검사 시간을 줄인다.** 기본 경로는 파일당 처리 시간의 약 90%가 FFmpeg 디코드(읽기 대기)다(2026-12-06 VCSL·FIVR). 정밀 검사는 파일당 추출 시간이 따로 크다(4번).
3. **큰 라이브러리( ex: 1만 파일 이상 ·Unraid/NAS·분석 중 UI 사용)에서 느려지거나 멈추지 않게 한다.**

채택은 오탐 → 정확도 → 속도 → 자원 순으로 판단한다(AGENTS.md "채택은 측정으로"). EXACT는 전체 내용 해시가 같을 때만 판정한다.

## 현재 상태 (2026-12-21)

현재 버전 값은 소스가 정본이다: 배포 태그(`git tag`), 지문 `FORMAT_VERSION`(`crates/dupesift-fingerprint/src/format.rs`), DB 스키마(`crates/dupesift-db/src/schema/`), IPC `PROTOCOL_VERSION`(`crates/dupesift-ipc/src/protocol.rs`).

- 배포 규칙: DB 변경은 마이그레이션, 지문 계산 변경은 `FORMAT_VERSION`과 rebuild, 매칭 규칙 변경은 파생 색인 버전 상향(partial은 `partial/durable.rs` `params_fingerprint`의 버전 문자열을 올린다).
- 설정: 검사 강도 단계는 없어졌다. 기본 pHash 검사(exact·재인코딩·부분 클립)는 항상 돌고, **심층 분석**(`learned_analysis_enabled`, 기본 꺼짐)이 같은 패스에서 학습 특징을 뽑는다. GPU 추론(`gpu_inference`)은 별도 opt-in이며 별도 프로세스 검사를 통과해야 쓴다.
- 평가 체계(옛 0번)와 임계값 없는 결함 수정(옛 1번), recall 개선(옛 3번)은 끝났다: 유형별 합성 코퍼스 v2(소리 포함)·개발/홀드아웃·5-fold, VCSL·FIVR 분할, VCDB 외부 홀드아웃, 같은 장면 수·EXACT 쌍둥이 수정, crop85/70 partial·레터박스.
- 심층 분석(당시 이름 정밀 검사: 학습 서술자 + Level-1 창 색인 + AUD2 오디오 경로 A)이 2026-11-18에 채택됐다([설계](design/precise-scan.md), [게이트](research/precise-adoption-eval-2026-11.md) 9절). 이후 학생 모델 교체와 단일 패스로 비용이 줄었다(4번). 채택 당시 기본 thorough → 정밀:
  - 합성 v2: 오탐 27 → 27(새 오탐 0), Clip 176 → 180/180, 최악 폴드 88.2% → 100%.
  - VCSL: 오탐 0, 129 → 141/151. FIVR: 오탐 0, ND 6 → 7/7, DS 5 → 7/34.
  - VCDB(528편, 1회): 오탐 0, recall 39.3% → 49.5%.
  - 비용: 1세션 추출 파일당 약 26초(VCDB 528편 3.87시간), VCDB Level-1 패스 475초, 피크 메모리 0.75~1.28GB.
- 처음 검사(기본 경로): CPU 디코드 쪽 후보와 지문 계산 최적화는 끝났다. GPU 디코드는 GT 640의 `-skip_loop_filter all`이 추가된 옛 도구 인자 측정에서 CPU보다 느렸으므로 현재 제품 인자로 재측정하기 전에는 결론으로 갱신하지 않는다([rejected-attempts](rejected-attempts.md)).
- 판정 개선 라운드(2026-12-18~21, algo2~algo11·renewal1·renewal2·long1, 커밋 메시지 `eval:`에 코퍼스별 수치): 반복·에피소드 경계 억제, 공간 합성(오버레이·분할·격자) 검증, 시간 왜곡 격자, 공통 오프닝 오디오 거부, 정적 짧은 장면 정렬 확인 등을 공통 판정 지점(부분 일치 오디오·시간 게이트)에 모았다. 채점기 truth1(`eval.rs`)이 합성 오탐을 **진짜 오탐**(원본 시간 교집합 0)과 **짧은 공유**로 나눈다.
  - 진짜 오탐: footage60(같은 원본의 인접 샷, 651건, 진행 중)을 빼고 전 합성 코퍼스 0. Dup·Clip recall은 줄지 않았다.
  - 실영상(학습 ON): VCSL 145/151, FIVR ND 7/7·DS 9/34, 두 데이터 모두 오탐 0.
- 처음 검사 속도: 늦은 오디오 경합 수정과 큰 파일 먼저 스케줄링(speed1, VCSL OFF 활성 벽시각 26.06 → 22.75초). 남은 시간은 디코드와 학습 추론이 대부분이다(opt1 시간 분해: 매칭 패스 합 0.06~2.89%, DB 트랜잭션 0.05~1.49%).
- GPU(gpu1): 장치 검사가 3배치+단일 프레임을 CPU와 비교하고, 실패하면 CPU 대체를 기록해 세션을 섞지 않는다. GT 640에서 D3D11VA 지문 일치는 통과, DirectML 추론은 Add 연산에서 실패해 CPU로 돈다. 최신 GPU·NAS는 미측정.
- UI: Linear Slate·Soft Midnight 리뉴얼, Ctrl+K 명령 팔레트, 일괄 정리 정책 미리보기·그룹 제외, 모바일 하단 내비게이션([DESIGN](../DESIGN.md)).
- 배포: 2026-12-21부터 공개 저장소에서 CI·릴리스·Docker가 돈다(첫 공개 릴리스 v0.6.7). 공개 저장소에는 개발 히스토리 대신 스냅샷 커밋만 올린다. 개발 히스토리는 로컬 저장소에만 있다(v0.6.6까지의 보관 저장소는 삭제).
- 이 PC: NVIDIA GT 640. NAS·Unraid·2만 파일 실제 라이브러리는 없다.

## 우선순위


| 순서  | 항목                                 | 선행                  | 완료 기준                                                                      |
| --- | ---------------------------------- | ------------------- | -------------------------------------------------------------------------- |
| 2   | [같은 배경·같은 인물 오탐](#2-같은-배경같은-인물-오탐) | 실제 라벨(5번)           | 합성 `same_background_neg` 오탐 23 감소, Dup·Clip recall 하락 0, VCSL·FIVR 오탐 증가 0 |
| 4   | [정밀 검사 후속](#4-정밀-검사-후속)            | 없음                  | 항목별 같은 조건 A/B: 오탐 증가 0, recall 하락 0, 그다음 속도·자원                             |
| 5   | [실제 라이브러리 재분석](#5-실제-라이브러리-재분석)    | 사용자 실제 라이브러리        | rebuild 흐름·판단·삭제 이력 보존 확인과 실제 규모 처음 검사 시간 기록                               |
| 6   | [운영 장비 검증](#6-운영-장비-검증)            | NAS·Unraid·2\~3만 파일 | 항목마다 측정 결과와 판단 기록                                                          |
| 7   | [의존성](#7-의존성)                      |                     | 정기 갱신                                                                  |


## 2. 같은 배경·같은 인물 오탐

2026-11-11 사용자 보고. [작업 계획](superpowers/plans/2026-11-16-same-background-fp.md) 1~3단계 완료, 4단계(실제 라벨 교차 확인)만 남았다. CC-BY 대담 오탐 코퍼스의 원인 분해는 [fp-decomp](research/fp-decomp-2026-11.md).

- 기각: MPEG-7 `signature`(FFmpeg GPL 전용), 화면 디테일 품질 점수(무늬 많은 정지 배경에서 높음). [조사](research/audio-veto-frame-quality-2026-11.md).
- Status (2026-11-17, baseline v2: 27 synthetic FPs, same_background 23/243): static-run damping, visual separability (edge, center crop, offset share, IDF all reversed or overlapping) and the aligned audio veto all failed to remove FPs without losing TPs, and none was adopted. Details are in [rejected-attempts](rejected-attempts.md) and the vault note `dupesift/03-Benchmarks/2026-11-Same-Background-FP-and-Audio-Veto`. Two consecutive segments of the same speaker in the same studio look more alike than real copies do, so visual fingerprints cannot separate them. The precise scan added no FP here but removed none either (still 23).
- 2026-12-16: 정적 배경 의심 쌍에만 오디오로 확인하는 조건부 게이트(`audio_gate.rs`)를 채택했다. 학습 ON 실제 대담 코퍼스 오탐 96 → 21, 재현율·다른 코퍼스 오탐 같음. 대가는 고정 카메라에서 음성·음악을 통째로 바꾼 사본 손실(`audio_dub` Dup 66 → 54, Clip 60 → 44, 사용자 수용). 오디오가 없으면 판정하지 않아 학습 OFF에서는 효과가 없다. 수치는 [B0 계획](superpowers/plans/2026-12-15-qat-int8-hard-negative-training.md) "2026-12-16 병합".
- Remaining: (1) once real user labels exist (item 5), consider showing these pairs at a lower confidence grade ("similar video, possibly same series") instead of removing them; (2) done 2026-12-17: the 2 transitive talk near FPs survived through the near dense-core exemption (shared neighbors = the original and its re-encodes). The static-background audio gate now vetoes that exemption: talk FPs 21 → 19, hard 317 → 292, Dup and Clip recall unchanged. Dropping or narrowing the exemption, and a duration-ratio witness filter, were rejected ([rejected-attempts](rejected-attempts.md)); (3) a low-motion share of 100% removes only 4 FPs with 0 TP loss, too small to pursue alone; (4) tested 2026-12-17: temporal alignment with the shorter side's count changes nothing (talk FP 21 → 21); the other 7 near FPs are direct static-background matches that stay in order at one offset; (5) 2026-12-21: the unified partial audio/time gate (renewal1) and the algo11 silent-motion/scene checks bring talk FPs to 0 and p3_2 to 0 with recall unchanged. Item (1) remains for real labels.

## 4. 정밀 검사 후속

채택된 정밀 검사([설계](design/precise-scan.md), [오디오 경로](design/precise-audio-route.md))의 남은 일이다. 결정 근거와 기각 목록은 설계 문서와 [rejected-attempts](rejected-attempts.md)에 있다.

- **추출 속도**(최우선): 2026-11-28 증류 학생 모델(`student_medium256_ep30_v1`, MobileNetV4-Conv-Medium 256px, 30.7 MB, `theta=0.70`/`audio_boost=0.63`, `sscd_pca128_v2` 재사용)으로 제품 교체 완료([평가](research/student-swap-eval-2026-11-28.md)): 4개 코퍼스 새 오탐 0, 재현율 유지·향상(VCSL +1, FIVR DS +2, VCDB +210 TP), 전체 시간 4.0~4.6배 단축(추론 6.6~6.8배, VCDB 3시간 50분 → 57분), 피크 메모리 27~45% 감소, 모델 크기 69% 감소. 2026-11-30 단일 패스 파이프라인 병합(파일당 FFmpeg 한 번, `-skip_frame noref`로 pHash·학습 프레임·Chromaprint 동시 출력, 별도 추출 패스 제거, 설정은 "학습 분석" 켜기·끄기, `FORMAT_VERSION` 3): 학습 ON에서 4개 코퍼스 오탐 0 증가·재현율 유지·향상(VCDB 3,034/5,612), 시간 −10~−18%, 읽기 −10~−30%([설계](design/precise-scan.md)). `-skip_loop_filter all`은 VCDB 재현율 −1.3%p로 기각해 학습 OFF 처음 검사가 H.264에서 30~55% 느려졌다. 학생 INT8은 PTQ(2026-12-06)·QAT(SSCD 교사, 2026-12-18)·제품 교사 QAT(2026-12-18) 모두, 같은 배경 hard-negative 미세조정(2026-12-18)도 새 오탐 때문에 기각했다([rejected-attempts](rejected-attempts.md), [작업 계획](superpowers/plans/2026-12-15-qat-int8-hard-negative-training.md)). 남은 후보: 더 작은 학생 모델 증류(지문 형식 변경, 승인 필요), GPU 추론(6번). TN·DP·점수 정규화, 파일 간 배치 추론, HEVC 참조 그래프 디코드는 기각됐다([조사](research/single-pipeline-alternatives-2026-11-30.md), [성능 향상 방향](superpowers/plans/2026-12-05-perf-direction.md)).
- **Level-1 규모**: `EXACT_MAX_WINDOWS`(현재 값은 `learned_index.rs`)는 2026-11-20 크기별 곡선(1k·10k·30k·100k, 합성 분포)으로 정했다([측정](test-runs/20261120-level1-curve.md)): IVF가 1k부터 빠르고(0.8 vs 3.1초) exact 후보 누락 0. 2026-12-21 실제 영상 창 분포(파일당 약 35창)로 다시 재도 IVF의 복사 후보·검증 결과가 exact와 같고(후보 recall 99.8~99.91%, 10k 전수 18.0 vs 76.1초), 기준 아래 exact는 2초 미만이라 74,000을 유지한다([측정](test-runs/20261221-level1-real-curve.md)). 남은 확인은 실제 2~3만 파일 라이브러리에서 상위 후보 경쟁으로 복사 후보가 빠지는지다(벤치는 221개 시퀀스 재사용이라 10k부터 두 방식 모두 복사 후보 약 65%).
- **임계값 시작값**: 공통 오프닝 거부(`open3-80-65`의 0.80·0.65·3계열)는 시작값이다. pHash 부분 일치의 공유 오프닝 stop-list(`partial/opening.rs`: 3가족, 구성원은 구간의 75% 이상을 덮음, 같은 가족은 구간보다 10초 더 맞음(남은 정보 장면이 그보다 짧으면 그만큼))도 시작값이다(2026-12-16 hard 숨긴 정답 19 → 1, series2 숨긴 오탐 38 유지, `72eb560a`·`f12b4f84`). 실제 라벨(5번)이나 새 오탐이 나오면 다시 잰다.
- **오디오 실험**(필요가 보일 때만, 같은 배경 오탐용 조건부 거부 게이트는 2026-12-16 채택, 2번 참고): E3 결합 규칙(dub·music_swap·series_intro·same_background), E4 음성 구분력(Chromaprint vs 대역 에너지 해시 vs 태깅 임베딩), FIVR ND 10초 가드의 강한 오디오 예외. `codex/audio-veto` `c326ff0`의 추출 코드를 재사용할 수 있다.
- **Docker 이미지**: 정밀 검사 자산 포함 이미지는 CI에서 릴리스 태그로만 빌드된다. 첫 태그 빌드에서 모델 스테이징·Chromaprint 로그를 확인한다.

## 5. 실제 라이브러리 재분석

이 PC 실제 라이브러리를 현재 형식으로 다시 분석한다. 확인: rebuild 승인 흐름, 리뷰 판단·삭제 이력·설정·등록 폴더 보존, 실제 규모의 처음 검사 시간(정밀 검사 포함). 경로가 든 DB 사본은 저장소에 넣지 않고 집계만 남긴다.

- 사용자 리뷰 라벨: `review_decisions`를 경로 없이 추출하는 절차를 만들고, 사용자 오탐 회귀 세트로 쓴다(2번·4번 임계값 재검토의 근거).

## 6. 운영 장비 검증


| 항목                    | 내용                                                                                                                                                                                                                                              |
| --------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 파일이 늘수록 느려지는 현상       | 합성 3만 파일에서 그룹 발행기의 전용 읽기 연결로 분리 후 공유 풀 50 ms 이상 대기 0건, 폴더 통계 최대 588.7 → 2.3 ms. 서버 표본 피크는 656.0 → 727.1 MiB([전후 측정](test-runs/20261221-snapshot1.md)). 실제 라이브러리에서 스캔 중 서버·브라우저 메모리, 디코드·대기 시간과 느린 검색을 함께 확인한다. |
| 2\~3만 파일 partial LSH  | 상태 고점·처리량·UI 지연. 수십만 파일이면 테이블별 키를 파티션 밖에서 한 번 뽑는 안을 잰다.                                                                                                                                                                                         |
| 인덱싱·매칭 잠금 대기          | `matching_exec.rs` 배타 커밋과 `indexing/prepare.rs`의 잠금 구간 계측([tech-debt](tech-debt.md)).                                                                                                                                                           |
| 시작 보호·유지보수            | 단계별 crash·외부 교체·NAS 영속성([tech-debt](tech-debt.md)), 필수 백업과 공간 압축 분리([설계](design/startup-maintenance.md)).                                                                                                                                       |
| HDD·NAS 읽기 제어         | `Unknown` 저장장치도 동시 읽기 2\~4로 시작해 적응 gate로 늘리기, gate 키를 스캔 루트 단위로, HDD에서 파일 단위 순차 읽기, 수동 상한 설정. 지연 기반 상한(Netflix Gradient 계열)을 비교 후보로 둔다.                                                                                                         |
| NAS Docker            | 재분석, `vainfo`·VAAPI 디코드, 장치 목록 화면, PC↔NAS 지문 비교(CPU·GPU 조합).                                                                                                                                                                                    |
| GPU 디코드 손익분기          | 하드웨어 디코드가 처음 검사를 빠르게 하려면 GPU 처리량이 같은 장비의 CPU를 제품 동시 실행 수로 돌린 처리량보다 커야 한다(GT 640은 미달). 최신 NVIDIA·NAS Intel(VAAPI)에서 `scripts/measure-decode-throughput.ps1`로 재고, 넘으면 지문 동일성(`t9-parser-hwaccel`)·썸네일(`thumb_hwaccel_bench`)을 확인한 뒤 코덱별 사용을 판단한다. |
| 심층 분석 GPU 추론·기본값 ON·혼합 디코드·VNNI INT8 | 장비가 준비되면 [측정 계획](superpowers/plans/2026-12-01-learned-default-mixed-decode-measurement.md)대로 잰다: Intel 내장 GPU(OpenVINO, `/dev/dri`)·NVIDIA·최신 Windows GPU에서 학생 모델 추론 속도와 CPU와 같은 관계, 1만+ 파일·저메모리에서 심층 분석 기본값, CPU+GPU 혼합 디코드 손익분기(Linux NVDEC·Vulkan 포함), VNNI CPU INT8(QAT), GPU 추론 런타임 옵션(성능 힌트·모델 캐시·FP16), 흑백 전용 디코드 자체 FFmpeg 빌드. 디코드 동치성은 `t9-parser-hwaccel`·`t9-daemon-gpu`로 확인한다. 추론은 별도 프로세스에서 전체 3배치와 단일 프레임의 CPU 일치 및 정상 종료를 먼저 확인하고 장비별 평가를 통과해야 기본값을 바꾼다([설계](design/precise-scan.md) "GPU"). |
| Unraid 측정 뒤 판단할 보류 항목 | 세대 충돌로 버린 매칭 시간, 배타 대기, 그룹 재구성, DB 쓰기 p95·p99를 잰 뒤에만 연다: 파일 쌍 판정 재사용, 영향 그룹만 재구성, 매칭 패스의 전체 anti-join·`build_clusters` 증분화, `task_queue`의 메모리 큐화.                                                                                               |


## 7. 의존성

절차와 월간 정리 자동화는 [commands.md](commands.md) "저장소 운영"을 따른다.

- jsdom 31은 Node.js 24 계열에서 24.15.0 이상을 요구한다. 개발과 CI, Docker 프런트엔드 빌드의 기준선을 24.15로 올렸다. 다음 LTS는 Node.js 26 이상을 사용한다.

## 실행 순서와 병렬화

무거운 작업(cargo·FFmpeg 인코딩·인덱싱·평가)은 PC 전체에서 하나만 돈다.

- 빌드 없는 일(계획 작성, 리뷰 라벨 추출 SQL, 기존 DB 분석)은 무거운 작업과 병렬로 한다.
- 순서: 4번 추출 속도(계획 → 시간 분해 → 후보 A/B) → 4번 Level-1 규모 곡선 → 5번 실제 라이브러리가 생기면 2번 남은 항목과 4번 임계값 재검토.
- 성능 단계 계획: [2026-12-05 성능 향상 방향](superpowers/plans/2026-12-05-perf-direction.md)(기준선 재측정 완료, 학습 OFF 모드별 디코드 인자 기각 → 학습 ON 추론 줄이기 → 큰 라이브러리).

## 장기 후보

- 시간 요약 표현([TMK+PDQF](https://arxiv.org/pdf/1912.07745), BSD-3)과 학습 기반 복사 구간 탐지([TransVCL](https://arxiv.org/pdf/2211.13090))는 짧은 클립 recall·CPU 처리량·모델 용량을 같은 데이터로 재기 전에는 올리지 않는다.
- 보호·우선 폴더(사용자 승인 전 후보): 지정한 폴더의 파일을 원본으로 우선하고 수동·일괄 삭제에서 보호, 그 폴더가 포함된 그룹만 보는 필터(video-simili 잠긴 폴더, rmlint `//`·`-k`·`-m`). 설정·IPC·서버 삭제 검증·UI를 함께 바꾸는 설계 승인 필요.
- reflink로 바꾸기: EXACT 파일을 btrfs·XFS·ReFS에서 블록 공유로 대체. 지금의 하드·심볼릭 링크 대체보다 안전하지만 쓰이는 범위가 좁다.
