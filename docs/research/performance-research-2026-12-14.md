# dupesift 성능 개선 조사 — 2026-12-14

검토 기준은 로컬 `551b4004`다. 아래 실험의 dupesift 개선 폭은 측정하지 않았다. 과거 수치는 당시 조건의 비교 자료다. [성능 유지보수 규칙](../performance-maintenance.md)에 따라 같은 입력에서 오탐, 재현율, 속도, 자원 순으로 판정한다.

## 오탐과 재현율

### 1. 같은 스튜디오에서 촬영한 서로 다른 영상 구별

[2026-11-17 합성 평가](../plan.md#L45)에서 오탐 27건 중 23건이 같은 배경이었다. [미채택 기록](../rejected-attempts.md#L62)에 따르면 말하는 사람의 움직임 때문에 동일 장면이 연속되는 길이가 짧아서 정지 장면 감점의 효과가 없었다. [정밀 검사](../../crates/dupesift-matcher/src/learned_verify.rs)는 임베딩의 시간 차분도 이미 검사한다. 새로운 질문은 **어느 위치가 언제 바뀌었는지**가 추가 정보를 주는가이다.

[프레임 분할 영역의 시계열 매칭 연구](https://pure.kaist.ac.kr/en/publications/spatiotemporal-sequence-matching-for-efficient-video-copy-detecti/)와 [활동 구간 매칭 연구](https://www.sciencedirect.com/science/article/pii/S1047320310000957)에서 착안한 실험이다. 아래 격자 크기와 비교 절차는 프로젝트용 가설이다.

1. 먼저 현재 빌드의 오탐을 직접 일치한 쌍과 그룹 전이로만 연결된 쌍으로 나눈다. 직접 오탐을 만든 판정 단계와 해당 단계에서 실제로 쓸 수 있는 프레임을 확인한다.
2. 같은 배경의 직접 오탐과 정탐 대조군을 대상으로 평가용 축소 프레임을 4×4로 나눈다. 칸마다 인접 시점의 밝기 변화 절댓값 평균을 구하고 화면 전체의 공통 변화를 뺀다. 기존 정렬 시차 부근에서 두 영상의 변화 패턴이 반복해서 일치하는지 측정한다. 저동작·정지·정렬 불확실 쌍은 기존 판정을 유지한다.
3. 재인코딩, 좌우 반전, 자막, 화면 잘림, 슬라이드 영상에서 잃는 정탐을 별도 집계한다. 개발 세트에서 분리 가능성이 없으면 중단한다. 격자 비교 비용과 프레임을 다시 얻는 디코드·I/O 비용을 합산한다. 저장된 전역 임베딩만으로 공간 격자를 복원할 수 없으므로 초기 실험은 평가용 추출물로 제한한다.

### 2. 분할 화면 속 원본 영상 검색

[Wang 등, 2023, 2절](https://arxiv.org/pdf/2305.12361)과 [저자 구현](https://github.com/FeipengMa6/VSC22-Submission)은 한 프레임 안에서 나란히 배치된 여러 영상을 분리한다. dupesift에서는 편집되지 않은 원본끼리도 검색해야 하므로 논문의 미편집 영상 제외 전략은 적용하지 않는다.

1. 현재 미탐 중 좌우·상하 분할 영상 비중과 [학습 창 후보 생성](../../crates/dupesift-matcher/src/learned.rs)에서 탈락한 비율을 먼저 센다. 합성 양성에는 좌우 50:50, 상하 70:30과 원본 위치 교환을 넣는다. 음성에는 고정 로고, 동일한 대화창 테두리, 서로 다른 화상 회의를 넣는다.
2. 정답 경계로 자른 경우의 회수 가능 건수를 먼저 잰다. 회수 가능성이 보일 때만 여러 표본에서 동일 위치의 경계가 지속되는 경우에 한해 추가 영역을 추출한다. 원래 전체 화면 검색 결과는 보존한다. 추가 후보는 같은 영역에서 이어지는 시간 증거를 검증하고 부분 일치로만 평가한다.
3. 전체 화면만 검색할 때와 비교해 원본 쌍별 신규 오탐, 후보 단계 재현율, 최종 재현율, [VCSL 구간 겹침 평가](https://github.com/alipay/VCSL), 추가 추론 횟수, 색인 바이트와 최대 메모리를 기록한다. 공통 테두리로 인한 오탐이나 전체 중복으로의 잘못된 승격이 나오면 보류한다.

### 기존 제안과의 차이 및 판정 절차

[Meta VSC 기준선](https://github.com/facebookresearch/vsc2022/blob/main/docs/baseline.md)에서 점수 정규화는 유용했지만 [로컬 재평가](../rejected-attempts.md#L38)에서는 CSLS가 VCDB 정탐을 328~602건 잃었고 TN 정렬 단독은 합성 오탐을 27건에서 65건으로 늘렸다. 전역 임계값이나 정렬기를 바꾸는 실험은 후순위다.

합성 개발 세트에서만 임계값을 조정한 후 원본 영상 단위로 분리한 홀드아웃과 VCSL·FIVR·VCDB에서 확인한다. 기존 오탐이 사라져 신규 오탐이 가려지지 않도록 추가·제거된 쌍을 각각 보고한다. 학습 분석 켜짐과 꺼짐을 분리하고 전체 재구축과 증분 결과의 일치도 확인한다. 제품 지문이나 DB를 바꾸기 전 별도 승인과 버전 검토가 필요하다.

## 속도와 하드웨어 부담

### 3. 정밀 검사에서 추론과 디코드의 대기 방향 구분

[기존 프로파일](../rejected-attempts.md#L34)에서 학습 ON, WorkerLimit=1일 때 유효 시간 중 ONNX CPU 추론 비중은 합성 77.9%, VCSL 86.0%, FIVR 82.9%였다. 다른 [VCDB 단일 워커 실험](../rejected-attempts.md#L36)에서 후보 검색은 0.67%였다. 두 실험을 합산하지 않는다. 현재 병렬 설정에서 [split_decode.rs](../../crates/dupesift-daemon/src/indexing/split_decode.rs)의 dupesift_profile 로그로 다시 분해한다.

- 디코드 종료 뒤 추론 대기가 길면 추론을 먼저 개선한다. 예를 들어 전체 시간의 80%를 차지하며 다른 작업과 겹치지 않는 추론이 1.5배 빨라지면 전체 시간은 0.2 + 0.8 / 1.5 ≈ 0.733배다. 26.7% 단축은 계산 예시다. 실제 파이프라인은 겹치는 시간을 제외해야 한다.
- 반대로 추론 큐가 비고 디코드를 기다리면 [단일 HDD의 잔여 CPU 예산 실험](../tech-debt.md#L25)을 진행한다. 학습 ON의 고정 입력 스레드 2개와 기존 video_decode_threads() 정책을 비교한다. 필터와 출력 스레드는 고정한다. 학습 OFF에는 이미 정책이 적용되어 있다. 디코더별 [FFmpeg 스레드 동작](https://ffmpeg.org/ffmpeg-codecs.html#Codec-Options)을 확인하고 프레임 PTS·지문·오류·최대 메모리도 대조한다.
- 전체 시간 단축 상한 5% 미만인 속도 실험은 중단한다. 대규모 라이브러리에서 후보 검색 비중이 커지면 실제 창 분포로 재검토한다.

### 4. 양자화 인식 학습으로 정밀 검사 가속 가능성 확인

[기존 학습 후 INT8 변환](../rejected-attempts.md#L20)은 Ryzen 5 5600G에서 합성·VCSL·FIVR 전체 시간을 각각 38%·35%·27% 줄였지만 VCSL 정탐이 144/151에서 143/151로 감소했다. 재채점 시 임계값 조절만으로 오탐과 재현율을 동시에 유지하지 못했다. 이 결과는 새 학습 방식의 예상치로 쓰지 않는다.

[Jacob 등, CVPR 2018](https://openaccess.thecvf.com/content_cvpr_2018/papers/Jacob_Quantization_and_Training_CVPR_2018_paper.pdf)과 [ONNX Runtime 양자화 지침](https://onnxruntime.ai/docs/performance/model-optimizations/quantization.html)에 따라 [현재 증류 학습](../../scripts/distill/train.py)의 코사인·표본 간 유사도 손실을 유지하고 학습 중 정수 반올림과 값 제한을 모사한다. FP32 추가 학습 대조군과 같은 데이터·학습량을 사용한다. AVX2와 VNNI 지원 CPU를 분리한다. 초기 선별에는 FP32 대비 임베딩 코사인 평균 0.99와 하위 1% 분포를 쓰되 채택은 최종 쌍별 오탐과 재현율로 판정한다. 학습·평가 데이터 중복을 확인하고 기존 임베딩과 새 임베딩을 섞지 않는다.

### 5. 추론 스레드 대기 중 CPU 소비 줄이기

[현재 세션](../../crates/dupesift-daemon/src/precise/runtime.rs#L398)은 연산 내부와 연산 간 스레드 수를 지정한다. [ORT 공식 문서](https://onnxruntime.ai/docs/performance/tune-performance/threading.html)와 [설정 키 원본](https://github.com/microsoft/onnxruntime/blob/main/include/onnxruntime/core/session/onnxruntime_session_options_config_keys.h)에 따르면 다음 작업을 기다리며 반복 확인하는 시간을 줄이면 CPU 사용을 줄일 수 있으나 응답 지연이 커질 수 있다.

CPU 세션에서 intra_threads ≥ 2일 때 세션 수와 배치를 고정하고 기본값과 session.intra_op.allow_spinning=0을 비교한다. [번들 런타임](../../vendor/onnxruntime/MANIFEST.toml)별 지원 여부를 확인한 뒤 짧은 spin_duration_us를 세 번째 조건으로 둔다. 연속 추론과 간헐적 증분 작업을 분리한다. CPU 사용률이 내려가도 처리 시간이 길어져 파일당 에너지가 증가하면 절전 효과로 인정하지 않는다.

### 6. 백그라운드 검사와 전경 작업의 경합 줄이기

- Windows 11에서는 [EcoQoS](https://learn.microsoft.com/en-us/windows/win32/procthread/quality-of-service)를 백그라운드 FFmpeg 자식에만 적용하는 실험을 한다. 서버 전체에 적용하면 UI 요청도 느려질 수 있다. 같은 영상 재생 작업에서 프레임 드롭, UI p95 지연, 완료 시간과 에너지를 잰다.
- Linux·Unraid에서는 [커널 PSI](https://docs.kernel.org/accounting/psi.html)의 io.pressure와 memory.pressure를 우선 기록만 한다. cgroup v2 사용 가능 시 컨테이너와 호스트를 구분한다. 압력 상승과 UI 지연이 동반되고 슬롯을 낮춘 대조군에서 개선될 때만 [기존 제어기](../../crates/dupesift-daemon/src/throttle.rs)에 반영한다. 지속적인 압력에서 한 단계 줄이고 회복을 확인한 뒤 복귀한다. 미지원 환경은 기존 정책을 유지한다.

## 비교 기록

동일 빌드 조건과 입력으로 최초 전체 검사와 증분을 따로 측정한다. 동일 장치에서 A/B 순서를 교차해 최소 3쌍의 중앙값과 범위를 기록하는 방안을 권한다. 각 실험은 한 번에 한 요인만 바꾼다. CPU·GPU, 저장장치, 캐시 상태, 워커 수, 학습 여부, 모델·런타임 버전을 남긴다.

| 판단 순서 | 지표 | 보류 조건 |
| --- | --- | --- |
| 오탐 | 새로 생긴 쌍, 사라진 쌍, 전이 오탐, 부분→전체 오분류 | 새 오탐의 원인이 확인되지 않음 |
| 정확성 | 후보·최종 재현율, 구간 겹침, 변환별 미탐 | 특정 유형의 손실을 평균이 가림 |
| 속도 | 전체 벽시각, 영상 1시간당 처리 시간, UI p95 | 측정 편차 이내이거나 응답성 악화 |
| 부담 | 부모·자식 CPU 사이클, 최대 commit/RSS·VRAM, 디스크 읽기, 전력계가 있으면 Wh/영상 1시간 | 자원 상한 초과, 오류·취소 지연 증가 |

Windows CPU는 [프로젝트 계측 규칙](../performance-maintenance.md)에 따라 QueryProcessCycleTime과 PDH를 사용한다. 사이클은 에너지와 구분한다. 실행 중 실패·취소된 파일까지 집계해 일을 덜 수행한 결과가 가속으로 보이지 않게 한다.
