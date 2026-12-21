# 시작 유지보수와 비용 측정 (0-6-8)

측정·구현 승인 전 설계 후보다. 시작 결정의 운영 검증 잔여는 [기술 부채](../tech-debt.md), 썸네일 revision의 승인 계약은 [IPC v42](ipc-v42.md)를 따른다.

기존 bootstrap HTTP와 시작 보호를 재사용한다(`crates/dupesift-server/src/bootstrap.rs`, `crates/dupesift-daemon/src/update_executor.rs`). 필수 백업/복구/변환 전 엔진 시작 금지와 백업 실패 시 DB 적용 차단을 보존한다. 현재 `startup.rs::prepare_database`는 여전히 `compact_if_fragmented`를 호출하므로 명시적 유지보수 분리는 남은 설계다.

초기 `VACUUM INTO` 백업에 대해 `rusqlite::backup::Backup`의 페이지 단위(실험 초기값 256페이지) 구현을 비교한다. 생성본 검증·동기화·원자 발행·복원 가능성을 동일하게 유지하고, 비교 전에는 새 방법을 기본으로 채택하지 않는다. 취소/Busy/외부 writer로 인한 재시도와 총 I/O도 측정한다. 부분 파일은 유효 백업으로 노출하지 않는다.

자동 시작 VACUUM은 제거하고 명시적 유지보수만 지원한다. `MaintenanceGate`는 기존 work barrier·run controller를 재사용/확장해 새 공유 제어기를 중복 만들지 않는다.

1. 원래 실행 상태를 보존하고 모든 DB 사용자(일반 RPC·썸네일·read pool·watcher·ScanExecutor·indexing·matching)의 신규 접수를 막는다. 상태·인증·생존·종료는 계속 허용한다.
2. 기존 작업 종료와 연결 반환을 제한된 시간 기다린다. 완료하지 못하면 VACUUM을 시작하지 않고 안전하게 원래 상태로 복귀한다. 기존 read transaction이 남지 않게 한다.
3. 대상 볼륨 여유 공간을 확인한다. 최초 기준은 DB 크기의 2배를 보수적인 필요량으로 사용하되, WAL·임시 경로·동시 공간 소모 때문에 실패할 수 있음을 처리한다.
4. 단독 연결의 **transaction 밖**에서 VACUUM을 실행한다. 현재 rusqlite API는 `Connection::get_interrupt_handle()`이며 제어기에 이 handle만 등록한다.
5. 취소/종료는 interrupt 요청 후 blocking 작업의 실제 반환/join을 기다린다. spawn_blocking future를 drop하거나 사용 중 Connection을 강제로 close하지 않는다. interrupt의 즉시 완료를 보장하지 않는다.
6. DB 사용 가능성을 확인하고 handle·연결을 정리한 뒤 gate를 해제한다. 실패·취소는 원래 pause/stop 상태를 보존하며, shutdown 요청이면 엔진을 다시 시작하지 않는다. 무결성/접근 확인 실패 시 복구 대기로 유지한다.

동일한 평가 DB 사본(2,240·4,480 파일)을 사용해 DB 크기·빈 페이지 비율·WAL·기존 백업 용량·디스크 조건을 맞춘다. 프로세스 시작→HTTP·결정 화면·ready·인덱싱 시작을 각각 기록하고, 총 I/O·CPU·시간·임시 공간 peak·취소 지연·복원 검증 결과를 남긴다. 운영 DB는 사본만 사용하며 제공되지 않았으면 실제 NAS/운영 복원 검증을 미완료로 보고한다. UI만 먼저 열리고 총비용이 악화되는 결과를 개선으로 채택하지 않는다.

필수 검증은 유지보수 중 HTTP·인증·종료, 백업 실패·디스크 부족·동시 읽기/쓰기·drain timeout, transaction 밖 VACUUM, interrupt 후 join·무결성·원래 상태 복원과 백업 실제 복원이다. 새 방식의 기본 채택은 비교 측정과 실패·취소·복구 검증 뒤에만 판단한다.
