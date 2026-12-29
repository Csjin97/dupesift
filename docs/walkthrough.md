# 구현 확인 안내

이 문서는 현재 제품 경로를 확인하는 지도다. 문서와 코드가 다르면 호출자·구현·테스트를 확인하여 문서를 수정한다. 완료 이력과 과거 산출물은 `git log`에서 확인하며, 구현 여부만으로 성능 향상이나 실기기 검증 완료를 판단하지 않는다.

## 실제 제품 경로

| 영역 | 현재 구현 | 확인 위치 |
| --- | --- | --- |
| 제품 실행 | HTTP/RPC, 웹 UI와 엔진을 한 프로세스로 실행 | `crates/dupesift-server/src/main.rs`, `engine.rs`, `rpc.rs` |
| 탐색 | 디렉터리 체크포인트를 DB에 저장하고 파일 메타데이터를 배치 조회 | `crates/dupesift-daemon/src/watcher.rs`, `crates/dupesift-db/src/repo/scan_checkpoint.rs` |
| 읽기·해시 | 크기가 같은 파일이 있을 때만 빠른 해시(5구간), 같으면 전체 BLAKE3. 크기가 유일하면 해시용 읽기 없음 | `crates/dupesift-daemon/src/indexing/` |
| 분석·저장 | 준비 큐와 전용 저장 스레드 사용. 도착한 결과를 배치 저장하고 파일별 savepoint로 실패 격리 | `crates/dupesift-daemon/src/pipeline.rs`, `indexing/mod.rs` |
| 매칭 | 전용 스레드에서 계산. DB 반영 전 세대를 검증하고 충돌하면 재시도한다. 세대 충돌이 계속되면 배타 패스로, DB 잠금 경합이 계속되면 물러났다가 횟수 상한 뒤 다음 패스로 넘긴다 | `crates/dupesift-daemon/src/matching_exec.rs`, `crates/dupesift-db/src/connection.rs` |
| 후보 인덱스 | near의 영속 파생 색인, whole은 매칭 때마다 메모리에서 만드는 표본 키 posting(DB에는 `whole_index_files`만), partial은 메모리 LSH와 변경 파일 중심 판정 | `crates/dupesift-matcher/src/near.rs`, `whole.rs`, `partial/lsh.rs`, `partial/durable.rs` |
| 지문 저장 | 동일 바이트를 `fingerprint_blobs`에 공유하고 파일별 참조(`fingerprint_refs`)와 부분 분석 상태를 분리 | `crates/dupesift-db/src/schema/v001.sql`, `repo/fingerprints.rs` |
| 심층 분석(선택, `learned_analysis_enabled`) | 기본 검사와 같은 FFmpeg 디코드(단일 패스, `-skip_frame noref`)에서 학생 모델 임베딩·Chromaprint AUD3를 함께 뽑고, 인덱싱 뒤 Level-1 창 색인(exact/IVF) 후보를 정렬 검증해 `learned_relations`에 둔다. GPU 추론(`gpu_inference`)은 별도 opt-in이고 별도 프로세스 검사(`precise/gpu_probe.rs`)를 통과해야 쓴다 | `crates/dupesift-daemon/src/precise/`, `crates/dupesift-matcher/src/learned*.rs`, `audio.rs`, `schema/v002.sql`·`v003.sql`·`v007.sql`, [설계](design/precise-scan.md) |
| 진행률 | 작업·파일·부분 지문 변경을 트리거로 집계. 실패 분류·스킵 사유는 별도 조회. 대시보드 큰 퍼센트는 현재 검사 회차(`ScanPass`) 기준 | `crates/dupesift-daemon/src/bridge.rs`, `crates/dupesift-daemon/src/scan_pass.rs`, `crates/dupesift-db/src/repo/progress.rs` |
| 영상 디코드 | FFmpeg 균일 시간 표본으로 기본·부분 지문을 분석. 자체 H.264·HEVC 영상 디코더는 제거됨 | `crates/dupesift-daemon/src/indexing/` |

읽기·디코딩 워커는 전체 실행 예산을 공유한다. 저장 큐를 포함한 미완료 작업 수도 제한하며 단계별로 무제한 스레드나 결과를 만들지 않는다. 매칭과 저장이 함께 진행돼도 SQLite 쓰기 자체는 직렬화된다.

## 제품 기능과 구분할 모듈

- 초기 탐색과 수동 재스캔은 `ScanExecutor`와 디렉터리 체크포인트를 공유한다. 탐색 완료 시 폴더 통계를 저장하고, 수동 재스캔은 성공 후 실제 파일 부재를 확인하여 삭제 작업을 등록한다.
- 서버 시작의 설정 승격·삭제 복구는 `startup::prepare_database`가 맡는다. FFmpeg를 찾지 못하면 서버는 조회 가능한 `Degraded` 상태를 유지한다.

## 배포·검증의 기준

Docker 빌드 단계와 최종 런타임은 [Dockerfile](../deploy/docker/Dockerfile)을 확인한다. Intel VAAPI 설치 대상은 [패키지 이름 목록](../deploy/docker/vaapi-packages.list), 실제 버전은 이미지 내부 `/usr/share/dupesift/vaapi-packages.txt`, Windows·Linux 배포 산출물은 [릴리스 워크플로](../.github/workflows/release.yml)가 기준이다. Tauri/NSIS 설치 파일은 현재 제품 산출물로 안내하지 않는다.

검증 명령은 [commands.md](commands.md), 측정 절차는 [performance-maintenance.md](performance-maintenance.md), 미해결 검증 조건은 [tech-debt.md](tech-debt.md)에 둔다. 실행 파일 크기, CPU 사용률, 처리량과 개선율은 빌드·코퍼스·설정·장치 조건 없이 보장하지 않는다.
