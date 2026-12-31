# FFmpeg 입력 대기 분리 실험

2026-12-31, RTX 5070 Ti, 7800X3D, Windows, HDD. 제품 FP32와 [동일한 합성 자료](../README.md)를 사용했다. 신규 FP와 손실 TP를 먼저 비교했다. 제품 기본값은 그대로 유지한다.

## 소프트웨어 디코드

| 서버 / GPU 배치 | 자료 | 디코드 2스레드 → 4스레드 첫 idle 평균 초 | 단축률 | FFmpeg 읽기 합 평균 초 | 작업 최대 commit 평균 MiB |
|---|---|---:|---:|---:|---:|
| 공개 511ffd77 / 16 | 격자 | 10.595 → 8.519 | 19.6% | 13.34 → 8.18 | 1695 → 1796 |
| 공개 511ffd77 / 16 | 도형 | 11.625 → 9.612 | 17.3% | 18.38 → 12.02 | 1500 → 1455 |
| 실험 25d07edf / 2 | 격자 | 10.771 → 9.046 | 16.0% | 13.87 → 8.11 | 1391 → 1488 |
| 실험 25d07edf / 2 | 도형 | 12.697 → 9.627 | 24.2% | 18.55 → 11.75 | 1385 → 1194 |

각 조건 2회, 총 16회. 격자 FP 84/420, 도형 FP 11/420, 각 TP 15/15로 쌍 변화 0. 기본 지문과 학습 pHash는 같았다. 배치 2는 저장 임베딩까지 같았다. 배치 16은 격자 edit12의 코드 한 바이트가 1만큼 달랐으며 두 스레드 설정에서 같은 두 변형이 모두 관측됐다. 결과 동일성은 [저장값 비교](identity.csv)와 [실행 표](stdfeed.csv) 참조.

제품 4스레드의 이득은 배치 2를 도입하지 않아도 재현됐다. 표본은 조건당 2회, idle 폴링은 1초 간격, 캐시는 비우지 않았다. 격자에서 제품 최대 commit 평균이 약 101MiB 증가했다. 실제 영상 및 CPU 추론·다중 디코드 경합 조건을 확인하기 전 전역 기본값 변경은 보류한다.

## 병목 구분

split_decode.rs의 ProfileReader는 FFmpeg stdout을 기다리는 시간을 기록한다. 병렬 파일의 합은 실제 경과 시간을 초과할 수 있다. 제품 2스레드에서 HEVC의 읽기 대기는 격자 8.07초, 도형 12.77초로 각 합의 60%, 69%였다. 큐에 RGB를 넣는 대기는 세트당 약 3ms였다.

[개별 FFmpeg 대조](isolate.csv)는 파일을 먼저 읽은 뒤 한 프로세스씩 정순·역순으로 측정했다. 표는 평균 ms다. copy는 압축 스트림 복사 후 null 출력, decode는 디코드 후 null 출력, split은 두 분기와 NUT stdout 읽기·해시까지 포함한다.

| 자료 | copy | decode 2 / 4 | split 2 / 4 |
|---|---:|---:|---:|
| 도형 orig07 HEVC 1080p 10비트 | 39 | 3914 / 2568 | 3917 / 2659 |
| 격자 orig12 HEVC 4K 10비트 | 26 | 1545 / 1026 | 1589 / 1055 |
| 도형 orig13 AV1 4K | 38 | 2464 / 1584 | 2623 / 1672 |

세 영상에서 split 출력 SHA-256은 스레드·반복 간 동일했다. 이 조건에서는 디코드가 주된 비용이다. 캐시가 비어 있는 HDD에서 임의 접근하는 경우는 미측정이다.

## 하드웨어 디코드와 AV1

배치 2, 디코드 2스레드, D3D11VA 장치 0(RTX 5070 Ti)에서 추가 4회 실행했다. 격자 12.656초, 도형 12.733초로 소프트웨어 4스레드보다 느렸다. 매회 표면 다운로드 재시도 6건, CPU 복귀 0건. 격자는 두 번 모두 FP 84→83이나 orig02–orig09, orig09–orig10이 신규 FP였다. edit05–orig03, orig02–orig03, orig03–orig05가 사라졌다. 도형 FP 및 두 세트 TP 변화는 없었다.

기본 지문은 그대로였고 각 세트에서 AV1 6편의 임베딩 및 그중 4편의 학습 pHash가 바뀌었다. [파일별 차이](diff.csv) 참조. 격자 orig03, orig09, orig04의 [독립 RGB 대조](av1.csv)에서 소프트웨어 noref만 다른 세 조건과 각각 20/20장이 달랐다. 소프트웨어 전체 디코드와 D3D11VA 두 조건은 같았다. 이는 해당 FFmpeg 경로의 표본 차이를 보여준다. 어느 표본 정책이 정답인지 또는 다른 디코더에서도 같은지까지 입증하지 않는다. 이 대조는 자동 다운로드 방식의 단일 RGB 분기를 사용했다. 하드웨어 디코드를 일괄 활성화하지 않는다.

## 재현

- 새 DB, 정밀 ON, DirectML, exact, 3세션, WorkerLimit 6, full. 평가 환경에 RUST_LOG=info,dupesift_profile=info 및 DUPESIFT_PRECISE_EVAL=split_decode_threads=4 또는 2를 지정한다. 공개 서버 예시는 아래와 같다.
- scripts/dev-env.ps1 eval -ArtifactId synth-511ffd77 -ScorerArtifactId synth-511ffd77 -Corpus syn1 -RunId stdfeed-1-4-a -Precise -PreciseSessions 3 -WorkerLimit 6 -ThrottleMode full -GpuInference
- syn1은 격자, syn2는 도형. 배치 2는 [이전 실험](../reuse/README.md)의 B 설정과 reuse-511-1을 사용하고 RunId 접두사를 feed로 바꾼다. 실행 순서는 배치 2에서 22 24 14 12 12 14 24 22, 제품에서 12 14 24 22 22 24 14 12다. 앞자리는 세트, 뒷자리는 스레드 수다. 각 조건의 첫 실행 a, 두 번째 b다.
- 하드웨어 대조만 평가용 set_settings 요청에 hwaccel_decode=true를 추가하고 DUPESIFT_HWACCEL_DEVICE=0을 지정했다. 순서는 2h 1h 1h 2h다. 실험 후 평가 스크립트를 원복했다.
- 저장소 루트에서 이 폴더의 feed.py에 자료 상위 디렉터리와 feed 또는 stdfeed를 전달한다. diff.py는 자료 상위 디렉터리만, identity.py는 인자 없이 실행한다. isolate.py와 av1.py에는 번들 FFmpeg 실행 파일 및 자료 상위 디렉터리를 차례대로 전달한다. [실험 서버 표](feed.csv)의 phash_changed는 학습 pHash 또는 표본 수가 달라진 파일 수다.
