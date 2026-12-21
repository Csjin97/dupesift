# 첫 검사에서 디코드 시간을 줄이는 다른 방법

2026-11-23. 대상은 표준·철저 검사의 첫 시각 지문 추출이다. 현재 FFmpeg는 참조되지 않는 프레임을 건너뛰고, 시간 격자에서 표본을 선택한 뒤 원본 해상도의 흑백 영상을 내보낸다. GPU 경로도 표본 선택 뒤에 다운로드한다. 아래 실험의 비교 기준은 이 제품 경로다. [표본 선택 코드](../../crates/dupesift-parser/src/fallback/uniform_stream.rs) · [기존 기각 실험](../rejected-attempts.md)

## 1. 서로 다른 파일을 CPU와 GPU에 분담

PRESTO 연구진은 입력 영상에 따라 CPU 소프트웨어 디코더와 GPU 하드웨어 디코더에 전처리 작업을 분배했다. 선택적 디코드와 GPU 메모리 관리까지 결합한 영상 AI 추론 실험이라 논문의 종단 간 배수를 파일 분담만의 효과로 쓸 수 없다. dupesift에 가져올 아이디어는 CPU가 다른 파일을 처리하는 동안 GPU가 지원하는 H.264 파일 한 편을 맡는 것이다. 현재 인덱서는 각 파일에서 공통 하드웨어 가속 설정을 조회한다. [PRESTO 논문 §4](https://ina.kaist.ac.kr/assets/bibliography/Presto.pdf) · [인덱서 디코드 호출](../../crates/dupesift-daemon/src/indexing/decode.rs)

GT 640의 기존 H.264 단독 측정은 CPU 6개 동시 처리 0.45파일/초, GPU 0.067파일/초였다. CPU 처리량이 그대로이고 GPU 한 대가 기존 처리량을 전부 더할 수 있다고 가정한 산술 예시는 0.517파일/초다. 같은 양의 디코드 작업을 끝내는 시간으로 환산하면 약 13% 단축이다. CPU 사용, 파일 읽기, 필터와 후처리가 겹치는 실환경에서는 더 적거나 역효과일 수 있다. 이 계산은 자원을 추가로 쓰는 경우이며, 고정된 6개 슬롯에서 1개를 GPU에 배정하는 효과는 별도로 재야 한다. [GT 640 실측](../rejected-attempts.md) · [제품 디코드 동시성 실험](../test-runs/20261120-decode-conc.md)

첫 비교는 같은 총 슬롯에서 CPU 전용과 GPU 하나를 포함한 조합의 완료 파일/분이다. GPU 표본이 CPU 기준과 일치하는지 먼저 대조하고, 저장장치별 동시성 제한을 유지한다. GPU 한 슬롯을 추가하는 경우는 자원 예산이 다른 실험으로 기록한다. 실제 첫 검사 시간과 피크 메모리를 함께 확인한다. 혼합 모드 처리량은 이번 조사에서 측정하지 않았다. [측정 규칙](../performance-maintenance.md)

## 2. 리먹스 사본의 시각 분석 재사용

리먹스는 압축 영상은 그대로 두고 컨테이너를 바꾸는 작업이다. 오디오 트랙만 교체하는 경우에도 같은 압축 영상이 남을 수 있다. 기존 인덱서는 전체 파일 해시가 같은 쌍에서 지문을 재사용한다. FFmpeg의 `-map 0:v:0 -c:v copy -f streamhash -`는 첫 영상 스트림의 압축 패킷 내용을 픽셀 복원 없이 해시하므로, 기존 파일 해시가 다른 쌍에서도 후보를 찾을 수 있다. 해시에는 표시 시각이 들어가지 않는다. [기존 재사용 경로](../../crates/dupesift-daemon/src/indexing/mod.rs) · [FFmpeg streamhash 문서](https://ffmpeg.org/ffmpeg-formats.html#streamhash) · [해시 구현](https://github.com/FFmpeg/FFmpeg/blob/master/libavformat/hashenc.c)

번들 FFmpeg로 합성 코퍼스의 Big Buck Bunny 640×360 H.264 MP4와 리먹스 MKV 한 쌍을 확인했다. 전체 영상 패킷의 SHA-256은 같았다. 첫 네 패킷의 표시 시각(초)은 MP4가 0, 0.041667, 0.083333, 0.125000, MKV가 0, 0.042000, 0.083000, 0.125000이었다. 이어 제품의 CPU 디코드 옵션과 표본 필터로 앞 6초를 확인했다. 두 파일에서 선택된 시각은 모두 0·1·2·3·4·5초였고, 여섯 흑백 프레임의 SHA-256 앞 12자리도 각각 일치했다. 영상 전체의 표본과 최종 지문은 검증하지 않았다. [패킷 검사 도구](https://ffmpeg.org/ffprobe-all.html) · [제품 표본 필터](../../crates/dupesift-parser/src/fallback/uniform_stream.rs)

제품 후보로 삼으려면 패킷 경계와 순서, 코덱 초기화 정보, 회전·색상 등 디코드에 영향을 주는 메타데이터, 표본 예산 및 실제 선택되는 프레임과 시각이 호환되는 쌍만 인정해야 한다. 오디오 분석과 파일 단위 EXACT 판정은 각각 수행한다. 분기·DB 설계에 앞서 대표 라이브러리에서 **재사용 가능한 파일의 디코드 시간 합계에서 후보 확인을 위한 추가 읽기·해싱 시간을 뺀 값**부터 구한다. 후보가 드문 HDD 라이브러리에서는 한 번 더 읽는 비용이 더 클 수 있다. [표시 시각과 부가 정보 조회](https://ffmpeg.org/ffprobe-all.html) · [프로젝트 채택 기준](../performance-maintenance.md)

## 3. HEVC 표본에 필요한 참조 프레임만 복원

NVIDIA ACCV-Lab의 on-demand video decoder는 한 GOP(키프레임에서 시작하는 영상 묶음) 안에서 목표 프레임 복원에 필요한 참조 관계를 CPU에서 만들고, GPU에는 필요한 프레임만 디코드하도록 전달한다. 공개 구현의 참조 그래프 옵션은 기본값이 꺼져 있고 HEVC 입력에 적용된다. 기존 프로젝트 조사에 있던 아이디어를 구현 수준에서 비교할 수 있는 참고 소스다. [NVIDIA GitHub 예제 §3.3.4](https://github.com/NVIDIA/ACCV-Lab/blob/main/packages/on_demand_video_decoder/docs/sample.md#334-gop-dependency-graph-optimization) · [제품의 선행 조사](scan-performance-2026-11-21.md)

검증 분모는 1초마다 단순 seek한 경로나 매 프레임을 복원하는 디코더가 아니라 현재의 `-skip_frame noref` 경로다. HEVC가 많은 장비에서 실제 1초 표본들을 한꺼번에 요청했을 때 추가로 생략되는 복원량, 그래프 생성 시간, 총 처리 시간을 함께 잰다. 표시 시각과 흑백 바이트는 B프레임·open GOP·가변 프레임률에서도 일치해야 한다. GT 640은 HEVC 하드웨어 디코드를 지원하지 않아 이 GPU에서의 후보로 삼지 않는다. [NVIDIA 구현 설명](https://github.com/NVIDIA/ACCV-Lab/tree/main/packages/on_demand_video_decoder) · [기존 장비 결과](../rejected-attempts.md)

## 번들에서 확인한 H.264 CPU 옵션

FFmpeg H.264 소프트웨어 디코더에는 `AV_CODEC_FLAG_GRAY`가 설정되면 일부 색차 복원 연산을 건너뛰는 분기가 있다. GPU에서 복원한 뒤 흑백으로 바꾸는 방식과 적용 위치가 다르다. Windows 번들 `n9.0.1-11-ge47273f4d9-20260831`의 빌드 옵션에 `--enable-gray`가 없었다. VCSL H.264 영상에서 `-flags:v +gray`로 한 프레임을 열자 `gray decoding requested but not enabled at configuration time` 경고와 함께 성공 코드 0이 반환됐다. 이 번들에서 플래그만 켜는 속도 실험은 후보에서 제외한다. 별도 빌드를 고려할 경우 FFmpeg는 이 설정에 따른 컬러 경로 비용도 명시하므로 정밀 검사의 RGB 처리까지 비교해야 한다. [H.264 복원 분기](https://github.com/FFmpeg/FFmpeg/blob/master/libavcodec/h264_mb.c) · [빌드 설정](https://github.com/FFmpeg/FFmpeg/blob/master/configure) · [경고 구현](https://github.com/FFmpeg/FFmpeg/blob/master/libavcodec/decode.c)
