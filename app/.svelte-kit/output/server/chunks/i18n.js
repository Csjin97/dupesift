import { i as derived } from "./server2.js";
// src/lib/i18n/types.ts
var LOCALE_STORAGE_KEY = "dupesift_locale";
// src/lib/i18n/ko.ts
var ko = {
	"rpc.login_rate_limited": "로그인 시도가 너무 많습니다. 잠시 후 다시 시도해 주세요.",
	"rpc.auth_required": "인증이 필요하거나 세션이 만료되었습니다. 다시 로그인해 주세요.",
	"common.cancel": "취소",
	"common.close": "닫기",
	"common.unknown_error": "알 수 없는 오류",
	"common.same": "동일",
	"common.seconds": "{count}초",
	"common.minutes": "{count}분",
	"common.hours": "{count}시간",
	"nav.review": "중복 리뷰",
	"nav.review_short": "리뷰",
	"nav.dashboard": "대시보드",
	"nav.options": "설정",
	"app_shell.skip_to_main": "본문으로 건너뛰기",
	"app_shell.brand_tagline": "영상 라이브러리",
	"app_shell.primary_nav_aria": "주 메뉴",
	"app_shell.ping_before": "연결 확인 전",
	"app_shell.ping_disconnected": "서버 연결 단절",
	"app_shell.sidebar_expand": "사이드바 펼치기",
	"app_shell.sidebar_collapse": "사이드바 접기",
	"app_shell.cmd_palette_trigger": "빠른 실행",
	"app_shell.cmd_palette_aria": "빠른 실행 · 명령 팔레트 열기 (Ctrl+K)",
	"app_shell.status_connected_simple": "연결됨",
	"app_shell.status_connecting": "연결 확인 중",
	"app_shell.boundary_error": "이 화면을 표시하는 중 오류가 발생했습니다.",
	"app_shell.retry": "다시 시도",
	"app_shell.cancel": "취소",
	"app_shell.shutdown_modal_title": "dupesift 서버를 종료하시겠습니까?",
	"app_shell.shutdown_modal_desc1": "서버가 종료되면 인덱싱 및 중복 탐색 백엔드 프로세스가 안전하게 중지됩니다.",
	"app_shell.shutdown_modal_desc2": "종료 후 브라우저 창을 닫으실 수 있습니다.",
	"app_shell.shutdown_modal_confirm": "서버 종료",
	"app_shell.shutdown_done_title": "서버 종료 요청이 접수되었습니다",
	"app_shell.shutdown_done_desc1": "진행 중인 작업을 정리한 뒤 서버가 종료됩니다.",
	"app_shell.shutdown_done_desc2": "이제 이 브라우저 창이나 탭을 닫으셔도 됩니다.",
	"app_shell.shutdown_done_guide": "다시 실행하려면 <code>dupesift-server.exe</code> 또는 <code>start-web.bat</code>을 실행하세요.",
	"gates.protocol_mismatch_title": "프로토콜 버전 불일치",
	"gates.protocol_mismatch_p1": "데몬은 프로토콜",
	"gates.protocol_mismatch_p2": "앱은",
	"gates.protocol_mismatch_p3": "을 사용하고 있습니다. 서로 다른 버전끼리는 데이터가 잘못 해석될 수 있어 모든 요청을 차단했습니다.",
	"gates.protocol_mismatch_hint": "앱과 데몬을 같은 버전으로 업데이트한 뒤 데몬을 재시작하면 자동으로 다시 연결됩니다.",
	"gates.foreign_product_title": "다른 프로그램이 응답하고 있습니다",
	"gates.foreign_product_body": "이 포트에서 dupesift 대신 다른 프로그램({product})이 응답했습니다. 데이터 손상을 막기 위해 모든 요청을 차단했습니다.",
	"gates.foreign_product_hint": "다른 프로그램을 종료하거나 dupesift 데몬 포트를 변경한 뒤 다시 연결해 주세요.",
	"screen_lock.wrong_password": "비밀번호가 틀렸습니다",
	"screen_lock.locked_title": "화면이 잠겨 있습니다",
	"screen_lock.password_placeholder": "비밀번호",
	"screen_lock.password_aria": "잠금 해제 비밀번호",
	"screen_lock.unlock_btn": "잠금 해제",
	"screen_lock.disclaimer": "주변 시선을 가리는 화면 잠금입니다. 디스크 데이터는 암호화되지 않습니다.",
	"bootstrap.token_required": "연결하려면 유효한 API 토큰이 필요합니다.",
	"bootstrap.status_check_failed": "서버 상태를 확인하지 못했습니다. 연결을 다시 확인하고 있습니다.",
	"bootstrap.request_failed_retry": "요청 결과를 확인하지 못했습니다. 현재 상태를 확인한 뒤 다시 선택해 주세요.",
	"bootstrap.shutdown_requested_title": "서버 종료를 요청했습니다",
	"bootstrap.shutdown_requested_desc": "진행 중인 데이터 작업을 안전하게 마친 뒤 종료합니다. 이 창을 닫아도 됩니다.",
	"bootstrap.connect_title": "서버 연결",
	"bootstrap.token_label": "API 토큰",
	"bootstrap.login_invalid_token": "입력한 인증 토큰이 올바르지 않습니다.",
	"bootstrap.db_location_current": "현재 위치: {path}",
	"bootstrap.db_location_label": "새 라이브러리 위치(폴더 또는 .db 파일의 절대 경로)",
	"bootstrap.db_location_check_btn": "확인",
	"bootstrap.db_location_use_btn": "이 위치 사용",
	"bootstrap.db_location_env_hint": "DUPESIFT_DB가 이 위치를 정합니다. 새 경로로 바꾼 뒤 다시 시작해 주세요.",
	"bootstrap.db_location_saved": "{path}에 저장했습니다. dupesift를 다시 시작하면 이 위치를 엽니다.",
	"bootstrap.server_unreachable": "서버 연결에 실패했습니다.",
	"bootstrap.session_expired": "인증 세션이 만료되었거나 토큰이 필요합니다.",
	"bootstrap.connect_btn": "연결",
	"bootstrap.update_title": "라이브러리 업데이트",
	"bootstrap.update_desc1": "시작하기 전에 라이브러리 데이터를 업데이트해야 합니다. 원본 영상은 변경하지 않습니다.",
	"bootstrap.update_desc2": "기존 분석을 유지하거나 새로 분석할 수 있습니다. 두 선택 모두 설정과 복원 가능한 검토 판단을 보존합니다.",
	"bootstrap.update_desc2_rebuild_only": "이번 업데이트는 새로 분석해야 합니다. 설정, 복원 가능한 검토 판단과 삭제 이력은 보존합니다.",
	"bootstrap.choice_migrate": "기존 분석 유지",
	"bootstrap.choice_rebuild": "새로 분석",
	"bootstrap.applying_title": "라이브러리 업데이트 중",
	"bootstrap.applying_desc": "데이터를 보존하고 선택한 작업을 적용하고 있습니다. 완료되면 자동으로 연결됩니다.",
	"bootstrap.recovery_title": "복구 확인이 필요합니다",
	"bootstrap.recovery_has_record": "검증 가능한 중단 기록이 있습니다. 데이터와 보존본을 다시 확인한 뒤 이전 작업을 이어갑니다. 적용이 끝난 경우에는 완료 기록만 발행합니다.",
	"bootstrap.retry_btn": "기존 작업 재시도",
	"bootstrap.recovery_no_record": "안전한 자동 재시도를 확인하지 못했습니다. 서버를 종료하고 원본과 보존본을 유지한 채 복구를 확인해 주세요.",
	"bootstrap.recovery_open_backups": "백업에서 복원…",
	"bootstrap.recovery_hide_backups": "백업 목록 닫기",
	"bootstrap.checking_title": "라이브러리 확인 중",
	"bootstrap.checking_desc": "서버와 데이터 상태를 확인하고 있습니다.",
	"bootstrap.shutdown_btn": "서버 종료",
	"toast.aria_stack": "알림",
	"toast.repeat_count": "{count}회 반복",
	"toast.copy_aria": "오류 메시지 클립보드에 복사",
	"toast.copy_log": "로그 복사",
	"toast.copied": "복사 완료",
	"toast.dismiss_aria": "오류 알림 닫기",
	"toast.dismiss_notice_aria": "알림 닫기",
	"freshness.last_success": "최근 정상 조회",
	"freshness.stale_warning": "갱신 실패 — 이전 데이터를 표시 중입니다.",
	"failure_accordion.retry_single": "재시도",
	"failure_accordion.unknown_path": "(알 수 없는 경로)",
	"failure_accordion.toggle_collapse": "실패 목록 접기",
	"failure_accordion.toggle_expand": "실패 목록 펼치기",
	"failure_accordion.title_count": "실패 {count}건",
	"failure_accordion.hint": "인덱싱하지 못한 파일",
	"failure_accordion.reload_list": "목록 다시 조회",
	"failure_accordion.select_all": "전체 선택 ({count}건)",
	"failure_accordion.retry_selected": "선택한 {count}개 재시도",
	"failure_accordion.retry_page_all": "현재 페이지 전체 재시도",
	"failure_accordion.retry_task_aria": "{name} 재시도 선택",
	"failure_accordion.path_copy": "경로 복사",
	"failure_accordion.path_copied": "경로 복사됨",
	"failure_accordion.attempts_count": "{count}회 시도",
	"failure_accordion.view_detail": "상세보기",
	"failure_accordion.close_detail": "닫기",
	"failure_accordion.full_error_log": "전체 에러 로그",
	"failure_accordion.copy_log_aria": "{name} 에러 로그 복사",
	"failure_accordion.copy_log": "로그 복사",
	"failure_accordion.copied_log": "복사 완료!",
	"failure_accordion.detail_log_title": "에러 상세 로그",
	"failure_accordion.loading_list": "실패 목록을 불러오는 중…",
	"failure_accordion.empty_files": "표시할 실패 파일이 없습니다.",
	"failure_accordion.prev_100": "이전 100건",
	"failure_accordion.next_100": "다음 100건",
	"failure_accordion.page_info": "{page}페이지 · {count}건 표시",
	"folder_picker.select_current": "이 폴더 선택",
	"folder_picker.empty": "하위 폴더가 없습니다.",
	"folder_picker.error_open": "디렉터리를 열 수 없습니다.",
	"folder_picker.error_load": "디렉터리 목록을 불러오지 못했습니다: {error}",
	"folder_picker.browse_path_not_found": "경로를 찾을 수 없습니다: {path}",
	"folder_picker.browse_not_directory": "디렉터리가 아닙니다: {path}",
	"folder_picker.browse_read_failed": "디렉터리를 읽을 수 없습니다({path}): {error}",
	"folder_picker.modal_title": "탐색 폴더 선택",
	"folder_picker.modal_subtitle": "라이브러리 디렉터리를 탐색하고 스캔 대상을 선택하세요.",
	"folder_picker.base_path_title": "Media Library 기본 경로로 이동",
	"folder_picker.parent_title": "상위 폴더로 이동",
	"folder_picker.path_placeholder": "경로 입력 (예: /media/movies)",
	"folder_picker.navigate_btn": "이동",
	"folder_picker.root_badge": "라이브러리 루트: {path}",
	"folder_picker.loading_dirs": "디렉터리를 불러오는 중…",
	"folder_picker.back_to_base": "Media Library 기본 경로({path})로 돌아가기",
	"folder_picker.empty_hint": "현재 폴더를 스캔 폴더로 등록하려면 아래 [이 폴더 선택]을 누르세요.",
	"folder_picker.enter_sub_title": "하위 폴더로 진입",
	"folder_picker.open_btn": "열기 ›",
	"folder_picker.chosen_label": "선택 경로:",
	"folder_picker.no_path_selected": "(선택된 경로 없음)",
	"trust.exact": "완전 동일",
	"trust.very_likely": "유사 (재인코딩)",
	"trust.very_likely_short": "재인코딩",
	"trust.possible": "유사 (추정)",
	"trust.possible_short": "추정",
	"delete_messages.none_selected": "삭제할 파일을 선택하세요.",
	"delete_messages.unknown_member": "선택한 파일이 이 그룹에 속하지 않습니다.",
	"delete_messages.delete_all": "그룹의 모든 사본은 삭제할 수 없습니다. 최소 한 개는 보존하세요.",
	"delete_messages.best_unconfirmed": "최고 품질 사본을 삭제하려면 명시적 확인이 필요합니다.",
	"delete_messages.cross_volume": "하드 링크는 서로 다른 볼륨 사이에 만들 수 없습니다. 심볼릭 링크를 선택하세요.",
	"delete_messages.symlink_privilege": "심볼릭 링크 권한이 없습니다. Windows 개발자 모드를 켜거나 하드 링크를 선택하세요.",
	"delete_messages.fs_unsupported": "파일 시스템이 요청한 링크 작업을 지원하지 않습니다.",
	"delete_messages.delete_best": "최고 품질 사본을 삭제하려고 합니다. 정말 진행하시겠습니까?",
	"delete_messages.permanent": "영구 삭제는 되돌릴 수 없습니다. 휴지통으로 이동하지 않습니다.",
	"delete_messages.delete_rejected_fallback": "삭제할 수 없습니다.",
	"delete_messages.request_failed": "삭제 요청에 실패했습니다.",
	"delete_messages.version_mismatch_label": "daemon: 버전 불일치 (v{version}) — 앱 업데이트 필요",
	"delete_messages.gate_block": "프로토콜 버전 불일치 (데몬 v{daemonVersion}, 앱 v{appVersion}) — '{cmd}' 요청을 차단했습니다. 앱과 데몬을 같은 버전으로 업데이트하세요.",
	"delete_messages.conflict_best": "파일 '{name}'은(는) 그룹 #{groupId}에서 보관 추천입니다.",
	"delete_messages.file_fallback": "파일 #{fileId}",
	"daemon.offline": "daemon: 연결 끊김",
	"daemon.foreign_product": "daemon: 이 포트에서 다른 프로그램({product})이 응답합니다",
	"daemon.foreign_gate_block": "이 포트에서 dupesift가 아닌 다른 프로그램({product})이 응답해 '{cmd}' 요청을 차단했습니다. 서버 주소를 확인하세요.",
	"daemon.online": "daemon: 연결됨 (v{version})",
	"delete_messages.not_redownloaded": "선택한 파일 중 다시 내려받은 영상이 아닌 항목이 있습니다.",
	"delete_messages.trash_prepare_failed": "휴지통 복구 준비 실패: {error}",
	"delete_messages.delete_failed": "삭제 실패: {error}",
	"delete_messages.delete_success": "{count}개 영상을 삭제했습니다.",
	"delete_messages.delete_partial_failure": "{count}개 영상 삭제, 일부 실패: {error}",
	"delete_messages.link_replace_failed": "링크 대체를 완료하지 못했습니다.",
	"delete_messages.completed_trashed": "{count}개 파일을 휴지통으로 이동",
	"delete_messages.completed_permanent": "{count}개 파일을 영구 삭제",
	"delete_messages.completed_permanent_trash_unavailable": "{count}개 파일을 영구 삭제 (휴지통 이동 불가)",
	"delete_messages.completed_already_absent": "{count}개 파일은 이미 존재하지 않아 목록에서만 정리",
	"delete_messages.completed_link_created": "보존 파일 링크 생성",
	"delete_messages.completed_failed_suffix": " ({count}개 실패)",
	"delete_messages.completed_summary": "{parts}했습니다.{failedSuffix}",
	"undo_messages.no_history": "되돌릴 삭제 내역이 없습니다.",
	"undo_messages.batch_superseded": "이후에 다른 삭제가 있어 이 삭제를 되돌릴 수 없습니다. 휴지통으로 옮긴 파일은 시스템 휴지통에서 찾아 복원하세요.",
	"undo_messages.latest_irreversible": "가장 최근 삭제는 영구 삭제라 되돌릴 수 없습니다. 이전 삭제도 자동으로 되돌리지 않습니다.",
	"undo_messages.link_trash_unrecoverable": "휴지통에서 원본을 복원할 수 없어 되돌리기를 거부했습니다. 원래 경로의 링크는 보존했습니다.",
	"undo_messages.files_missing": "복원할 파일이 디스크에 없습니다. 휴지통에서 파일을 먼저 복원한 뒤 다시 시도하세요.",
	"undo_messages.restored_all": "{count}개 파일을 복원했습니다.",
	"undo_messages.restored_some_link_kept": "{count}개 파일을 복원했습니다. 일부 원본은 휴지통에서 복원할 수 없어 해당 경로의 링크를 보존했습니다.",
	"undo_messages.restored_some_skipped": "{restored}개 파일을 복원했습니다. ({skipped}개는 디스크에 없어 건너뜀)",
	"server_errors.command_in_progress": "다른 실행 제어가 진행 중입니다. 완료 후 다시 시도해 주세요.",
	"server_errors.reset_in_progress": "초기화 중입니다. 완료 후 다시 시도해 주세요.",
	"server_errors.missing_hold_stale": "폴더 상태가 바뀌었습니다. 목록을 새로 불러왔습니다.",
	"server_errors.storage.foreign_database": "이 파일은 dupesift 라이브러리가 아닙니다. 파일은 그대로 두었습니다. 다른 위치를 골라 주세요.",
	"server_errors.db_location.new": "아직 파일이 없습니다. 다음 시작 때 새 라이브러리를 만듭니다.",
	"server_errors.db_location.compatible": "기존 dupesift 라이브러리입니다.",
	"server_errors.db_location.requires_migration": "이전 버전 dupesift 라이브러리(v{current})입니다. 다시 시작한 뒤 v{target}(으)로 업데이트할지 묻습니다.",
	"server_errors.db_location.newer": "더 새 dupesift가 만든 라이브러리(v{current})입니다. 이 버전은 v{target}까지 지원합니다.",
	"server_errors.db_location.foreign": "dupesift 라이브러리가 아닙니다. 다른 위치를 골라 주세요.",
	"server_errors.db_location.wal_active": "다른 프로그램이 이 파일을 쓰고 있는 것 같습니다.",
	"server_errors.db_location.parent_missing": "폴더가 없습니다.",
	"server_errors.db_location.invalid": "이 위치는 쓸 수 없습니다: {reason}",
	"server_errors.db_location.env_override": "DUPESIFT_DB가 위치를 정합니다. 환경변수를 바꿔 주세요.",
	"server_errors.db_location.save_failed": "위치를 저장하지 못했습니다: {error}",
	"server_errors.restore.backup_not_found": "선택한 백업 파일을 찾을 수 없습니다. 목록을 새로 고친 뒤 다시 확인해 주세요.",
	"server_errors.restore.backup_unreadable": "백업 파일이 손상되었거나 이 버전에서 읽을 수 없는 형식입니다.",
	"server_errors.restore.backup_changed": "복원을 예약한 뒤 백업 파일이 바뀌어 복원을 적용하지 않았습니다.",
	"server_errors.restore.pending_deletes": "완료되지 않은 삭제 작업이 {count}건 남아 있어 지금은 복원할 수 없습니다. 삭제 복구가 끝난 뒤 다시 시도해 주세요.",
	"server_errors.restore.undoable_deletes": "백업 이후 실행 취소할 수 있는 삭제 {count}건이 있습니다. 실행 취소 불가 안내에 동의한 뒤 다시 시도해 주세요.",
	"server_errors.restore.update_running": "라이브러리 업데이트가 진행 중입니다. 업데이트가 끝난 뒤 복원해 주세요.",
	"server_errors.restore.failed": "백업 복원에 실패해 현재 라이브러리를 그대로 유지했습니다.",
	"server_errors.restore.no_database": "라이브러리 데이터베이스 위치가 아직 정해지지 않았습니다.",
	"server_errors.restore.io_failed": "백업 처리 중 입출력 오류가 발생했습니다: {error}",
	"server_errors.restore.interrupted": "이전 백업 복원이 중간에 멈췄습니다. 백업 목록이나 저장소를 확인한 뒤 복구해 주세요.",
	"server_errors.review_needs_files": "리뷰 판단은 2~{max}개의 파일이 필요합니다.",
	"server_errors.review_files_inactive": "삭제되거나 옮겨진 파일이 있어 판단을 저장하지 않았습니다. 목록을 새로 고쳐 주세요.",
	"server_errors.review_pairs_updated": "{pairs}개 쌍의 판단을 반영했습니다.",
	"server_errors.controller_not_wired": "실행 제어기가 연결되지 않았습니다.",
	"server_errors.draining_before_start": "진행 중인 작업을 정리하고 있습니다. 정지 완료 후 시작해 주세요.",
	"server_errors.wait_stop_before_start": "정지 완료 후 시작해 주세요.",
	"server_errors.all_work_started": "모든 작업이 시작되었습니다.",
	"server_errors.cannot_pause_not_running": "실행 중인 작업만 일시정지할 수 있습니다.",
	"server_errors.all_work_paused": "모든 작업이 일시정지되었습니다.",
	"server_errors.all_work_stopped": "작업 정지를 요청했습니다. 진행 중인 작업을 정리하고 대기 작업을 보존합니다.",
	"server_errors.reset_already_in_progress": "이미 초기화가 진행 중입니다.",
	"server_errors.scan_reset_already_in_progress": "폴더 탐색 초기화가 이미 진행 중입니다.",
	"server_errors.reset_drain_timeout": "작업 중단을 기다리는 시간이 초과되어 초기화하지 않았습니다. 잠시 후 다시 시도해 주세요.",
	"server_errors.reset_completed": "인덱스와 등록된 경로를 모두 초기화했습니다.",
	"server_errors.diagnostics_exported": "{count}개 진단 로그 파일을 내보냈습니다.",
	"server_errors.diagnostics_export_failed": "진단 파일 내보내기 실패: {error}",
	"server_errors.rescan_accepted": "재검색이 접수되었습니다 ({count}개 작업 동기 추가).",
	"server_errors.server_shutting_down": "서버가 종료 중이어서 요청이 거절되었습니다.",
	"server_errors.server_queue_full": "서버 요청 대기열이 가득 찼습니다({limit}개 대기 중). 잠시 후 다시 시도해 주세요.",
	"server_errors.server_queue_timeout": "서버 처리 용량 초과로 대기열 대기 시간이 만료되었습니다.",
	"server_errors.invalid_delete_mode": "잘못된 삭제 모드입니다: {mode}",
	"server_errors.bulk_delete_panic": "일괄 삭제 작업 중 예기치 않은 오류가 발생했습니다. 라이브러리 목록을 새로고침하여 상태를 확인해 주세요.",
	"server_errors.engine_cannot_start": "인덱싱 엔진을 시작할 수 없습니다. 엔진 상태를 확인해 주세요.",
	"server_errors.unknown_run_command": "알 수 없는 실행 명령입니다: {command}",
	"server_errors.unexpected_daemon_reply": "데몬으로부터 예기치 않은 응답을 받았습니다.",
	"server_errors.unknown_rpc_command": "알 수 없는 RPC 명령입니다: {cmd}",
	"server_errors.unauthorized": "인증이 필요하거나 세션이 만료되었습니다.",
	"server_errors.csrf_required": "요청 헤더(X-dupesift-Request)가 누락되었습니다.",
	"server_errors.login_rate_limited": "로그인 시도가 너무 많습니다. 잠시 후 다시 시도해 주세요.",
	"server_errors.auth_not_configured": "이 서버에는 인증이 설정되어 있지 않습니다.",
	"server_errors.invalid_token": "유효하지 않은 API 토큰입니다.",
	"server_errors.bootstrap.no_active_plan": "결정을 대기 중인 업데이트 계획이 없습니다.",
	"server_errors.bootstrap.mismatched_plan": "업데이트 계획 ID가 일치하지 않습니다.",
	"server_errors.bootstrap.invalid_choice": "잘못된 선택입니다: {choice}",
	"server_errors.bootstrap.decision_in_progress": "다른 업데이트 결정이 이미 처리 중입니다.",
	"server_errors.bootstrap.execution_in_progress": "업데이트가 이미 실행 중입니다.",
	"server_errors.bootstrap.spawn_failed": "업데이트 실행 작업을 생성하지 못했습니다.",
	"server_errors.bootstrap.persistence_failed": "결정 저장 실패: {error}",
	"server_errors.bootstrap.db_update_required": "라이브러리 DB를 v{current}에서 v{target}(으)로 업데이트합니다.",
	"server_errors.bootstrap.fp_rebuild_required": "분석 방식이 바뀌어 모든 영상을 다시 분석해야 합니다. 시작 전에 백업합니다.",
	"server_errors.bootstrap.db_update_previous_failed": "이전 업데이트가 DB를 바꾸기 전에 실패해 다시 선택해야 합니다. 원인: {reason}",
	"server_errors.bootstrap.db_version_newer": "DB 버전(v{current})이 서버가 지원하는 버전(v{target})보다 최신입니다.",
	"server_errors.bootstrap.rebuild_required": "현재 업데이트 계획은 재구축만 허용합니다('{choice}' 불가).",
	"server_errors.bootstrap.update_execution_failed": "업데이트 실행에 실패했습니다. 원인: {reason}",
	"server_errors.bootstrap.update_retry_unavailable": "업데이트를 자동으로 다시 시도할 수 없습니다. 원인: {retry_reason}",
	"server_errors.bootstrap.path_rebuild_required": "파일 식별 방식이 바뀌어 라이브러리를 다시 만들어야 합니다. 설정·판단·삭제 이력은 보존합니다.",
	"server_errors.bootstrap.identity_check_failed": "결정 전에 DB를 확인하지 못했습니다. 복구가 필요합니다.",
	"server_errors.bootstrap.sidecar_invalid": "업데이트 기록이 없거나 손상되었습니다. 복구가 필요합니다.",
	"server_errors.bootstrap.database_changed": "결정 전에 DB가 외부에서 바뀌었습니다. 복구가 필요합니다.",
	"server_errors.bootstrap.not_running": "서버가 시작 중이거나 업데이트 결정을 기다리고 있습니다.",
	"server_errors.busy.database_locked": "라이브러리가 사용 중입니다. 잠시 후 다시 시도해 주세요.",
	"server_errors.busy.matching_snapshot_changed": "매칭 중 결과가 바뀌었습니다. 다시 시도해 주세요.",
	"server_errors.busy.file_changed": "분석 중 파일이 바뀌었습니다. 다시 시도합니다.",
	"server_errors.busy.sequential_read_gate": "동시에 읽는 파일이 너무 많습니다. 잠시 후 다시 시도해 주세요.",
	"server_errors.busy.partial_decode_gate": "동시에 디코드하는 부분 클립이 너무 많습니다. 잠시 후 다시 시도해 주세요.",
	"server_errors.busy.base_decode_gate": "동시에 디코드하는 영상이 너무 많습니다. 잠시 후 다시 시도해 주세요.",
	"server_errors.busy.size_peer_unreadable": "크기가 같은 파일을 읽지 못했습니다.",
	"server_errors.busy.exclusive_operation": "다른 작업이 실행 중입니다. 끝난 뒤 다시 시도해 주세요.",
	"server_errors.busy.scan_operation": "검사가 실행 중입니다. 끝난 뒤 다시 시도해 주세요.",
	"server_errors.busy.artifact_cleanup_timeout": "이전 결과 정리가 시간 안에 끝나지 않았습니다. 다시 시도해 주세요.",
	"server_errors.busy.shutting_down": "서버가 종료 중입니다.",
	"server_errors.busy.scan_executor_unavailable": "검사기가 라이브러리를 열지 못했습니다. 서버 로그를 확인해 주세요.",
	"server_errors.busy.library_view_not_ready": "라이브러리 화면이 아직 준비되지 않았습니다. 잠시 후 다시 시도해 주세요.",
	"server_errors.busy.other": "서버가 사용 중입니다. 잠시 후 다시 시도해 주세요.",
	"server_errors.unsupported": "지원하지 않는 작업입니다.",
	"server_errors.cancelled": "작업이 취소되었습니다.",
	"server_errors.request.invalid": "요청이 올바르지 않습니다.",
	"server_errors.action.rejected": "요청이 거절되었습니다.",
	"server_errors.server.engine_not_initialized": "엔진이 아직 준비되지 않았습니다.",
	"server_errors.server.control_busy": "다른 제어 명령을 처리 중입니다. 다시 시도해 주세요.",
	"server_errors.server.evidence_busy": "불러오는 비교가 너무 많습니다. 잠시 후 다시 시도해 주세요.",
	"server_errors.thumbnail.failed": "썸네일을 만들지 못했습니다.",
	"server_errors.learned.clear_while_precise_enabled": "학습 데이터를 지우려면 먼저 정밀 매칭을 끄세요.",
	"server_errors.settings.apply_failed": "설정을 적용하지 못했습니다.",
	"engine_status.starting": "엔진 준비 중",
	"engine_status.failed": "엔진 오류 · 작업 중단",
	"engine_status.degraded": "엔진 기능 제한",
	"engine_status.shutting_down": "엔진 종료 중",
	"relation.mixed_copies_headline": "같은 영상의 사본들입니다. 일부는 바이트 단위로 같고, 일부는 다시 인코딩됐습니다.",
	"relation.mixed_copies_detail": "화질·용량·저장 위치 차이를 보고 남길 파일을 고르세요.",
	"relation.exact_headline": "파일 내용이 바이트 단위로 같습니다.",
	"relation.exact_detail": "화질 차이는 없습니다. 저장 위치만 보고 남길 파일을 고르세요.",
	"relation.very_likely_headline": "같은 영상을 다시 인코딩한 사본입니다.",
	"relation.very_likely_detail": "전체 장면이 일치합니다. 화질·용량 차이를 보고 남길 파일을 고르세요.",
	"relation.partial_fallback_headline": "유사한 장면이 있을 수 있습니다.",
	"relation.partial_fallback_detail": "겹치는 위치 정보가 없습니다. 삭제 전에 본편을 직접 비교하세요.",
	"relation.hidden_intro_outro_detail": "숨긴 구간을 표시해 본편도 겹치는지 확인하세요.",
	"relation.partial_intro_outro_headline": "인트로·아웃트로 구간만 겹칠 가능성이 있습니다.",
	"relation.partial_intro_outro_detail": "{clip} {clipSpan} ↔ {source} {sourceSpan}. 본편이 같은지 직접 확인하세요.{more}",
	"relation.partial_match_headline": "{clip}의 장면이 {source}의 {sourceSpan}에서 발견됐습니다.",
	"relation.partial_match_detail": "장면 {clipScenes}개 중 {matchedScenes}개가 일치했습니다. 시각은 처음·마지막으로 일치한 장면이며, 그 사이 전체가 같은지는 직접 확인이 필요합니다.{more}",
	"relation.partial_more_overlaps": " 이 그룹에는 겹침 관계가 {count}개 있습니다.",
	"relation.file_label": "파일 {id}",
	"relation.keep_single_copy": "남은 사본이 하나뿐입니다.",
	"relation.keep_smaller_size": "다른 사본보다 용량이 작습니다.",
	"relation.keep_first_found_size": "다른 사본과 용량이 같아 먼저 찾은 파일을 골랐습니다.",
	"relation.keep_higher_res": "다른 사본보다 해상도가 높습니다.",
	"relation.keep_likely_original": "원본에 더 가까운 사본으로 추정됩니다. 보관 전에 영상을 직접 비교하세요.",
	"relation.keep_compatible": "여러 기기에서 바로 재생되는 형식(H.264·MP4)입니다.",
	"relation.keep_original_encoder": "해상도가 같고 재인코딩 흔적이 없는 사본입니다.",
	"relation.keep_higher_sharpness": "해상도가 같고 화면 선명도가 더 높습니다.",
	"relation.keep_higher_dct": "해상도가 같고 영상 디테일이 더 풍부합니다.",
	"relation.keep_higher_bpp": "해상도가 같고 픽셀당 비트 수(BPP)가 더 높습니다.",
	"relation.keep_higher_bitrate": "해상도가 같고 비트레이트가 더 높습니다.",
	"relation.keep_higher_effective_bitrate": "해상도가 같고 코덱 효율({codec})을 고려한 비트레이트가 더 높습니다.",
	"relation.keep_larger_size": "해상도·비트레이트가 같고 용량이 더 큽니다.",
	"relation.keep_first_found_specs": "다른 사본과 사양이 같아 먼저 찾은 파일을 골랐습니다.",
	"relation.codec_unknown": "알 수 없음",
	"relation.diff_summary_best": "보관 추천",
	"relation.diff_summary_same": "동일 사양",
	"progress_model.pass_finished_failed": "마지막 검사 {time} · 폴더 확인 실패",
	"progress_model.pass_finished_cancelled": "마지막 검사 {time} · 중단됨",
	"progress_model.pass_finished_default": "마지막 확인 {time}",
	"progress_model.pass_no_changes": "변경 없음",
	"progress_model.processed_count": "처리 {count}개",
	"progress_model.failed_count": "실패 {count}개",
	"progress_model.skip_unsupported_codec": "코덱 미지원",
	"progress_model.skip_decode_failed": "디코드 실패",
	"progress_model.skip_duration_cap": "길이 초과",
	"progress_model.skip_unprobeable": "프로브 실패",
	"progress_model.skip_no_scenes": "장면 없음",
	"progress_model.skip_exact_full_dup": "완전 중복",
	"progress_model.skip_retry_exhausted": "재시도 한도 초과",
	"progress_model.activity_just_now": "방금",
	"progress_model.activity_seconds_ago": "{count}초 전",
	"progress_model.activity_minutes_ago": "{count}분 전",
	"progress_model.activity_hours_ago": "{count}시간 전",
	"progress_model.activity_days_ago": "{count}일 전",
	"delete_dialog.title_hard_link": "하드 링크로 대체",
	"delete_dialog.title_symbolic_link": "심볼릭 링크로 대체",
	"delete_dialog.btn_trash": "휴지통으로 이동",
	"delete_dialog.btn_permanent": "영구 삭제",
	"delete_dialog.btn_hard_link": "링크로 대체",
	"delete_dialog.mode_label": "정리 방식",
	"delete_dialog.confirm_title": "{label} 확인",
	"delete_dialog.desc_proceed": "{toDelete}개 파일을 정리하고 {kept}개를 보존합니다.",
	"delete_dialog.reclaim_available": "회수 가능 용량",
	"delete_dialog.badge_delete": "삭제",
	"delete_dialog.badge_keep": "보존",
	"delete_dialog.list_aria": "삭제 및 보존 대상 파일 목록",
	"delete_dialog.goto_group": "그룹 #{groupId}(으)로 이동",
	"bulk_dialog.title_confirm": "일괄 {label} 확인",
	"bulk_dialog.desc_proceed": "{toDelete}개 파일을 정리하고 {kept}개를 보존합니다.",
	"bulk_dialog.desc_empty": "삭제할 수 있는 그룹이 없습니다.",
	"bulk_dialog.link_intro": "선택한 파일을 휴지통으로 옮기고 보존 사본을 가리키는 링크로 대체합니다.",
	"bulk_dialog.hard_link_warn": "하드 링크는 같은 볼륨에서만 만들 수 있으며, 내용을 수정하면 보존 사본에도 반영됩니다.",
	"bulk_dialog.symlink_warn": "보존 사본을 이동하거나 삭제하면 심볼릭 링크로 영상을 열 수 없습니다.",
	"bulk_dialog.reclaim_only": "회수 가능 용량",
	"bulk_dialog.preview_group_heading": "그룹 #{groupId}",
	"bulk_dialog.preview_previous": "이전",
	"bulk_dialog.preview_next": "다음",
	"bulk_dialog.preview_page_range": "{total}개 그룹 중 {first}–{last}",
	"bulk_dialog.exclude_conflicts_btn": "충돌 {count}개 그룹 제외하기",
	"bulk_dialog.include_conflicts_btn": "제외한 충돌 {count}개 그룹 다시 포함",
	"bulk_dialog.excluded_conflicts_note": "충돌 {count}개 그룹을 제외했습니다. 나머지 {remaining}개 그룹만 정리합니다.",
	"bulk_dialog.toggle_details_collapse": "상세 접기 ▴",
	"bulk_dialog.toggle_details_expand": "삭제·보존 대상 상세 보기 ▾",
	"bulk_dialog.skipped_clusters_warn": "⚠ {count}개 그룹은 건너뜁니다. 부분 겹침 그룹은 서로 다른 영상이라 자동으로 정리하지 않고, 남길 사본을 정할 수 없는 그룹도 있습니다. 비교 화면에서 직접 골라 주세요.",
	"bulk_dialog.conflict_warn": "⚠ 삭제 대상 {count}개 파일이 다른 그룹에서 보관 추천입니다.",
	"bulk_dialog.conflict_item": "{name}: 그룹 #{groups}에서 보관 추천",
	"bulk_dialog.ack_both": "그룹 간 보관 추천 경고와 영구 삭제 위험을 이해했으며 계속 진행합니다.",
	"bulk_dialog.ack_conflict": "다른 그룹의 보관 추천 경고를 확인했으며 계속 진행합니다.",
	"bulk_dialog.ack_danger": "위험을 이해했으며 계속 진행합니다.",
	"bulk_dialog.btn_confirm_groups": "{label} ({count}개 그룹)",
	"bulk_dialog.progress": "그룹 {done}/{total}개 처리함…",
	"bulk_dialog.plan_changed_reconfirm": "대화상자가 열린 동안 목록이 바뀌어 삭제 대상을 최신 상태로 갱신했습니다. 변경된 내용을 확인한 뒤 다시 눌러 주세요.",
	"bulk_dialog.policy_label": "보존 정책 (미리보기)",
	"bulk_dialog.policy_custom_hint": "기본 설정({defaultLabel})과 다른 정책으로 이번 일괄 정리를 미리 보고 있습니다.",
	"bulk_dialog.queue_exclude_btn": "제외",
	"bulk_dialog.queue_include_btn": "포함",
	"bulk_dialog.queue_excluded_badge": "제외됨",
	"bulk_dialog.queue_manual_excluded_note": "직접 제외 {count}개 그룹",
	"bulk_dialog.queue_restore_all": "모두 다시 포함",
	"cmd_palette.title": "명령 팔레트",
	"cmd_palette.placeholder": "화면 이동, 작업 실행, 그룹 #ID 또는 파일명 검색…",
	"cmd_palette.search_aria": "명령 또는 이동 대상 검색",
	"cmd_palette.results_aria": "명령 목록",
	"cmd_palette.empty": "일치하는 명령이 없습니다.",
	"cmd_palette.results_count": "{count}개 명령",
	"cmd_palette.group_search": "검색 이동",
	"cmd_palette.group_navigate": "화면 이동",
	"cmd_palette.group_actions": "라이브러리 작업",
	"cmd_palette.group_policy": "보존 정책 전환",
	"cmd_palette.search_in_review": "중복 리뷰에서 '{query}' 검색",
	"cmd_palette.nav_dashboard": "대시보드 열기",
	"cmd_palette.nav_review": "중복 리뷰 열기",
	"cmd_palette.nav_review_exact": "중복 리뷰 · 완전 동일만 보기",
	"cmd_palette.nav_review_reencode": "중복 리뷰 · 재인코딩만 보기",
	"cmd_palette.nav_review_possible": "중복 리뷰 · 부분·추정만 보기",
	"cmd_palette.nav_redownloads": "다시 나타난 영상 보기",
	"cmd_palette.nav_options": "설정 열기",
	"cmd_palette.action_policy_cleanup": "정책 일괄 정리 열기",
	"cmd_palette.action_rescan_all": "전체 폴더 재스캔",
	"cmd_palette.action_pause": "인덱싱 일시정지",
	"cmd_palette.action_resume": "인덱싱 시작 / 재개",
	"cmd_palette.policy_prefix": "보존 정책: {label}",
	"cmd_palette.active_badge": "현재",
	"cmd_palette.hint_nav": "↑↓ 이동 · Enter 실행 · Esc 닫기",
	"cmd_palette.kw_dashboard": "dashboard status progress 대시보드 진행 현황 홈",
	"cmd_palette.kw_review": "review duplicates list 중복 리뷰 목록",
	"cmd_palette.kw_review_exact": "exact identical hash 완전 동일 중복",
	"cmd_palette.kw_review_reencode": "reencode similar very likely 유사 재인코딩",
	"cmd_palette.kw_review_possible": "possible partial clip 추정 부분 클립",
	"cmd_palette.kw_redownloads": "redownloads reappeared deleted 다시 나타난 삭제 영상",
	"cmd_palette.kw_options": "options settings preferences folders cpu 설정 폴더",
	"cmd_palette.kw_policy_cleanup": "bulk cleanup policy queue 일괄 정리 정책 큐 삭제",
	"cmd_palette.kw_rescan_all": "rescan scan folders refresh 전체 폴더 재스캔 검색",
	"cmd_palette.kw_toggle_indexing": "pause resume start indexing 일시정지 재개 시작 인덱싱",
	"cmd_palette.kw_policy": "policy keep best copy 보존 정책 기준",
	"cmd_palette.toast_rescan_all": "{count}개 폴더 재스캔을 요청했습니다.",
	"cmd_palette.toast_paused": "인덱싱을 일시정지했습니다.",
	"cmd_palette.toast_resumed": "인덱싱을 시작·재개했습니다.",
	"cmd_palette.toast_policy_changed": "보존 정책을 '{label}'(으)로 전환했습니다.",
	"cmd_palette.toast_policy_already": "이미 '{label}' 보존 정책을 사용 중입니다.",
	"compare.best_badge": "보관 추천",
	"compare.open_folder": "폴더 열기",
	"compare.copy_path": "경로 복사",
	"compare.mark_done": "모두 보관(완료)",
	"compare.mark_hold": "보류",
	"compare.mark_not_dup": "중복 아님",
	"compare.mark_unreviewed": "미검토",
	"compare.decide_keep_both": "모두 보관",
	"compare.decide_keep_both_two": "둘 다 보관",
	"compare.decide_keep_both_title": "중복이 맞지만 모두 남긴다. 완료로 옮긴다.",
	"compare.decide_not_duplicate": "중복 아님",
	"compare.decide_not_duplicate_title": "서로 다른 영상이다. 목록에서 이 관계를 뺀다.",
	"compare.decide_hold": "보류",
	"compare.decide_hold_title": "나중에 다시 본다. 보류로 옮긴다.",
	"compare.policy_preview_label": "보존 정책 (미리보기)",
	"compare.policy_preview_hint": "이 그룹에서만 미리 보고 있습니다. 기본 기준({defaultLabel})은 설정에서 바꿀 수 있습니다.",
	"compare.policy_manual_kept": "직접 고른 삭제 선택을 유지했습니다.",
	"compare.policy_reapply_btn": "이 정책 기준으로 다시 선택",
	"compare.compare_scene_title": "이 사본과 일치 장면 비교",
	"compare.compare_scene_aria": "{name}과(와) 일치 장면 비교",
	"compare.evidence_zoom_title": "클릭해서 크게 보기",
	"compare.evidence_zoom_aria": "{name} 일치 장면 크게 보기",
	"compare.lightbox_side_by_side": "나란히 보기",
	"compare.lightbox_single": "하나씩 보기",
	"compare.lightbox_prev": "왼쪽 장면",
	"compare.lightbox_next": "오른쪽 장면",
	"compare.lightbox_flip": "좌우 전환",
	"compare.lightbox_hint": "← / → · Space 좌우 전환 · Esc 닫기",
	"compare.shortcut_scope_bulk": "일괄 선택 중({count}개): 단축키 1·2·3·Delete는 선택한 그룹에 적용됩니다.",
	"compare.decide_reset_unreviewed": "미검토로 되돌리기",
	"compare.timeline_unknown": "겹침 구간",
	"compare.timeline_partial_overlap": "부분 클립 겹침",
	"compare.timeline_no_data": "겹치는 위치를 알 수 없습니다.",
	"compare.badge_optimal": "고효율 최적",
	"compare.badge_quality": "최고 화질",
	"compare.badge_min_size": "최소 용량",
	"compare.badge_archival": "원본 예상",
	"compare.badge_compatible": "범용 호환",
	"compare.badge_resolution": "최고 해상도",
	"compare.delete_error_fallback": "삭제에 실패했습니다. 다시 시도해 주세요.",
	"compare.group_heading": "그룹 #{groupId}",
	"compare.copies_count": "{count}개 사본",
	"compare.members_previous": "이전 사본",
	"compare.members_next": "다음 사본",
	"compare.members_page_range": "전체 {total}개 중 {first}–{last}",
	"compare.close_btn": "닫기 ✕",
	"compare.diff_only": "차이만 보기",
	"compare.back_to_list": "← 목록",
	"compare.prev_group": "이전 그룹",
	"compare.next_group": "다음 그룹",
	"compare.comparing_badge": "장면 비교 중",
	"compare.keep_only_this": "이 파일만 남기기",
	"compare.keep_only_this_title": "이 파일을 제외한 나머지 사본을 삭제 대상으로 고르고 확인 창을 엽니다.",
	"compare.evidence_heading": "일치 장면 비교",
	"compare.evidence_exact": "내용이 완전히 같은 파일입니다.",
	"compare.evidence_image_error": "장면 이미지를 불러오지 못했습니다.",
	"compare.evidence_loading": "일치 장면 확인 중…",
	"compare.evidence_none": "일치 장면 근거 없음",
	"compare.evidence_error": "일치 장면을 불러오지 못했습니다.",
	"compare.evidence_summary_aria": "판정 근거 요약",
	"compare.evidence_picture_label": "화면 일치",
	"compare.evidence_picture_phash": "pHash · {matched}/{total}장면",
	"compare.evidence_picture_learned": "심층 분석 · {matched}/{total}장면",
	"compare.evidence_picture_both": "pHash + 심층 분석 · {matched}/{total}장면",
	"compare.evidence_audio_label": "오디오 일치",
	"compare.evidence_audio_confirmed": "일치 ({percent}%)",
	"compare.evidence_audio_confirmed_plain": "일치",
	"compare.evidence_audio_mismatch": "불일치 ({percent}%)",
	"compare.evidence_audio_mismatch_plain": "불일치",
	"compare.evidence_audio_unavailable": "오디오 없음 · 비교 불가",
	"compare.evidence_continuity_label": "연속 시간 정렬",
	"compare.evidence_continuity_continuous": "연속 일치",
	"compare.evidence_continuity_fragmented": "분할 · 단절 ({count}개 구간)",
	"compare.evidence_continuity_none": "정렬 정보 없음",
	"compare.evidence_static_label": "고정 배경 주의",
	"compare.evidence_static_caution": "주의 · 다른 장면 우선 확인",
	"compare.evidence_static_normal": "정상 (동적 변화 확인)",
	"compare.evidence_keep_label": "보관 추천 사유",
	"compare.evidence_keep_none": "수동 선택 필요",
	"compare.static_caution_title": "고정 배경 주의 — 서로 다른 장면을 먼저 확인하세요",
	"compare.static_caution_desc": "고정 카메라·정적 배경 비중이 높아 서로 다른 영상이 비슷하게 보일 수 있습니다. 일치 장면보다 아래 차이 장면부터 대조하세요.",
	"compare.differing_scenes_heading": "서로 다른 장면 먼저 보기",
	"compare.differing_scene_btn": "차이 장면 #{index}",
	"compare.differing_scene_active_badge": "차이 장면 #{index} 표시 중",
	"compare.timeline_heading": "A·B 시간축 일치 구간",
	"compare.timeline_legend_matched": "일치 구간",
	"compare.timeline_legend_unmatched": "비일치 구간",
	"compare.timeline_legend_differing": "차이 장면",
	"compare.timeline_track_a": "파일 A",
	"compare.timeline_track_b": "파일 B",
	"compare.timeline_track_coverage": "일치 {matched}% · 비일치 {unmatched}%",
	"compare.timeline_segments_aria": "일치 구간 바로가기",
	"compare.timeline_segment_label": "구간 {index}",
	"compare.timeline_segment_meta": "길이 {length} · A {leftPct}% / B {rightPct}%",
	"compare.timeline_unmatched_title": "비일치 구간 · {start}–{end} ({length})",
	"compare.timeline_matched_title": "구간 {index} · {start}–{end} ({length}, {percent}%)",
	"compare.scrub_aria": "동기 프레임 탐색",
	"compare.scrub_slider_aria": "파일 A 기준 동기 프레임 위치 탐색",
	"compare.scrub_prev_step": "-5초",
	"compare.scrub_seg_start": "구간 시작",
	"compare.scrub_seg_mid": "구간 중간",
	"compare.scrub_seg_end": "구간 끝",
	"compare.scrub_next_step": "+5초",
	"compare.scrub_hint": "구간 이동·슬라이더로 A·B 프레임을 동기 비교합니다.",
	"compare.representative_image": "대표 이미지",
	"compare.decide_aria": "이 묶음 판단",
	"compare.focus_aria": "{name} 기준으로 겹침 구간 보기",
	"compare.focus_title": "이 영상 기준으로 겹침 구간 보기",
	"compare.thumb_alt": "파일 {fileId} 미리보기",
	"compare.keep_exact": "내용이 같아 어느 사본을 보관해도 됩니다. 저장 위치를 확인하세요.",
	"compare.keep_reason_desc": "{label} 기준 · {reason} 실제 화질은 직접 비교하세요.",
	"compare.spec_resolution": "해상도",
	"compare.spec_duration": "길이",
	"compare.spec_size": "크기",
	"compare.spec_bitrate": "비트레이트",
	"compare.spec_codec": "코덱",
	"compare.conflict_notice": "⚠ 그룹 #{groupId}에서 보관 추천",
	"compare.conflict_goto": "이동 →",
	"compare.extra_similar_others": "유사한 다른 영상 {count}개 더",
	"compare.delete_select": "삭제 선택",
	"compare.copy_path_title": "파일 전체 경로 복사",
	"compare.path_copied_text": "경로 복사됨",
	"compare.open_folder_title": "폴더 열기",
	"compare.summary_selected": "{count}개 선택 ·",
	"compare.summary_permanent_reclaim": "{size} 확보 가능",
	"compare.summary_trash_reclaim": "회수 가능 {size}",
	"compare.trash_hint": "(휴지통을 비워야 공간이 생깁니다)",
	"compare.btn_permanent": "영구 삭제",
	"compare.btn_link": "링크로 대체",
	"compare.btn_trash": "휴지통으로 이동",
	"cluster_card.select_bulk_aria": "그룹 {clusterId}을(를) 일괄 삭제 대상으로 선택",
	"cluster_card.best_file_title": "보관 추천 파일",
	"cluster_card.diff_vs_best": "보관 추천 대비: {diff}",
	"cluster_card.files_count": "{count}개 파일",
	"cluster_card.updating_info": "파일 정보 갱신 중",
	"cluster_card.partial_notice": "부분 겹침 · 직접 비교 필요",
	"cluster_card.max_reclaim": "{res} · 최대 {size} 정리",
	"timeline.source": "원본",
	"timeline.heading_partial": "부분 클립 겹침",
	"timeline.video_label": "영상 #{id}",
	"timeline.empty_overlaps": "이 원본과 겹치는 부분 클립이 없습니다.",
	"timeline.match_rate": "일치율 {percent}%",
	"timeline.previous": "이전 구간",
	"timeline.next": "다음 구간",
	"timeline.page_range": "전체 {total}개 중 {first}–{last}",
	"timeline.intro_outro_suspect": "인트로/아웃트로 의심",
	"timeline.select_clip_title": "이 클립으로 초점 이동",
	"timeline.intro_outro_suspect_suffix": " · 인트로/아웃트로 의심",
	"timeline.overlaps_list_aria": "겹침 구간 목록",
	"intro_outro_bar.label": "인트로/아웃트로 겹침 표시",
	"intro_outro_bar.hidden_count": "인트로/아웃트로 겹침 {count}건 숨김",
	"thumbnail.preparing": "준비 중",
	"review.title": "중복 영상 정리",
	"review.subtitle": "유사도별로 검토하고, 남길 사본을 안전하게 선택하세요.",
	"review.tab_all": "전체",
	"review.tab_exact": "완전 동일",
	"review.tab_very_likely": "유사 (재인코딩)",
	"review.tab_very_likely_short": "재인코딩",
	"review.tab_possible": "유사 (추정)",
	"review.tab_possible_short": "추정",
	"review.status_all": "전체",
	"review.status_unreviewed": "미검토",
	"review.status_hold": "보류",
	"review.status_done": "완료",
	"review.trust_tabs_aria": "유사도 필터",
	"review.status_tabs_aria": "검토 상태",
	"review.controls_aria": "검색 및 정렬",
	"review.select_all_search": "불러온 검색 결과 {count}개 선택",
	"review.select_all_loaded": "불러온 그룹 전체 선택",
	"review.count_search_loaded": "검색 결과 {count} / {total}개 그룹",
	"review.count_partial": "{count} / {total}개 그룹",
	"review.count_total": "{total}개 그룹",
	"review.search_placeholder": "파일명·경로 또는 그룹 #ID 검색…",
	"review.search_aria": "현재 탭 전체에서 파일명, 경로 또는 그룹 번호 검색",
	"review.shortcuts": "키보드 단축키",
	"review.shortcut_cat_nav": "탐색 · 검색",
	"review.shortcut_cat_select": "선택 · 정리",
	"review.shortcut_cat_decide": "검토 판단",
	"review.shortcut_col_key": "단축키",
	"review.shortcut_col_action": "동작",
	"review.shortcut_nav_step": "다음 · 이전 그룹 이동 (목록에서는 ↓ / ↑)",
	"review.shortcut_cmd_palette": "빠른 실행 · 명령 팔레트 열기",
	"review.shortcut_escape": "열린 메뉴 또는 비교 패널 닫기",
	"review.shortcut_help_open": "단축키 도움말 열기",
	"review.shortcut_toggle_select": "현재 그룹 일괄 선택 전환",
	"review.shortcut_delete": "삭제 확인 창 열기",
	"review.shortcut_decide_keep": "둘 다 보관 / 모두 보관",
	"review.shortcut_decide_not_dup": "중복 아님",
	"review.shortcut_decide_hold": "보류",
	"review.shortcut_priority_note": "일괄 체크된 그룹이 있으면 1·2·3·Delete 단축키는 선택한 그룹 전체에 적용됩니다.",
	"review.bulk_shortcut_hint": "1·2·3·Del → 선택 그룹",
	"review.position": "그룹 {index} / {count}",
	"review.retry_more": "이어서 다시 시도",
	"review.more_error": "추가로 불러오지 못했습니다. 이어서 다시 시도한 뒤 전체를 불러올 수 있습니다.",
	"review.goto_found": "{tab} 탭에서 그룹을 열었습니다. 모든 신뢰도를 표시합니다.",
	"review.goto_failed": "그룹을 조회하지 못했습니다. 다시 시도하세요.",
	"options.remove_folder": "목록에서 제거",
	"options.remove_folder_title": "등록 폴더를 목록에서 제거할까요?",
	"options.remove_folder_detail": "{path} 폴더의 파일은 지워지지 않습니다. 다시 추가하면 재검사합니다.",
	"options.relocate_folder_btn": "위치 변경",
	"options.relocate_applied_notice": "폴더 위치를 변경했습니다. 파일 {count}개의 판단·그룹을 옮기고 새 위치 검사를 시작했습니다.",
	"options.relocate_saved_pill": "폴더 위치 변경됨 (파일 {count}개)",
	"screen_lock.forgot": "비밀번호를 잊었나요?",
	"screen_lock.recover": "브라우저 설정에서 이 주소의 사이트 데이터를 삭제한 뒤 새로고침하세요. 화면 잠금과 이 브라우저의 환경설정이 초기화되며 연결 토큰이 다시 필요할 수 있습니다. 서버의 파일과 검토 기록은 유지됩니다.",
	"redownloads.undo_keep": "유지 되돌리기",
	"redownloads.keep_undone": "유지를 되돌렸습니다.",
	"redownloads.keep_undo_failed": "유지를 되돌리지 못했습니다. 다른 유지·삭제 작업이나 서버 재시작 후에는 되돌릴 수 없습니다.",
	"review.sort_aria": "그룹 정렬",
	"review.sort_default": "기본 순서",
	"review.sort_reclaim": "회수 가능 용량순",
	"review.sort_max_size": "파일 크기순",
	"review.sort_members": "사본 수순",
	"review.sort_match_rate_desc": "일치율 높은 순",
	"review.sort_match_rate_asc": "일치율 낮은 순",
	"review.filter_only_selected": "자동 정리 가능만",
	"review.filter_only_selected_title": "삭제 대상으로 고른 파일이 있는 그룹만 표시합니다",
	"review.filter_hide_resolved": "정리 끝난 그룹 숨김",
	"review.filter_hide_resolved_title": "정리 후 사본이 1개만 남은 그룹을 숨깁니다",
	"review.more_filters": "필터 · 내보내기",
	"review.more_filters_active": "필터 · 내보내기 ({count})",
	"review.hidden_intro_suffix": "(숨김 {count}건 제외)",
	"review.bulk_count": "{count}개 그룹 선택됨",
	"review.bulk_deselect": "선택 해제",
	"review.bulk_keep_all": "모두 보관",
	"review.bulk_keep_all_title": "선택한 그룹을 모두 보관(완료) 상태로 넘깁니다",
	"review.bulk_not_dup": "중복 아님",
	"review.bulk_not_dup_title": "선택한 그룹을 서로 다른 영상(중복 아님)으로 표시합니다",
	"review.bulk_hold": "보류",
	"review.bulk_hold_title": "선택한 그룹을 보류 상태로 넘깁니다",
	"review.bulk_unreviewed": "미검토 복귀",
	"review.bulk_open_dialog": "선택 항목 일괄 정리…",
	"review.bulk_skipped_note": "{count}개 그룹은 건너뜀",
	"review.bulk_cleanup_progress": "일괄 정리 진행 중: 그룹 {done}/{total}개 처리함 ({files}개 파일 정리, 회수 {reclaimed})",
	"review.bulk_cleanup_summary": "{clusters}개 그룹에서 {files}개 파일을 정리했습니다 (회수 {reclaimed})",
	"review.delete_failed_prefix": "삭제 실패",
	"review.delete_all_failed": "모든 삭제 작업이 거부되었거나 실패했습니다.",
	"review.undo_restored_single": "복원되었습니다.",
	"review.export_csv": "CSV 내보내기",
	"review.export_csv_title": "지금 목록에 불러온 그룹(검색·필터 적용)을 CSV로 내보냅니다.",
	"review.policy_cleanup": "정책 일괄 정리…",
	"review.policy_cleanup_title": "현재 목록의 중복 그룹을 보존 정책별로 미리 보고 한 번에 정리합니다.",
	"review.fetch_all": "전체 불러오기 ({count}/{total})",
	"review.fetch_all_title": "아직 불러오지 않은 그룹을 모두 불러와 전체 범위에서 검색·정렬합니다",
	"review.refresh_list": "목록 다시 불러오기",
	"review.refresh_new_results": "새 결과 {count}개 · 갱신",
	"review.splitter_aria": "목록과 상세 패널 크기 조절",
	"review.splitter_title": "드래그하거나 좌우 방향키로 크기 조절, 두 번 클릭해 초기화",
	"review.undo": "실행 취소",
	"review.undo_dismiss": "닫기",
	"review.undo_status_change": "{count}개 그룹을 '{status}' 상태로 변경했습니다.",
	"review.undo_decision_done": "{count}개 그룹의 판단을 이전으로 되돌렸습니다.",
	"review.undo_decision_failed": "판단을 되돌리지 못했습니다. 그사이 파일이 바뀌었을 수 있습니다.",
	"review.undo_no_items": "되돌릴 삭제 내역이 없습니다.",
	"review.deleted_success": "삭제되었습니다.",
	"review.delete_none_selected": "선택된 그룹이 없습니다.",
	"review.delete_failed": "삭제 작업이 실패했습니다.",
	"review.delete_error_generic": "삭제 중 오류가 발생했습니다.",
	"review.delete_nothing": "삭제할 항목이 없습니다.",
	"review.empty_indexing": "영상을 분석하고 있습니다.",
	"review.empty_indexing_hint": "인덱싱이 진행됨에 따라 발견된 중복 그룹이 여기에 표시됩니다.",
	"review.empty_indexing_btn": "진행 상태 보기",
	"review.empty_filtered": "선택한 조건에 해당하는 중복 그룹이 없습니다.",
	"review.empty_filtered_hint": "다른 신뢰도나 검토 상태 탭을 선택해 확인해 보세요.",
	"review.empty_filtered_btn": "전체 미검토 보기",
	"review.empty_done": "검토할 중복 영상이 없습니다.",
	"review.empty_done_hint": "분석된 파일 중 미검토 중복 그룹이 없거나 정리가 완료되었습니다.",
	"review.empty_done_btn": "대시보드 열기",
	"review.empty_no_folders": "표시할 중복 영상이 없습니다.",
	"review.empty_no_folders_hint": "탐색 폴더를 추가하면 바로 중복 분석을 시작합니다.",
	"review.empty_add_folder_btn": "+ 탐색 폴더 추가",
	"review.empty_folder_added": "탐색 폴더를 추가했습니다. 대시보드에서 분석 진행을 확인하세요.",
	"review.empty_no_folders_btn": "탐색 폴더 설정",
	"review.empty_search_none": "검색어와 일치하는 중복 그룹이 없습니다.",
	"review.empty_search_btn": "검색어 지우기",
	"review.goto_group_not_found": "모든 검토 탭에서 그룹 #{groupId}을(를) 찾지 못했습니다. 이미 정리됐을 수 있습니다.",
	"review.empty_filter_loaded": "불러온 그룹 중 현재 필터 조건에 맞는 중복 그룹이 없습니다.",
	"review.empty_filter_btn": "필터 초기화",
	"review.empty_intro_hidden": "인트로/아웃트로 의심 그룹 {count}개가 숨겨져 있습니다.",
	"review.empty_intro_hidden_hint": "위의 '인트로/아웃트로 겹침 표시'를 켜면 숨겨진 그룹을 확인할 수 있습니다.",
	"review.empty_feedback_prompt": "예상과 다르게 비어 있거나 문제가 있나요?",
	"review.empty_feedback_link": "설정 → 진단 / 로그",
	"review.empty_feedback_tail": "에서 진단 로그를 내보내 개발자에게 전달할 수 있어요.",
	"review.load_error_desc": "중복 목록을 갱신하지 못했습니다. 기존 결과가 있다면 이전 조회 내용입니다.",
	"review.loading_groups": "중복 영상 불러오는 중…",
	"dashboard.redownload_banner": "{count}개의 이전 삭제 영상이 다시 나타났습니다. 확인하기 →",
	"dashboard.missing_hold_banner": "확인이 필요한 빈 폴더 {count}개 →",
	"dashboard.status_engine_failed": "엔진 상태 확인 실패",
	"dashboard.status_connecting": "연결 확인 중",
	"dashboard.status_reconnecting": "상태 갱신 실패 · 재연결 중",
	"dashboard.status_stopping": "정지 중",
	"dashboard.status_paused": "일시정지",
	"dashboard.status_idle": "정지됨",
	"dashboard.status_matching": "중복 매칭 중",
	"dashboard.status_folder_scanning": "폴더 스캔 중",
	"dashboard.status_stalled": "처리 중 · 완료 대기",
	"dashboard.status_indexing": "인덱싱 중",
	"dashboard.status_partial": "부분 클립 분석 중",
	"dashboard.status_verifying": "심층 분석 후보 검증 중",
	"dashboard.status_complete_idle": "검사 완료 · 대기 중",
	"dashboard.learned_subphase_title": "심층 분석",
	"dashboard.learned_subphase_extracting": "특징 추출 중",
	"dashboard.learned_subphase_verifying": "후보 검증 중",
	"dashboard.learned_subphase_unavailable": "사용 불가",
	"dashboard.learned_subphase_idle": "대기 중",
	"dashboard.learned_subphase_count": "{done} / {total}",
	"dashboard.learned_subphase_failed": "{failed}개 실패",
	"dashboard.gpu_inference_fallback": "GPU 추론을 쓸 수 없어 CPU로 분석합니다: {reason}",
	"dashboard.pass_progress": "이번 검사 {done} / {total}개",
	"dashboard.pass_folder_scanning": " · 폴더 확인 중",
	"dashboard.library_progress": "라이브러리 분석 현황 {done} / {total}개",
	"dashboard.no_registered_tasks": "등록된 작업 없음",
	"dashboard.poll_interval": "갱신 주기",
	"dashboard.poll_auto": "자동",
	"dashboard.poll_seconds": "{count}초",
	"dashboard.btn_refresh": "새로 고침",
	"dashboard.stop_hint": "일시정지는 재개할 수 있습니다. 전체 정지는 진행 중인 썸네일 생성도 취소하며, 대기 작업은 다음 시작까지 남습니다.",
	"dashboard.btn_pause": "일시정지",
	"dashboard.btn_resume": "재개",
	"dashboard.btn_start": "시작",
	"dashboard.start_no_folders_title": "먼저 탐색 폴더를 추가하세요.",
	"dashboard.btn_stopping": "정지 중…",
	"dashboard.btn_stop_all": "전체 정지",
	"dashboard.eta_label": "남은 시간",
	"dashboard.eta_measuring": "측정 중",
	"dashboard.remaining_tasks": "남은 작업",
	"dashboard.progressbar_aria": "인덱싱 진행률",
	"dashboard.tile_pending": "대기",
	"dashboard.tile_running": "처리 중",
	"dashboard.tile_done": "완료",
	"dashboard.tile_failed": "실패",
	"dashboard.tile_failed_jump_title": "클릭해서 아래 실패 목록 펼치기",
	"dashboard.tile_failed_view_hint": "목록 보기 ↓",
	"dashboard.folders_title": "감시 폴더 ({count})",
	"dashboard.folders_title_empty": "감시 폴더",
	"dashboard.folders_add": "+ 폴더 추가",
	"dashboard.folders_empty": "등록된 폴더가 없습니다. 폴더를 추가하면 자동으로 중복 분석을 시작합니다.",
	"dashboard.folders_rescan": "재스캔",
	"dashboard.folder_added_msg": "폴더가 등록되었습니다: {path}",
	"dashboard.folder_rescan_msg": "재스캔 요청이 접수되었습니다: {path}",
	"dashboard.panel_throughput": "처리량",
	"dashboard.sparkline_label": "처리량 추이",
	"dashboard.files_count": "{count}개 파일",
	"dashboard.count_items": "{count}개",
	"dashboard.panel_resources": "자원",
	"dashboard.cpu": "시스템 CPU",
	"dashboard.memory": "메모리",
	"dashboard.last_activity": "마지막 활동",
	"dashboard.pending_bytes": "대기 용량",
	"dashboard.panel_scan": "스캔",
	"dashboard.scan_discovered": "발견한 파일",
	"dashboard.scan_root_stats": "대기 {pending} · 완료 {done} · 실패 {failed}",
	"dashboard.current_analyzing": "현재 분석 중",
	"dashboard.partial_outstanding": "부분클립 잔여",
	"dashboard.partial_skipped": "부분클립 제외",
	"dashboard.partial_skipped_details_aria": "부분클립 제외 사유별 내역 펼치기",
	"dashboard.partial_details_open": "내역",
	"dashboard.partial_details_close": "닫기",
	"dashboard.partial_failed": "부분클립 실패",
	"dashboard.panel_reclaimable": "회수 가능 용량",
	"dashboard.panel_queue": "처리 큐 · 실패 현황",
	"dashboard.goto_review": "중복 리뷰로 이동 →",
	"dashboard.retry_requesting": "선택한 파일의 재분석 요청 중…",
	"dashboard.retry_accepted": "{accepted}개 파일의 재분석 요청이 접수되었습니다. 정지·일시정지 상태라면 시작·재개하세요.",
	"dashboard.retry_failures": " 요청 실패: {errors}",
	"dashboard.failures_load_error": "실패 목록을 불러오지 못했습니다. 다시 시도하세요.",
	"options.title": "dupesift 설정",
	"options.subtitle": "라이브러리 위치, 분석 성능과 보존 기준을 관리합니다. 분석 설정은 진행 중인 파일을 모두 완료한 뒤 적용됩니다. 일시정지·정지와 폴더 제거는 즉시 적용됩니다.",
	"options.saving": "저장 중…",
	"options.save_error": "저장 실패: {error}",
	"options.load_error": "설정을 불러오지 못했습니다: {error}",
	"options.reload": "다시 불러오기",
	"options.loading": "설정을 불러오는 중…",
	"options.nav_label": "설정",
	"options.saved_default": "저장됨 · 진행 중인 파일을 모두 완료한 뒤 적용",
	"options.folder_placeholder": "예: D:/videos 또는 /media/movies",
	"options.browse_btn": "찾아보기…",
	"options.add_btn": "추가",
	"options.no_folders_hint": "등록된 폴더가 없습니다. 탐색할 폴더를 추가하세요.",
	"options.rescan_btn": "재스캔",
	"options.rescan_force_btn": "강제 재스캔",
	"options.delete_btn": "삭제",
	"options.rescan_all_btn": "전체 재스캔",
	"options.rescan_force_all_btn": "전체 강제 재스캔",
	"options.rescan_force_all_title": "캐시된 해시·지문을 무시하고 등록된 모든 폴더의 파일을 다시 계산",
	"options.reset_library_title": "등록 폴더와 인덱싱 데이터를 모두 비웁니다(실제 영상 파일은 유지)",
	"options.reset_library": "라이브러리 초기화",
	"options.reset_ack": "되돌릴 수 없다는 것을 이해했습니다",
	"options.goto_dashboard": "대시보드 열기",
	"options.folder_added_notice": "폴더를 추가했습니다. 대시보드에서 스캔 진행을 확인하세요.",
	"options.bg_auto_indexing": "파일 변경 자동 인덱싱",
	"options.bg_auto_indexing_hint": "등록한 폴더의 새 파일·변경·삭제를 감지해 자동으로 반영하고, 주기적으로 사라진 파일을 정리합니다.",
	"options.bg_start_on_boot": "로그인 시 자동 실행",
	"options.bg_start_on_boot_hint": "Windows는 사용자 시작 프로그램에, Linux 데스크톱은 자동 실행 항목에 등록합니다. Docker·Unraid 같은 컨테이너에서는 효과가 없으니 컨테이너의 재시작 정책을 사용하세요.",
	"options.shutdown_server_btn": "dupesift 서버 종료…",
	"options.perf_cpu_title": "CPU 사용",
	"options.perf_cpu_desc": "백그라운드 인덱싱이 CPU를 얼마나 사용할지 정합니다. 더 아끼면 인덱싱이 느려지는 대신 다른 작업에 CPU를 양보합니다. 진행 중인 파일을 모두 완료한 뒤 적용됩니다.",
	"options.perf_speed_legend": "인덱싱 속도",
	"options.perf_worker_auto": "워커 수 자동 조정",
	"options.perf_worker_auto_hint": "선택한 성능 모드와 시스템 상태에 맞춰 자동으로 조절합니다. 권장 설정입니다.",
	"options.perf_worker_count": "동시 워커 수: {count} / {total}",
	"options.perf_worker_count_desc": "지정한 값은 최대 성능 모드의 상한입니다. 균형 모드는 절반, 절약 모드는 약 1/4만 사용합니다. 사용 중에는 균형이 최대 2개, 절약이 1개로 감속됩니다.",
	"options.perf_decode_budget": "파일당 디코드 시간 상한: {minutes}분",
	"options.perf_decode_budget_hint": "한 파일의 FFmpeg 디코드가 이 시간을 넘으면 그 파일을 실패로 넘기고 다음 파일을 처리합니다. 아주 긴 고해상도 영상이 실패하면 늘리세요. 다음에 시작하는 파일부터 적용됩니다.",
	"options.perf_hwaccel_device": "하드웨어 가속 장치",
	"options.perf_hwaccel_device_hint": "GPU가 여러 개일 때 디코드에 쓸 장치를 고릅니다. 장치마다 디코드 결과가 조금 달라 지문이 바뀔 수 있고, 이미 분석한 파일은 자동으로 다시 분석하지 않습니다. 환경 변수 DUPESIFT_HWACCEL_DEVICE가 있으면 그 값이 우선합니다.",
	"options.perf_hwaccel_device_auto": "자동 (기본 장치)",
	"options.perf_hwaccel_device_unavailable": "{label} — 사용 불가: {reason}",
	"options.folder_match_scope": "중복 그룹 표시 범위",
	"options.folder_match_all": "모든 그룹",
	"options.folder_match_across_only": "서로 다른 등록 폴더 사이 그룹만",
	"options.exclusions_placeholder": "예: .trash, node_modules",
	"options.no_exclusions_hint": "제외 규칙이 없습니다. 제외할 폴더명을 추가하세요.",
	"options.privacy_sub_desc": "앱을 자리를 비울 때 화면을 가려 주변 시선으로부터 내용을 숨깁니다. 비밀번호를 먼저 설정해야 잠금을 켤 수 있습니다.",
	"options.privacy_idle_select": "유휴 자동 잠금",
	"options.privacy_blur_label": "창이 비활성화될 때 자동 잠금",
	"options.nav_general": "일반",
	"options.nav_library": "라이브러리",
	"options.nav_scan": "검사",
	"options.nav_security": "보안",
	"options.nav_info": "정보",
	"options.scan_title": "중복 탐색 및 심층 분석",
	"options.scan_desc": "기본 검사는 완전 동일본, 재인코딩 사본, 부분 클립을 한 번에 탐색합니다. 심층 분석을 켜면 크롭·색 보정 등 크게 변형된 사본도 함께 찾습니다.",
	"options.learned_analysis_title": "심층 분석",
	"options.learned_analysis_badge": "AI 심층",
	"options.learned_analysis_desc": "인덱싱 중 시각 특징과 오디오 지문을 추출해 크롭·색 보정 등 변형된 사본까지 찾습니다.",
	"options.learned_backfill_notice": "기존 라이브러리에서 켜면 모든 파일을 다시 분석합니다. 소규모 라이브러리 테스트 기준 추정치는 기본 검사 시간의 약 2.8~4.1배, 최대 메모리 약 399~412 MiB입니다. 영상 길이와 장치에 따라 달라집니다.",
	"options.precise_progress_title": "심층 분석 진행 상태",
	"options.precise_phase_idle": "대기 중",
	"options.precise_phase_extracting": "시각 특징 추출 중…",
	"options.precise_phase_verifying": "후보 검증 중…",
	"options.precise_phase_unavailable": "심층 분석을 사용할 수 없습니다. 10분마다 다시 시도합니다",
	"options.precise_progress_count": "{total}개 중 {done}개 완료 ({pending}개 대기, {failed}개 실패)",
	"options.precise_pause": "심층 분석 일시정지",
	"options.precise_resume": "심층 분석 재개",
	"options.precise_pause_failed": "심층 분석 일시정지/재개에 실패했습니다: {error}",
	"options.learned_cleanup_title": "심층 분석 임베딩 데이터",
	"options.learned_cleanup_desc": "저장된 신경망 임베딩 캐시와 심층 분석으로 발견한 중복 그룹·관계를 정리합니다. 기존 pHash 중복 그룹은 유지됩니다.",
	"options.learned_cleanup_btn": "임베딩 캐시 정리",
	"options.learned_cleanup_blocked": "심층 분석이 켜져 있을 때는 임베딩 캐시를 정리할 수 없습니다. 심층 분석을 먼저 끄세요.",
	"options.learned_cleanup_success": "{count}개의 임베딩 캐시가 정리되었습니다.",
	"options.learned_cleanup_failed": "임베딩 캐시 정리에 실패했습니다: {error}",
	"options.learned_cleanup_confirm": "저장된 모든 심층 분석 임베딩 데이터와 심층 분석으로 발견한 중복 그룹·관계를 삭제하시겠습니까? 이후 심층 분석을 다시 켜면 모든 파일을 처음부터 다시 추출합니다.",
	"options.perf_advanced_title": "고급 성능 설정",
	"options.perf_decode_title": "하드웨어 영상 디코드",
	"options.perf_decode_desc": "지원하는 GPU에서는 같은 pHash를 유지하면서 영상을 더 빠르게 디코드할 수 있습니다.",
	"options.perf_gpu_title": "GPU 추론",
	"options.perf_gpu_desc": "심층 분석에 GPU를 사용합니다. 처음 켤 때 GPU를 따로 검사하며, 통과하기 전이나 지원되지 않으면 CPU로 분석합니다.",
	"options.perf_gpu_learned_off": "심층 분석이 꺼져 있어 GPU 추론은 쓰이지 않습니다.",
	"options.perf_gpu_fallback": "GPU 추론을 쓸 수 없어 CPU로 분석합니다: {reason}",
	"relation.found_by_precise_scan": "심층 분석으로 발견",
	"relation.grade_confirmed": "심층 분석 일치",
	"relation.grade_review": "심층 분석 · 검토 필요",
	"compare.alignment_scenes": "심층 분석 정렬 구간 · 클립 장면 {total}개 중 {matched}개 일치",
	"options.nav_performance": "성능",
	"options.auth_title": "인증 및 세션",
	"options.auth_desc": "웹 브라우저의 현재 세션을 종료하고 로그인 화면으로 돌아갑니다.",
	"options.auth_logout": "세션 로그아웃",
	"options.general_title": "일반",
	"options.language_label": "표시 언어",
	"options.language_ko": "한국어 (Korean)",
	"options.language_en": "English",
	"options.folders_title": "탐색 폴더",
	"options.rescan_confirm": "{count}개 폴더의 모든 영상을 다시 해시·디코드합니다. 캐시된 해시·지문을 무시하므로 오래 걸릴 수 있습니다. 진행할까요?",
	"options.rescan_requesting": "재스캔 요청 중…",
	"options.rescan_accepted": "{accepted}개 폴더의 재스캔 요청이 접수되었습니다. 정지·일시정지 상태라면 대시보드에서 시작·재개하세요.",
	"options.rescan_failures": " 요청 실패: {errors}",
	"options.best_copy_title": "보존 정책",
	"options.best_copy_desc": "중복 그룹에서 어떤 사본을 기본 '보관 추천'으로 선택할지 결정합니다.",
	"options.folder_match_title": "폴더 간 중복 탐색",
	"options.folder_match_hint_all": "등록된 모든 폴더 안팎의 중복을 모두 표시합니다.",
	"options.folder_match_hint": "같은 등록 폴더 안의 사본은 무시하고, 서로 다른 감시 루트에 나뉜 사본만 결과로 표시합니다.",
	"options.exclusions_title": "제외 규칙",
	"options.exclusions_desc": "특정 경로 패턴이나 파일 확장자를 검사 대상에서 제외합니다.",
	"options.privacy_title": "화면 잠금",
	"options.privacy_enabled": "화면 잠금 사용 {status}",
	"options.privacy_on": "(켜짐)",
	"options.privacy_off": "(꺼짐)",
	"options.privacy_set_password_first": "— 비밀번호를 먼저 설정하세요",
	"options.privacy_password_label": "비밀번호 설정 / 변경",
	"options.privacy_new_password": "새 비밀번호",
	"options.privacy_confirm_password": "비밀번호 확인",
	"options.privacy_set_btn": "비밀번호 설정",
	"options.privacy_clear_btn": "비밀번호 해제 (잠금 끄기)",
	"options.privacy_idle_off": "끔",
	"options.privacy_idle_1m": "1분",
	"options.privacy_idle_5m": "5분",
	"options.privacy_idle_15m": "15분",
	"options.privacy_lock_now": "지금 잠금",
	"options.privacy_notice": "주변 시선 가림용입니다. 디스크 접근으로부터 데이터를 보호하지 않습니다(그건 OS 디스크 암호화).",
	"options.artifacts_title": "업데이트 복구 자료",
	"options.artifacts_desc": "업데이트가 남긴 백업과 원본 보존본입니다. 자동으로 지우지 않습니다. 현재 라이브러리나 복구에 필요한 자료는 선택할 수 없습니다. 미리보기를 확인한 뒤 2분 안에 정리를 눌러야 합니다.",
	"options.artifacts_empty": "정리할 복구 자료가 없습니다.",
	"options.artifacts_select_all": "정리 가능 항목 전체 선택 ({count}개)",
	"options.artifacts_preview_btn": "정리 미리보기",
	"options.artifacts_cleanup_btn": "{count}개, {size} 정리",
	"options.artifacts_cannot_clean": "정리할 수 없음",
	"options.artifact_reason_current_reference": "현재 라이브러리가 쓰는 자료",
	"options.artifact_reason_recovery_reference": "진행 중이거나 복구에 필요한 자료",
	"options.artifact_reason_unverified_current_db": "현재 라이브러리 상태를 확인할 수 없음",
	"options.artifact_reason_changed_or_missing": "파일이 바뀌었거나 일부가 없음",
	"options.artifact_reason_unverified_legacy": "출처를 확인할 수 없는 이전 자료",
	"options.artifact_kind_backup": "업데이트 전 백업",
	"options.artifact_kind_archive": "재구축 전 원본 보존본",
	"options.artifact_kind_unverified": "확인 불가",
	"options.diag_title": "진단 / 로그",
	"options.diag_desc": "버그·느려짐이 있으면 아래 진단 로그 내보내기로 로그를 모아 개발자에게 전달하세요. 로그의 파일 경로는 개인정보 보호를 위해 익명 토큰으로 가려져 그대로 공유해도 안전합니다. 첫 재현이라면 아래 로그 상세도를 상세 (debug)로 올린 뒤 재현하고 내보내면 진단에 도움이 됩니다.",
	"options.diag_verbosity": "로그 상세도 (데몬 재시작 없이 즉시 적용 · 재시작 후에도 유지)",
	"options.diag_verb_info": "기본 (info)",
	"options.diag_verb_debug": "상세 (debug) — 첫 재현 시 권장",
	"options.diag_verb_trace": "매우 상세 (trace)",
	"options.diag_verb_off": "사용 안 함 (off)",
	"options.diag_level_reapply": "로그 레벨 다시 적용",
	"options.diag_verb_warn": "경고만 (warn)",
	"options.diag_verb_error": "오류만 (error)",
	"options.diag_export_btn": "진단 로그 내보내기…",
	"options.diag_open_folder": "결과 폴더 열기",
	"options.licenses_title": "정보 및 오픈소스 라이선스",
	"options.licenses_app_version": "dupesift v{version} · MIT 라이선스",
	"options.licenses_desc": "FFmpeg / libav (LGPL/GPL 동적 분리 호출), SvelteKit, SQLite, Blake3, Matroska/MP4 Demuxer 등 오픈소스 생태계의 프로젝트들을 기반으로 동작합니다.",
	"options.licenses_summary": "제3자 오픈소스 라이선스 전문 보기 (THIRD-PARTY NOTICES)",
	"options.licenses_loading": "라이선스 전문을 불러오는 중…",
	"options.privacy_pw_required": "비밀번호를 입력하세요.",
	"options.privacy_pw_mismatch": "비밀번호가 일치하지 않습니다.",
	"options.privacy_crypto_unavailable": "보안 연결(HTTPS 또는 localhost)에서만 화면 잠금 비밀번호를 설정할 수 있습니다. (WebCrypto 미지원)",
	"options.privacy_pw_saved": "화면 잠금 비밀번호가 설정되었습니다.",
	"options.privacy_disabled_msg": "화면 잠금이 해제되었습니다.",
	"options.notices_load_error": "전문을 불러오지 못했습니다: {error}",
	"options.reset_confirm": "완전 초기화: 등록된 모든 탐색 경로와 인덱싱 데이터(파일 정보·지문·중복 그룹·썸네일 캐시)를 삭제합니다. 이전에 삭제한 영상의 기억도 지워집니다. 실제 영상 파일은 삭제되지 않으며, 이 작업은 되돌릴 수 없습니다. 진행할까요?",
	"options.reset_done": "라이브러리 인덱스와 등록 폴더가 초기화되었습니다.",
	"options.reset_error": "라이브러리 초기화 실패: {error}",
	"options.diag_level_applied": "로그 레벨이 저장 및 적용되었습니다: {detail}",
	"options.diag_level_failed": "로그 레벨 저장·적용 실패: {error}",
	"options.diag_filter_saved": "저장된 기본 레벨: {level} (재시작 후에도 유지)",
	"options.diag_filter_saved_overrides_env": "RUST_LOG 기본값 대신 저장된 기본 레벨을 적용합니다. 저장: {level} · RUST_LOG: {envLevel}",
	"options.diag_filter_env_default": "RUST_LOG 환경 변수의 기본 레벨을 적용 중입니다: {level}. 변경하면 설정에 저장됩니다.",
	"options.diag_filter_operator_directives": "RUST_LOG의 대상·스팬별 필터 규칙은 기본 레벨을 바꿔도 유지됩니다.",
	"options.diag_filter_mismatch": "설정과 다른 로그 레벨이 적용되어 있습니다. 설정: {saved} · 적용: {applied}. 로그 레벨 다시 적용을 누르거나 서버 로그를 확인하세요.",
	"options.diag_exported": "진단 로그를 내보냈습니다 ({dest}): {detail}",
	"options.diag_export_failed": "진단 로그 내보내기 실패: {error}",
	"options.artifacts_preview_expired": "미리보기가 만료됐습니다. 다시 미리보기를 만들어 주세요.",
	"options.artifacts_cleanup_done": "정리했습니다 ({size}).",
	"options.artifacts_cleanup_partial": "일부만 정리했습니다. 남은 파일 {remaining}개는 다시 시도해 주세요.",
	"options.artifacts_cleanup_failed": "정리하지 못했습니다: {error}",
	"options.artifacts_preview_failed": "미리보기를 만들지 못했습니다: {error}",
	"options.perf_decode_budget_valuetext": "{minutes}분",
	"options.browse_folder_error": "폴더 선택을 열지 못했습니다: {error}",
	"redownloads.title": "다시 나타난 영상 · dupesift",
	"redownloads.back_to_dashboard": "← 대시보드",
	"redownloads.heading": "다시 나타난 영상",
	"redownloads.desc": "dupesift에서 이전에 삭제한 영상과 내용이 같은 파일입니다. 삭제 여부를 직접 확인하세요.",
	"redownloads.loading": "목록을 불러오는 중…",
	"redownloads.empty": "다시 나타난 영상이 없습니다.",
	"redownloads.previous_path": "이전 삭제 위치: {path}",
	"redownloads.deleted_at": "이전 삭제 시각: {time}",
	"redownloads.confirm_list_aria": "삭제 대상 파일 목록",
	"redownloads.delete_btn": "삭제…",
	"redownloads.confirm_title": "영상 삭제 확인",
	"redownloads.confirm_text": "{name}을(를) 삭제합니다.",
	"redownloads.confirm_desc": "휴지통으로 이동하면 운영체제의 휴지통 정책이 적용됩니다. 영구 삭제는 되돌릴 수 없습니다.",
	"redownloads.chk_permanent": "영구 삭제",
	"redownloads.chk_permanent_ack": "영구 삭제는 되돌릴 수 없음을 확인했습니다.",
	"redownloads.load_error": "목록을 불러오지 못했습니다.",
	"redownloads.delete_rejected": "삭제가 거부되었습니다. 목록을 새로 고칩니다.",
	"redownloads.delete_failed": "삭제에 실패했습니다.",
	"redownloads.select_all": "전체 선택",
	"redownloads.select_item": "{name} 선택",
	"redownloads.selected_count": "{count}개 선택 · {size}",
	"redownloads.delete_selected_btn": "선택 삭제…",
	"redownloads.confirm_text_many": "영상 {count}개({size})를 삭제합니다.",
	"redownloads.delete_partial": "{requested}개 중 {removed}개만 삭제했습니다. 남은 항목을 확인하세요.",
	"redownloads.deleted_trash": "{count}개 파일을 휴지통으로 이동했습니다 ({size}).",
	"redownloads.deleted_permanent": "{count}개 파일을 영구 삭제했습니다 ({size}).",
	"redownloads.retry_btn": "다시 시도",
	"redownloads.keep_hint": "유지(알림 끄기)를 선택하면 파일은 그대로 두고 이 목록에서만 제외합니다. 같은 내용의 영상을 다시 삭제한 뒤 또 나타날 때만 목록에 다시 표시됩니다.",
	"redownloads.keep_btn": "유지(알림 끄기)",
	"redownloads.keep_selected_btn": "선택 유지(알림 끄기)",
	"redownloads.kept_status": "{count}개 파일을 유지합니다. 이 목록에서 제외했습니다.",
	"redownloads.keep_failed": "유지 처리에 실패했습니다.",
	"missing_holds.dialog_title": "빈 폴더 확인",
	"missing_holds.dialog_desc": "아래 폴더는 비어 있는 것으로 감지되었습니다. 라이브러리에 등록된 파일들의 처리 방식을 선택해 주세요.",
	"missing_holds.col_files": "라이브러리 파일",
	"missing_holds.files_count": "{count}개 파일",
	"missing_holds.col_first_seen": "처음 비어 보임",
	"missing_holds.col_last_online": "마지막 파일 확인",
	"missing_holds.last_online_unknown": "알 수 없음",
	"missing_holds.action_confirm_removed": "삭제된 것으로 처리",
	"missing_holds.action_confirm_removed_hint": "디스크 파일은 건드리지 않고 DB 목록에서만 제거합니다.",
	"missing_holds.action_keep": "그대로 두기",
	"missing_holds.action_keep_hint": "드라이브 재연결을 기다리며 DB 기록을 유지합니다.",
	"missing_holds.empty": "확인이 필요한 빈 폴더가 없습니다.",
	"missing_holds.loading": "목록을 불러오는 중…",
	"relocate.dialog_title": "폴더 위치 변경",
	"relocate.dialog_desc": "드라이브 문자나 마운트 경로가 바뀐 폴더의 새 위치를 지정하면 기존 파일의 검토 판단·그룹·지문을 유지합니다.",
	"relocate.old_path_label": "기존 폴더",
	"relocate.new_path_label": "새 폴더 경로",
	"relocate.new_path_placeholder": "새 폴더의 절대 경로를 입력하거나 찾아보기로 선택",
	"relocate.check_btn": "확인",
	"relocate.apply_btn": "적용",
	"relocate.preview_summary": "파일 {count}개의 판단·그룹을 새 위치로 옮깁니다",
	"relocate.preview_staging": "보류 중인 경로 기준 판단 {count}건도 함께 갱신합니다.",
	"relocate.request_failed": "위치 변경 요청을 처리하지 못했습니다. 서버 연결을 확인한 뒤 다시 시도해 주세요.",
	"relocate_refusal.not_registered": "등록되지 않은 폴더입니다. 설정을 새로 고친 뒤 다시 확인해 주세요.",
	"relocate_refusal.not_absolute": "절대 경로를 입력해 주세요. 상대 경로는 사용할 수 없습니다.",
	"relocate_refusal.source_online": "기존 폴더에 아직 접근할 수 있습니다. 기존 위치가 남아 있으면 이동이 아니라 사본으로 보므로 위치를 변경할 수 없습니다.",
	"relocate_refusal.target_unreadable": "새 폴더를 읽을 수 없습니다. 폴더가 존재하고 읽기 권한이 있는지 확인해 주세요.",
	"relocate_refusal.overlaps_registered": "새 폴더가 이미 등록된 다른 폴더와 같거나 겹칩니다. 겹치지 않는 경로를 선택해 주세요.",
	"relocate_refusal.overlapping": "기존 폴더와 새 폴더가 같거나 서로 포함 관계입니다. 다른 위치를 선택해 주세요.",
	"relocate_refusal.target_in_use": "새 폴더 아래 파일이 이미 라이브러리에 등록되어 있습니다. 기존 기록과 충돌해 위치를 옮길 수 없습니다.",
	"relocate_refusal.task_running": "기존 폴더에서 분석 작업이 진행 중입니다. 작업이 끝나거나 멈춘 뒤 잠시 후 다시 시도해 주세요.",
	"relocate_refusal.delete_pending": "기존 폴더에서 완료되지 않은 파일 정리 작업이 있습니다. 정리가 끝난 뒤 다시 시도해 주세요.",
	"relocate_refusal.staging_conflict": "새 경로에 이미 저장된 검토 판단과 충돌합니다. 기존 판단을 정리한 뒤 다시 시도해 주세요.",
	"relocate_refusal.unknown": "폴더 위치를 변경할 수 없습니다. 폴더 상태와 진행 중인 작업을 확인한 뒤 다시 시도해 주세요.",
	"relocate.suggest_title": "폴더 위치 변경 제안",
	"relocate.suggest_question": "{old} 폴더가 {new}(으)로 이동했나요?",
	"relocate.suggest_evidence": "표본 {sampled}개 중 {matched}개 파일이 같은 상대 경로·크기·수정 시각으로 확인되었습니다. 위치 변경을 선택하면 기존 검토 판단·그룹·지문을 유지합니다.",
	"relocate.suggest_yes_btn": "예, 위치 변경",
	"relocate.suggest_no_btn": "아니요, 새 폴더로 추가",
	"backups.section_title": "라이브러리 백업 및 복원",
	"backups.section_desc": "삭제·업데이트·재구축·복원 시 생성된 라이브러리 백업 목록입니다. 복원을 예약하면 다음 시작 때 적용되며, 현재 라이브러리는 백업 폴더에 따로 보관됩니다.",
	"backups.refresh_btn": "새로 고침",
	"backups.loading": "백업 목록을 불러오는 중…",
	"backups.empty": "저장된 백업이 없습니다. 삭제·업데이트·복원 시 자동으로 백업이 생성됩니다.",
	"backups.load_failed": "백업 목록을 불러오지 못했습니다.",
	"backups.retry_btn": "다시 시도",
	"backups.kind_after_delete": "삭제 후 자동 백업",
	"backups.kind_before_update": "업데이트 전 백업",
	"backups.kind_before_rebuild": "재구축 전 백업",
	"backups.kind_before_restore": "복원 전 백업",
	"backups.schema_version": "v{version}",
	"backups.not_restorable": "복원 불가",
	"backups.pending_badge": "복원 예약됨",
	"backups.preview_restore_btn": "미리보기 및 복원…",
	"backups.pending_title": "다음 시작 때 복원이 적용됩니다",
	"backups.pending_desc": "dupesift를 다시 시작하면 아래 백업으로 되돌립니다. 시작 전까지 취소할 수 있습니다.",
	"backups.pending_requested_at": "예약 시각",
	"backups.cancel_restore_btn": "복원 예약 취소",
	"backups.cancel_done": "예약된 복원을 취소했습니다.",
	"backups.cancel_not_pending": "취소할 복원 예약이 없습니다.",
	"backups.cancel_failed": "복원 예약을 취소하지 못했습니다.",
	"backups.last_title": "최근 복원 결과",
	"backups.last_ok": "복원 완료",
	"backups.last_failed": "복원 실패",
	"backups.last_finished_at": "완료 시각",
	"backups.last_before_restore": "교체 전 라이브러리는 {name}에 보관되었습니다. 필요하면 이 백업으로 되돌릴 수 있습니다.",
	"backups.preview_title": "백업 복원 미리보기",
	"backups.preview_desc": "이 백업으로 되돌릴 때 바뀌는 라이브러리 구성을 확인하세요. 실제 영상 파일은 변경되지 않습니다.",
	"backups.preview_loading": "백업 내용을 확인하는 중…",
	"backups.preview_col_metric": "항목",
	"backups.preview_col_backup": "백업",
	"backups.preview_col_current": "현재",
	"backups.preview_metric_files": "등록 파일",
	"backups.preview_metric_decisions": "검토 판단",
	"backups.preview_metric_folders": "등록 폴더",
	"backups.preview_metric_schema": "스키마 버전",
	"backups.preview_current_unreadable": "현재 DB를 읽을 수 없음",
	"backups.preview_folders_added": "복원 시 추가되는 폴더",
	"backups.preview_folders_removed": "복원 시 제외되는 폴더",
	"backups.preview_folders_unchanged": "등록 폴더 구성에 변경이 없습니다.",
	"backups.preview_needs_update": "이 백업은 이전 버전 형식입니다. 다시 시작한 뒤 일반 라이브러리 업데이트 확인 화면이 나타납니다.",
	"backups.preview_undoable_ack": "복원하면 최근 삭제 {count}건은 dupesift에서 실행 취소할 수 없게 됩니다(파일은 휴지통에 그대로 남습니다). 이를 이해하고 계속합니다.",
	"backups.preview_apply_btn": "복원 예약",
	"backups.preview_restart_title": "복원을 예약했습니다",
	"backups.preview_restart_notice": "dupesift를 다시 시작하면 {name} 백업으로 복원합니다.",
	"backups.preview_restart_reversible": "현재 라이브러리는 백업 폴더(before-restore-…)로 옮겨 보관되므로 필요하면 같은 방법으로 되돌릴 수 있습니다.",
	"backups.saved_pill": "복원 예약됨 · 다음 시작 때 적용",
	"backups.refusal_pending_deletes_generic": "완료되지 않은 삭제 작업이 남아 있어 복원할 수 없습니다. 삭제 복구가 끝난 뒤 다시 시도해 주세요.",
	"backups.refusal_undoable_deletes_generic": "백업 이후 실행 취소할 수 있는 삭제가 남아 있어 복원이 거부되었습니다.",
	"backups.refusal_unknown": "지금은 이 백업을 복원할 수 없습니다. 상태를 확인한 뒤 다시 시도해 주세요.",
	"backups.request_failed": "백업 복원 요청을 처리하지 못했습니다. 서버 연결을 확인한 뒤 다시 시도해 주세요.",
	"error.ipc_validation": "IPC 응답 검증 오류: 필드 '{field}' 형식이 올바르지 않습니다.",
	"error.path_redacted": "[경로]",
	"settings.throttle_full_label": "최대 성능 (Full)",
	"settings.throttle_full_hint": "설정한 워커를 모두 사용 — 쿨다운 없는 최고 속도 (완료 시 0% 유휴)",
	"settings.throttle_balanced_label": "균형",
	"settings.throttle_balanced_hint": "워커 자동 분배, 딜레이 없는 쾌속 처리 (완료 시 0% 유휴)",
	"settings.throttle_eco_label": "절약",
	"settings.throttle_eco_hint": "워커 1/4 사용 및 쿨다운 적용 — 저발열/저소음 모드",
	"settings.best_copy_archival_label": "원본 예상",
	"settings.best_copy_archival_hint": "코덱 변환 여부와 상관없이 진짜 원본에 가장 가까울 것으로 예상되는 파일 우선 선택",
	"settings.best_copy_space_saving_label": "화질 대비 고효율",
	"settings.best_copy_space_saving_hint": "시각적 화질이 비슷하다면 고효율 코덱(HEVC/AV1)의 소용량 사본을 우선 보존",
	"settings.best_copy_max_quality_label": "최고 화질 우선",
	"settings.best_copy_max_quality_hint": "인코더 태그나 변환 여부에 관계없이 절대적 스펙(해상도/비트레이트)이 높은 사본을 보존",
	"settings.best_copy_min_size_label": "최소 용량 우선",
	"settings.best_copy_min_size_hint": "화질이나 스펙에 상관없이 오로지 파일 크기가 가장 작은 사본을 보존하여 공간 극대화",
	"settings.best_copy_compatible_label": "범용 호환 우선",
	"settings.best_copy_compatible_hint": "다양한 기기에서 즉시 재생이 가능한 H.264 코덱 및 MP4 컨테이너 사본 우선 보존",
	"settings.best_copy_max_resolution_label": "최고 해상도 우선",
	"settings.best_copy_max_resolution_hint": "비트레이트나 코덱 효율보다 오로지 화면 해상도(가로x세로)가 가장 큰 사본을 우선 보존",
	"bootstrap.request_failed": "시작 상태 요청에 실패했습니다.",
	"bootstrap.invalid_response": "시작 상태 응답을 확인할 수 없습니다. 서버와 앱 버전을 확인해 주세요.",
	"export.header_group_id": "그룹ID",
	"export.header_trust": "신뢰도",
	"export.header_is_keep_recommended": "보관추천여부",
	"export.header_is_target_for_cleanup": "정리대상여부",
	"export.header_file_id": "파일ID",
	"export.header_file_name": "파일명",
	"export.header_full_path": "전체경로",
	"export.header_size_bytes": "용량(바이트)",
	"export.header_resolution": "해상도",
	"export.header_bitrate_bps": "비트레이트(bps)",
	"export.header_duration_ms": "길이(ms)",
	"export.header_codec": "코덱",
	"export.header_container": "컨테이너",
	"playground.head_title": "dupesift — 디자인 토큰",
	"playground.title": "디자인 토큰",
	"playground.desc": "값은 tokens.css에서 실시간으로 읽고, token 이름은 tokens.ts와의 일치 테스트로 보호합니다.",
	"playground.specimen": "Rosso Corsa — dupesift 中복 영상 검출",
	"playground.folder_placeholder": "탐색할 폴더 경로"
};
// src/lib/ipc/validate.ts
var PRODUCT_ID = "dupesift";
var WIRE_TRUST_LEVELS = [
	"Exact",
	"VeryLikely",
	"Possible"
];
var WIRE_REVIEW_STATUSES = [
	"Unreviewed",
	"Hold",
	"Done"
];
var WIRE_BEST_COPY_REASONS = [
	"single_copy",
	"likely_original",
	"pixels",
	"encoder",
	"sharpness",
	"dct",
	"bpp",
	"bitrate",
	"size",
	"id"
];
function validateEngineStatus(raw) {
	const cmd = "engine_status";
	const o = expectObject(cmd, "(root)", raw);
	const state = o.state;
	if (state !== "starting" && state !== "running" && state !== "degraded" && state !== "shutting_down" && state !== "failed") throw new IpcValidationError(cmd, "state", state);
	return {
		state,
		message: expectStringOrNull(cmd, "message", o.message),
		ffmpeg_available: expectBoolean(cmd, "ffmpeg_available", o.ffmpeg_available),
		db_accessible: expectBoolean(cmd, "db_accessible", o.db_accessible),
		matching: o.matching === void 0 ? false : expectBoolean(cmd, "matching", o.matching)
	};
}
var IpcValidationError = class extends Error {
	command;
	field;
	received;
	constructor(command, field, received) {
		super(`IPC '${command}' validation failed: field '${field}' unexpected (received: ${JSON.stringify(received)})`);
		this.command = command;
		this.field = field;
		this.received = received;
		this.name = "IpcValidationError";
	}
};
function expectNumber(cmd, field, v) {
	if (typeof v !== "number") throw new IpcValidationError(cmd, field, v);
	return v;
}
function expectNumberOptional(cmd, field, v) {
	if (v === void 0) return void 0;
	if (typeof v !== "number") throw new IpcValidationError(cmd, field, v);
	return v;
}
function expectNumberOrNull(cmd, field, v) {
	if (v !== null && typeof v !== "number") throw new IpcValidationError(cmd, field, v);
	return v;
}
function expectNumberOrNullOptional(cmd, field, v) {
	if (v === void 0) return void 0;
	return expectNumberOrNull(cmd, field, v);
}
function expectSafeIntegerOrNullOptional(cmd, field, v) {
	if (v === void 0 || v === null) return v;
	if (typeof v !== "number" || !Number.isSafeInteger(v)) throw new IpcValidationError(cmd, field, v);
	return v;
}
function expectBoolean(cmd, field, v) {
	if (typeof v !== "boolean") throw new IpcValidationError(cmd, field, v);
	return v;
}
function expectBooleanOptional(cmd, field, v) {
	if (v === void 0) return void 0;
	if (typeof v !== "boolean") throw new IpcValidationError(cmd, field, v);
	return v;
}
function expectString(cmd, field, v) {
	if (typeof v !== "string") throw new IpcValidationError(cmd, field, v);
	return v;
}
var FOLDER_MATCH_MODES = ["all", "across_roots_only"];
function expectFolderMatchMode(cmd, v) {
	return expectOneOf(cmd, "folder_match_mode", v, FOLDER_MATCH_MODES);
}
function expectStringOrNull(cmd, field, v) {
	if (v !== null && typeof v !== "string") throw new IpcValidationError(cmd, field, v);
	return v;
}
function expectArray(cmd, field, v) {
	if (!Array.isArray(v)) throw new IpcValidationError(cmd, field, v);
	return v;
}
function expectStringArray(cmd, field, v) {
	const arr = expectArray(cmd, field, v);
	arr.forEach((item, i) => {
		if (typeof item !== "string") throw new IpcValidationError(cmd, `${field}[${i}]`, item);
	});
	return arr;
}
function expectObject(cmd, field, v) {
	if (typeof v !== "object" || v === null || Array.isArray(v)) throw new IpcValidationError(cmd, field, v);
	return v;
}
var RUN_STATES = [
	"idle",
	"running",
	"paused",
	"stopping"
];
function expectRunStateOptional(cmd, field, v) {
	return v === void 0 ? void 0 : expectOneOf(cmd, field, v, RUN_STATES);
}
var PASS_OUTCOMES = [
	"none",
	"completed",
	"failed",
	"cancelled"
];
function expectPassOutcomeOptional(cmd, field, v) {
	return v === void 0 ? void 0 : expectOneOf(cmd, field, v, PASS_OUTCOMES);
}
var PRECISE_PHASES = [
	"idle",
	"extracting",
	"verifying",
	"unavailable"
];
function expectPrecisePhaseOptional(cmd, field, v) {
	return v === void 0 ? void 0 : expectOneOf(cmd, field, v, PRECISE_PHASES);
}
var LOG_LEVELS = [
	"error",
	"warn",
	"info",
	"debug",
	"trace"
];
function expectLogLevel(cmd, field, v) {
	return expectOneOf(cmd, field, v, LOG_LEVELS);
}
function expectLogLevelOrNull(cmd, field, v) {
	if (v === null) return null;
	return expectLogLevel(cmd, field, v);
}
function expectLogLevelOrNullOptional(cmd, field, v) {
	if (v === void 0) return void 0;
	return expectLogLevelOrNull(cmd, field, v);
}
function expectTimestampMs(cmd, field, v) {
	if (typeof v !== "number" || !Number.isSafeInteger(v) || v < 0) throw new IpcValidationError(cmd, field, v);
	return v;
}
function expectNumberRecordOptional(cmd, field, v) {
	if (v === void 0) return void 0;
	const o = expectObject(cmd, field, v);
	const out = {};
	for (const [key, value] of Object.entries(o)) out[key] = expectNumber(cmd, `${field}.${key}`, value);
	return out;
}
function validateProgressSnapshot(cmd, raw) {
	const o = expectObject(cmd, "(root)", raw);
	return {
		pending: expectNumber(cmd, "pending", o.pending),
		running: expectNumber(cmd, "running", o.running),
		done: expectNumber(cmd, "done", o.done),
		failed: expectNumber(cmd, "failed", o.failed),
		cpu_usage_permille: expectNumberOptional(cmd, "cpu_usage_permille", o.cpu_usage_permille),
		rss_bytes: expectNumberOptional(cmd, "rss_bytes", o.rss_bytes),
		throughput_bytes_per_sec: expectNumberOptional(cmd, "throughput_bytes_per_sec", o.throughput_bytes_per_sec),
		pending_bytes: expectNumberOptional(cmd, "pending_bytes", o.pending_bytes),
		current_files: o.current_files === void 0 ? void 0 : expectStringArray(cmd, "current_files", o.current_files),
		partial_pending: expectNumberOptional(cmd, "partial_pending", o.partial_pending),
		partial_running: expectNumberOptional(cmd, "partial_running", o.partial_running),
		partial_done: expectNumberOptional(cmd, "partial_done", o.partial_done),
		partial_skipped: expectNumberRecordOptional(cmd, "partial_skipped", o.partial_skipped),
		partial_failed: expectNumberOptional(cmd, "partial_failed", o.partial_failed),
		roots: o.roots === void 0 ? void 0 : expectArray(cmd, "roots", o.roots).map((item, i) => {
			const root = expectObject(cmd, `roots[${i}]`, item);
			return {
				root: expectString(cmd, `roots[${i}].root`, root.root),
				pending: expectNumber(cmd, `roots[${i}].pending`, root.pending),
				done: expectNumber(cmd, `roots[${i}].done`, root.done),
				failed: expectNumber(cmd, `roots[${i}].failed`, root.failed)
			};
		}),
		folder_scanning: expectBooleanOptional(cmd, "folder_scanning", o.folder_scanning),
		scan_discovered: expectNumberOptional(cmd, "scan_discovered", o.scan_discovered),
		groups_revision: expectNumberOptional(cmd, "groups_revision", o.groups_revision),
		run_state: expectRunStateOptional(cmd, "run_state", o.run_state),
		run_generation: expectNumberOptional(cmd, "run_generation", o.run_generation),
		pass_done: expectNumberOptional(cmd, "pass_done", o.pass_done),
		pass_total: expectNumberOptional(cmd, "pass_total", o.pass_total),
		pass_started_at: expectNumberOptional(cmd, "pass_started_at", o.pass_started_at),
		last_pass_finished_at: expectNumberOptional(cmd, "last_pass_finished_at", o.last_pass_finished_at),
		last_pass_processed: expectNumberOptional(cmd, "last_pass_processed", o.last_pass_processed),
		last_pass_failed: expectNumberOptional(cmd, "last_pass_failed", o.last_pass_failed),
		last_pass_outcome: expectPassOutcomeOptional(cmd, "last_pass_outcome", o.last_pass_outcome),
		missing_holds: expectNumberOptional(cmd, "missing_holds", o.missing_holds),
		precise_pending: expectNumberOptional(cmd, "precise_pending", o.precise_pending),
		precise_done: expectNumberOptional(cmd, "precise_done", o.precise_done),
		precise_failed: expectNumberOptional(cmd, "precise_failed", o.precise_failed),
		precise_phase: expectPrecisePhaseOptional(cmd, "precise_phase", o.precise_phase),
		precise_unavailable_reason: o.precise_unavailable_reason === void 0 ? void 0 : expectStringOrNull(cmd, "precise_unavailable_reason", o.precise_unavailable_reason),
		gpu_inference_fallback_reason: o.gpu_inference_fallback_reason === void 0 ? void 0 : expectStringOrNull(cmd, "gpu_inference_fallback_reason", o.gpu_inference_fallback_reason),
		precise_last_pass_finished_at: expectNumberOptional(cmd, "precise_last_pass_finished_at", o.precise_last_pass_finished_at),
		precise_paused: expectBooleanOptional(cmd, "precise_paused", o.precise_paused)
	};
}
function validateFolderStatArray(cmd, raw) {
	return expectArray(cmd, "(root)", raw).map((item, i) => {
		const o = expectObject(cmd, `[${i}]`, item);
		return {
			root_path: expectString(cmd, `[${i}].root_path`, o.root_path),
			last_scan_at: expectNumber(cmd, `[${i}].last_scan_at`, o.last_scan_at),
			files_seen: expectNumber(cmd, `[${i}].files_seen`, o.files_seen),
			bytes_seen: expectNumber(cmd, `[${i}].bytes_seen`, o.bytes_seen)
		};
	});
}
function validateLearnedEmbeddingsCleared(cmd, raw) {
	const n = expectNumber(cmd, "(root)", raw);
	if (!Number.isInteger(n) || n < 0) throw new IpcValidationError(cmd, "(root)", raw);
	return n;
}
function expectProtocolVersion(cmd, field, raw) {
	const n = expectNumber(cmd, field, raw);
	if (!Number.isSafeInteger(n) || n < 0) throw new IpcValidationError(cmd, field, raw);
	return n;
}
function validatePingVersion(cmd, raw) {
	if (typeof raw === "number") return {
		product: null,
		protocolVersion: expectProtocolVersion(cmd, "(root)", raw)
	};
	const o = expectObject(cmd, "(root)", raw);
	const product = expectString(cmd, "product", o.product);
	if (product !== "dupesift") return {
		product,
		protocolVersion: 0
	};
	return {
		product,
		protocolVersion: expectProtocolVersion(cmd, "protocol_version", o.protocol_version)
	};
}
function validateStringResponse(cmd, raw) {
	return expectString(cmd, "(root)", raw);
}
function parseWireErrorBody(raw) {
	if (typeof raw !== "object" || raw === null || Array.isArray(raw)) return {};
	const o = raw;
	const out = {};
	if (typeof o.code === "string") out.code = o.code;
	if (typeof o.error === "string") out.error = o.error;
	if (typeof o.detail === "string") out.detail = o.detail;
	if (typeof o.params === "object" && o.params !== null && !Array.isArray(o.params)) {
		const validParams = {};
		for (const [key, value] of Object.entries(o.params)) if (typeof value === "string") validParams[key] = value;
		out.params = validParams;
	}
	return out;
}
var BOOTSTRAP_PHASES = [
	"inspecting",
	"awaiting_update_decision",
	"applying_update",
	"running",
	"update_failed",
	"update_decision_recovery_required"
];
var BOOTSTRAP_CHOICES = ["migrate", "rebuild"];
var DB_PATH_SOURCES = [
	"env",
	"saved",
	"default"
];
var WIRE_BACKUP_KINDS = [
	"after_delete",
	"before_update",
	"before_rebuild",
	"before_restore"
];
var WIRE_RESTORE_REFUSAL_CODES = [
	"restore.backup_not_found",
	"restore.backup_unreadable",
	"restore.backup_changed",
	"restore.pending_deletes",
	"restore.undoable_deletes",
	"restore.update_running"
];
var WIRE_RESTORE_OUTCOME_CODES = [...WIRE_RESTORE_REFUSAL_CODES, "restore.failed"];
function validateLibrarySummary(cmd, field, raw) {
	const o = expectObject(cmd, field, raw);
	return {
		schema_version: expectNonNegativeSafeInt(cmd, `${field}.schema_version`, o.schema_version),
		files: expectNonNegativeSafeInt(cmd, `${field}.files`, o.files),
		decisions: expectNonNegativeSafeInt(cmd, `${field}.decisions`, o.decisions),
		folders: expectStringArray(cmd, `${field}.folders`, o.folders)
	};
}
function validateBackupList(cmd, raw) {
	const o = expectObject(cmd, "(root)", raw);
	const backups = expectArray(cmd, "backups", o.backups).map((item, i) => {
		const e = expectObject(cmd, `backups[${i}]`, item);
		const name = expectString(cmd, `backups[${i}].name`, e.name);
		if (name.length === 0) throw new IpcValidationError(cmd, `backups[${i}].name`, e.name);
		return {
			name,
			kind: expectOneOf(cmd, `backups[${i}].kind`, e.kind, WIRE_BACKUP_KINDS),
			created_at: expectNonNegativeSafeInt(cmd, `backups[${i}].created_at`, e.created_at),
			size_bytes: expectNonNegativeSafeInt(cmd, `backups[${i}].size_bytes`, e.size_bytes),
			schema_version: e.schema_version === null ? null : expectNonNegativeSafeInt(cmd, `backups[${i}].schema_version`, e.schema_version),
			restorable: expectBoolean(cmd, `backups[${i}].restorable`, e.restorable)
		};
	});
	let pending_restore;
	if (o.pending_restore === null) pending_restore = null;
	else {
		const p = expectObject(cmd, "pending_restore", o.pending_restore);
		const name = expectString(cmd, "pending_restore.name", p.name);
		if (name.length === 0) throw new IpcValidationError(cmd, "pending_restore.name", p.name);
		pending_restore = {
			name,
			requested_at: expectNonNegativeSafeInt(cmd, "pending_restore.requested_at", p.requested_at)
		};
	}
	let last_restore;
	if (o.last_restore === null) last_restore = null;
	else {
		const l = expectObject(cmd, "last_restore", o.last_restore);
		const code = l.code === void 0 || l.code === null ? null : expectOneOf(cmd, "last_restore.code", l.code, WIRE_RESTORE_OUTCOME_CODES);
		const reason = l.reason === void 0 ? null : expectStringOrNull(cmd, "last_restore.reason", l.reason);
		const before_restore = l.before_restore === void 0 ? null : expectStringOrNull(cmd, "last_restore.before_restore", l.before_restore);
		last_restore = {
			name: expectString(cmd, "last_restore.name", l.name),
			ok: expectBoolean(cmd, "last_restore.ok", l.ok),
			code,
			reason,
			finished_at: expectNonNegativeSafeInt(cmd, "last_restore.finished_at", l.finished_at),
			before_restore
		};
	}
	return {
		backups,
		pending_restore,
		last_restore
	};
}
function validateRestorePreview(cmd, raw) {
	const o = expectObject(cmd, "(root)", raw);
	const name = expectString(cmd, "name", o.name);
	if (name.length === 0) throw new IpcValidationError(cmd, "name", o.name);
	let refusal;
	if (o.refusal === null) refusal = null;
	else {
		const r = expectObject(cmd, "refusal", o.refusal);
		refusal = {
			code: expectOneOf(cmd, "refusal.code", r.code, WIRE_RESTORE_REFUSAL_CODES),
			params: parseParamMap(cmd, "refusal.params", r.params)
		};
	}
	return {
		name,
		backup: validateLibrarySummary(cmd, "backup", o.backup),
		current: o.current === null ? null : validateLibrarySummary(cmd, "current", o.current),
		folders_added: expectStringArray(cmd, "folders_added", o.folders_added),
		folders_removed: expectStringArray(cmd, "folders_removed", o.folders_removed),
		needs_update: expectBoolean(cmd, "needs_update", o.needs_update),
		undoable_deletes: expectNonNegativeSafeInt(cmd, "undoable_deletes", o.undoable_deletes),
		refusal
	};
}
function validateRestoreRequestResult(cmd, raw) {
	const o = expectObject(cmd, "(root)", raw);
	const preview = validateRestorePreview(cmd, raw);
	if (o.restart_required !== true) throw new IpcValidationError(cmd, "restart_required", o.restart_required);
	return {
		...preview,
		restart_required: true
	};
}
function validateCancelRestoreResult(cmd, raw) {
	return { cancelled: expectBoolean(cmd, "cancelled", expectObject(cmd, "(root)", raw).cancelled) };
}
function parseNonNegativeDecimalParam(cmd, field, raw) {
	if (typeof raw !== "string" || !/^\d+$/.test(raw)) throw new IpcValidationError(cmd, field, raw);
	const n = Number(raw);
	if (!Number.isSafeInteger(n) || n < 0) throw new IpcValidationError(cmd, field, raw);
	return n;
}
function validateRelocationSuggestion(cmd, raw) {
	const wire = validateActionResult(cmd, raw);
	if (!wire.accepted) throw new IpcValidationError(cmd, "accepted", wire.accepted);
	if (wire.code === "RELOCATE_NO_SUGGESTION") return { code: "RELOCATE_NO_SUGGESTION" };
	if (wire.code === "RELOCATE_SUGGESTED") {
		const old = expectString(cmd, "params.old", wire.params.old);
		if (old.trim().length === 0) throw new IpcValidationError(cmd, "params.old", wire.params.old);
		const matched = parseNonNegativeDecimalParam(cmd, "params.matched", wire.params.matched);
		const sampled = parseNonNegativeDecimalParam(cmd, "params.sampled", wire.params.sampled);
		if (sampled < 1 || matched > sampled) throw new IpcValidationError(cmd, "params.sampled", wire.params.sampled);
		return {
			code: "RELOCATE_SUGGESTED",
			old,
			matched,
			sampled
		};
	}
	throw new IpcValidationError(cmd, "code", wire.code);
}
function validateBootstrapState(cmd, raw) {
	const o = expectObject(cmd, "(root)", raw);
	const choices = expectArray(cmd, "allowed_choices", o.allowed_choices).map((choice, i) => expectOneOf(cmd, `allowed_choices[${i}]`, choice, BOOTSTRAP_CHOICES));
	const location = o.db_location === void 0 ? void 0 : expectObject(cmd, "db_location", o.db_location);
	return {
		db_location: location && {
			path: expectString(cmd, "db_location.path", location.path),
			source: expectOneOf(cmd, "db_location.source", location.source, DB_PATH_SOURCES)
		},
		phase: expectOneOf(cmd, "phase", o.phase, BOOTSTRAP_PHASES),
		plan_id: expectStringOrNull(cmd, "plan_id", o.plan_id),
		operation_id: expectStringOrNull(cmd, "operation_id", o.operation_id),
		allowed_choices: choices,
		retry_available: expectBoolean(cmd, "retry_available", o.retry_available),
		message: o.message === void 0 ? void 0 : expectStringOrNull(cmd, "message", o.message),
		code: o.code === void 0 ? void 0 : expectStringOrNull(cmd, "code", o.code),
		params: o.params === void 0 ? void 0 : parseParamMap(cmd, "params", o.params)
	};
}
function validateClusterStats(cmd, raw) {
	const o = expectObject(cmd, "(root)", raw);
	return {
		cluster_count: expectNumber(cmd, "cluster_count", o.cluster_count),
		reclaimable_bytes: expectNumber(cmd, "reclaimable_bytes", o.reclaimable_bytes)
	};
}
function validateClusterTabCounts(cmd, raw) {
	const o = expectObject(cmd, "(root)", raw);
	return {
		all: expectNumber(cmd, "all", o.all),
		exact: expectNumber(cmd, "exact", o.exact),
		very_likely: expectNumber(cmd, "very_likely", o.very_likely),
		possible: expectNumber(cmd, "possible", o.possible),
		unreviewed: expectNumber(cmd, "unreviewed", o.unreviewed),
		hold: expectNumber(cmd, "hold", o.hold),
		done: expectNumber(cmd, "done", o.done)
	};
}
function validateFileDetail(cmd, prefix, raw) {
	const o = expectObject(cmd, prefix, raw);
	return {
		file_id: expectNumber(cmd, `${prefix}.file_id`, o.file_id),
		path: expectString(cmd, `${prefix}.path`, o.path),
		size_bytes: expectNumber(cmd, `${prefix}.size_bytes`, o.size_bytes),
		width: expectNumberOrNull(cmd, `${prefix}.width`, o.width),
		height: expectNumberOrNull(cmd, `${prefix}.height`, o.height),
		duration_ms: expectNumberOrNull(cmd, `${prefix}.duration_ms`, o.duration_ms),
		bitrate_bps: expectNumberOrNull(cmd, `${prefix}.bitrate_bps`, o.bitrate_bps),
		codec: expectStringOrNull(cmd, `${prefix}.codec`, o.codec),
		container: expectStringOrNull(cmd, `${prefix}.container`, o.container),
		is_best: expectBoolean(cmd, `${prefix}.is_best`, o.is_best),
		thumbnail: expectStringOrNull(cmd, `${prefix}.thumbnail`, o.thumbnail),
		thumbnail_revision: typeof o.thumbnail_revision === "string" ? o.thumbnail_revision : ""
	};
}
function expectPositiveSafeIntegerOrNull(cmd, field, v) {
	if (v === null) return null;
	if (typeof v !== "number" || !Number.isSafeInteger(v) || v <= 0) throw new IpcValidationError(cmd, field, v);
	return v;
}
function expectReasonOrNull(cmd, field, v) {
	if (v === null) return null;
	return expectOneOf(cmd, field, v, WIRE_BEST_COPY_REASONS);
}
function validateGroupBestArray(cmd, prefix, raw) {
	return expectArray(cmd, prefix, raw).map((item, idx) => {
		const itemPrefix = `${prefix}[${idx}]`;
		const g = expectObject(cmd, itemPrefix, item);
		const byModeRaw = expectObject(cmd, `${itemPrefix}.by_mode`, g.by_mode);
		const reasonRaw = expectObject(cmd, `${itemPrefix}.reason_by_mode`, g.reason_by_mode);
		return {
			group_id: expectNumber(cmd, `${itemPrefix}.group_id`, g.group_id),
			by_mode: {
				archival: expectPositiveSafeIntegerOrNull(cmd, `${itemPrefix}.by_mode.archival`, byModeRaw.archival),
				space_saving: expectPositiveSafeIntegerOrNull(cmd, `${itemPrefix}.by_mode.space_saving`, byModeRaw.space_saving),
				max_quality: expectPositiveSafeIntegerOrNull(cmd, `${itemPrefix}.by_mode.max_quality`, byModeRaw.max_quality),
				min_size: expectPositiveSafeIntegerOrNull(cmd, `${itemPrefix}.by_mode.min_size`, byModeRaw.min_size),
				compatible: expectPositiveSafeIntegerOrNull(cmd, `${itemPrefix}.by_mode.compatible`, byModeRaw.compatible),
				max_resolution: expectPositiveSafeIntegerOrNull(cmd, `${itemPrefix}.by_mode.max_resolution`, byModeRaw.max_resolution)
			},
			reason_by_mode: {
				archival: expectReasonOrNull(cmd, `${itemPrefix}.reason_by_mode.archival`, reasonRaw.archival),
				space_saving: expectReasonOrNull(cmd, `${itemPrefix}.reason_by_mode.space_saving`, reasonRaw.space_saving),
				max_quality: expectReasonOrNull(cmd, `${itemPrefix}.reason_by_mode.max_quality`, reasonRaw.max_quality),
				min_size: expectReasonOrNull(cmd, `${itemPrefix}.reason_by_mode.min_size`, reasonRaw.min_size),
				compatible: expectReasonOrNull(cmd, `${itemPrefix}.reason_by_mode.compatible`, reasonRaw.compatible),
				max_resolution: expectReasonOrNull(cmd, `${itemPrefix}.reason_by_mode.max_resolution`, reasonRaw.max_resolution)
			}
		};
	});
}
function clusterInteger(cmd, field, value, min = 0) {
	if (typeof value !== "number" || !Number.isSafeInteger(value) || value < min) throw new IpcValidationError(cmd, field, value);
	return value;
}
function viewToken(cmd, field, value) {
	const token = expectString(cmd, field, value);
	if (!/^[a-f0-9]{64}$/.test(token)) throw new IpcValidationError(cmd, field, value);
	return token;
}
function validateClusterPage(raw) {
	const cmd = "list_clusters";
	const o = expectObject(cmd, "(root)", raw);
	return {
		token: viewToken(cmd, "view_token", o.view_token),
		revision: clusterInteger(cmd, "revision", o.revision),
		total: clusterInteger(cmd, "total", o.total),
		items: validateClusterSummaryArray(cmd, o.items)
	};
}
var WIRE_LOWER_REVIEW_STATUSES = [
	"unreviewed",
	"hold",
	"done"
];
function validateClusterLocation(raw) {
	if (raw === null) return null;
	const cmd = "cluster_locate";
	const o = expectObject(cmd, "(root)", raw);
	const review = expectOneOf(cmd, "review", o.review, WIRE_LOWER_REVIEW_STATUSES);
	const index = clusterInteger(cmd, "index", o.index);
	const total = clusterInteger(cmd, "total", o.total);
	if (index >= total) throw new IpcValidationError(cmd, "index", index);
	return {
		review,
		index,
		total,
		token: viewToken(cmd, "view_token", o.view_token),
		revision: clusterInteger(cmd, "revision", o.revision)
	};
}
function validateClusterChanges(raw) {
	const cmd = "cluster_changes";
	const o = expectObject(cmd, "(root)", raw);
	if (o.kind === "reset") {
		if (o.reason !== "no_compatible_delta") throw new IpcValidationError(cmd, "reason", o.reason);
		return { kind: "reset" };
	}
	const base = viewToken(cmd, "base_token", o.base_token);
	if (o.kind === "unchanged") return {
		kind: "unchanged",
		base
	};
	if (o.kind !== "delta") throw new IpcValidationError(cmd, "kind", o.kind);
	const counts = validateClusterTabCounts(cmd, o.tab_counts);
	for (const [key, value] of Object.entries(counts)) clusterInteger(cmd, key, value);
	return {
		kind: "delta",
		base,
		token: viewToken(cmd, "next_token", o.next_token),
		revision: clusterInteger(cmd, "revision", o.revision),
		total: clusterInteger(cmd, "total", o.total),
		counts,
		removed: expectArray(cmd, "removed_ids", o.removed_ids).map((id) => clusterInteger(cmd, "removed_ids", id, 1)),
		upserts: expectArray(cmd, "upserts", o.upserts).map((item) => {
			const row = expectObject(cmd, "upserts[]", item);
			const summary = validateClusterSummaryArray(cmd, [row.summary])[0];
			if (!summary || !summary.members.length) throw new IpcValidationError(cmd, "summary", row.summary);
			clusterInteger(cmd, "cluster_id", summary.cluster_id, 1);
			return {
				index: clusterInteger(cmd, "index", row.index),
				summary
			};
		})
	};
}
function validateClusterSummaryArray(cmd, raw) {
	return expectArray(cmd, "(root)", raw).map((item, i) => {
		const o = expectObject(cmd, `[${i}]`, item);
		return {
			cluster_id: expectNumber(cmd, `[${i}].cluster_id`, o.cluster_id),
			representative_trust: expectOneOf(cmd, `[${i}].representative_trust`, o.representative_trust, WIRE_TRUST_LEVELS),
			best_file_id: expectNumberOrNull(cmd, `[${i}].best_file_id`, o.best_file_id),
			intro_outro: expectBoolean(cmd, `[${i}].intro_outro`, o.intro_outro),
			members: validateClusterMemberDetailArray(cmd, expectArray(cmd, `[${i}].members`, o.members)),
			review_status: expectOneOf(cmd, `[${i}].review_status`, o.review_status, WIRE_REVIEW_STATUSES),
			learned_grades: expectArray(cmd, "learned_grades", o.learned_grades).map((rawPair) => {
				const pair = expectObject(cmd, "learned_grades[]", rawPair);
				const a = expectNumber(cmd, "file_a", pair.file_a);
				const b = expectNumber(cmd, "file_b", pair.file_b);
				if (!Number.isSafeInteger(a) || !Number.isSafeInteger(b) || a <= 0 || b <= a) throw new IpcValidationError(cmd, "learned_grades", pair);
				return {
					file_a: a,
					file_b: b,
					grade: expectOneOf(cmd, "grade", pair.grade, ["CONFIRMED", "NEEDS_REVIEW"])
				};
			}),
			group_best: validateGroupBestArray(cmd, `[${i}].group_best`, o.group_best),
			origin: o.origin === void 0 || o.origin === null ? void 0 : expectOneOf(cmd, `[${i}].origin`, o.origin, ["phash", "learned"])
		};
	});
}
function validateClusterMemberDetailArray(cmd, raw) {
	return expectArray(cmd, "(root)", raw).map((item, i) => {
		const o = expectObject(cmd, `[${i}]`, item);
		const extraSimilarCount = expectNumber(cmd, `[${i}].extra_similar_count`, o.extra_similar_count);
		if (!Number.isSafeInteger(extraSimilarCount) || extraSimilarCount < 0) throw new IpcValidationError(cmd, `[${i}].extra_similar_count`, o.extra_similar_count);
		return {
			file: validateFileDetail(cmd, `[${i}].file`, o.file),
			trust: expectOneOf(cmd, `[${i}].trust`, o.trust, WIRE_TRUST_LEVELS),
			group_id: expectNumber(cmd, `[${i}].group_id`, o.group_id),
			extra_similar_count: extraSimilarCount
		};
	});
}
function validateKept(raw) {
	const cmd = "keep_redownloads";
	const o = expectObject(cmd, "(root)", raw);
	const files = expectNumber(cmd, "files", o.files);
	if (!Number.isSafeInteger(files) || files < 0) throw new IpcValidationError(cmd, "files", files);
	return {
		files,
		token: viewToken(cmd, "undo_token", o.undo_token)
	};
}
function validateRedownloadCount(cmd, raw) {
	return clusterInteger(cmd, "(root)", raw);
}
function validateRedownloads(cmd, raw) {
	return expectArray(cmd, "(root)", raw).map((item, i) => {
		const o = expectObject(cmd, `[${i}]`, item);
		return {
			file_id: expectNumber(cmd, `[${i}].file_id`, o.file_id),
			path: expectString(cmd, `[${i}].path`, o.path),
			size_bytes: expectNumber(cmd, `[${i}].size_bytes`, o.size_bytes),
			deleted_at: expectNumber(cmd, `[${i}].deleted_at`, o.deleted_at),
			deleted_path: expectString(cmd, `[${i}].deleted_path`, o.deleted_path)
		};
	});
}
function validateMissingHolds(cmd, raw) {
	return expectArray(cmd, "(root)", raw).map((item, i) => {
		const o = expectObject(cmd, `[${i}]`, item);
		return {
			dir_key: expectString(cmd, `[${i}].dir_key`, o.dir_key),
			dir_path: expectString(cmd, `[${i}].dir_path`, o.dir_path),
			file_count: expectNumber(cmd, `[${i}].file_count`, o.file_count),
			revision: expectNumber(cmd, `[${i}].revision`, o.revision),
			first_seen_at: expectNumber(cmd, `[${i}].first_seen_at`, o.first_seen_at),
			last_seen_at: expectNumber(cmd, `[${i}].last_seen_at`, o.last_seen_at),
			last_online_at: expectNumberOrNull(cmd, `[${i}].last_online_at`, o.last_online_at)
		};
	});
}
function parseParamMap(cmd, field, raw) {
	if (raw === void 0 || raw === null) return {};
	const obj = expectObject(cmd, field, raw);
	const out = {};
	for (const [k, v] of Object.entries(obj)) out[k] = expectString(cmd, `${field}.${k}`, v);
	return out;
}
function validateDeleteResult(cmd, raw) {
	const o = expectObject(cmd, "(root)", raw);
	const ids = expectArray(cmd, "removed_file_ids", o.removed_file_ids);
	ids.forEach((id, i) => expectNumber(cmd, `removed_file_ids[${i}]`, id));
	return {
		ok: expectBoolean(cmd, "ok", o.ok),
		removed_file_ids: ids,
		reclaimed_bytes: expectNumber(cmd, "reclaimed_bytes", o.reclaimed_bytes),
		detail: expectString(cmd, "detail", o.detail),
		batch_id: expectSafeIntegerOrNullOptional(cmd, "batch_id", o.batch_id) ?? null,
		reject_code: o.reject_code === void 0 ? null : expectStringOrNull(cmd, "reject_code", o.reject_code),
		code: o.code === void 0 ? null : expectStringOrNull(cmd, "code", o.code),
		params: parseParamMap(cmd, "params", o.params)
	};
}
function validateDeleteResultArray(cmd, raw) {
	return expectArray(cmd, "(root)", raw).map((item, i) => validateDeleteResult(`${cmd}[${i}]`, item));
}
function validateBrowseDirectory(cmd, raw) {
	const o = expectObject(cmd, "(root)", raw);
	const entries = expectArray(cmd, "entries", o.entries).map((entry, i) => {
		const e = expectObject(cmd, `entries[${i}]`, entry);
		return {
			name: expectString(cmd, `entries[${i}].name`, e.name),
			path: expectString(cmd, `entries[${i}].path`, e.path),
			has_subdirs: expectBoolean(cmd, `entries[${i}].has_subdirs`, e.has_subdirs)
		};
	});
	return {
		current_path: expectString(cmd, "current_path", o.current_path),
		parent_path: expectStringOrNull(cmd, "parent_path", o.parent_path),
		base_path: expectString(cmd, "base_path", o.base_path),
		entries,
		exists: expectBoolean(cmd, "exists", o.exists),
		readable: expectBoolean(cmd, "readable", o.readable),
		error: o.error === void 0 ? null : expectStringOrNull(cmd, "error", o.error),
		code: o.code === void 0 ? null : expectStringOrNull(cmd, "code", o.code),
		params: parseParamMap(cmd, "params", o.params)
	};
}
function validateUndoResult(cmd, raw) {
	const o = expectObject(cmd, "(root)", raw);
	const restoredIds = expectArray(cmd, "restored_file_ids", o.restored_file_ids);
	restoredIds.forEach((id, i) => expectNumber(cmd, `restored_file_ids[${i}]`, id));
	return {
		ok: expectBoolean(cmd, "ok", o.ok),
		group_id: expectNumberOrNull(cmd, "group_id", o.group_id),
		restored_file_ids: restoredIds,
		missing_paths: expectStringArray(cmd, "missing_paths", o.missing_paths),
		code: o.code === void 0 ? null : expectStringOrNull(cmd, "code", o.code),
		params: parseParamMap(cmd, "params", o.params),
		detail: expectString(cmd, "detail", o.detail)
	};
}
function validateUndoResultArray(cmd, raw) {
	return expectArray(cmd, "(root)", raw).map((item, i) => validateUndoResult(`${cmd}[${i}]`, item));
}
function validateActionResult(cmd, raw) {
	const o = expectObject(cmd, "(root)", raw);
	return {
		accepted: expectBoolean(cmd, "accepted", o.accepted),
		detail: expectString(cmd, "detail", o.detail),
		code: o.code === void 0 ? null : expectStringOrNull(cmd, "code", o.code),
		params: parseParamMap(cmd, "params", o.params)
	};
}
function validateActionResultArray(cmd, raw) {
	return expectArray(cmd, "(root)", raw).map((item, i) => validateActionResult(`${cmd}[${i}]`, item));
}
function validateClipOverlapArray(cmd, raw) {
	return expectArray(cmd, "(root)", raw).map((item, i) => {
		const o = expectObject(cmd, `[${i}]`, item);
		return {
			clip_file_id: expectNumber(cmd, `[${i}].clip_file_id`, o.clip_file_id),
			source_file_id: expectNumber(cmd, `[${i}].source_file_id`, o.source_file_id),
			matched_scenes: expectNumber(cmd, `[${i}].matched_scenes`, o.matched_scenes),
			clip_scenes: expectNumber(cmd, `[${i}].clip_scenes`, o.clip_scenes),
			start_ms: expectNumber(cmd, `[${i}].start_ms`, o.start_ms),
			end_ms: expectNumber(cmd, `[${i}].end_ms`, o.end_ms),
			clip_start_ms: expectNumber(cmd, `[${i}].clip_start_ms`, o.clip_start_ms),
			clip_end_ms: expectNumber(cmd, `[${i}].clip_end_ms`, o.clip_end_ms),
			intro_outro: expectBoolean(cmd, `[${i}].intro_outro`, o.intro_outro)
		};
	});
}
var ARTIFACT_KINDS = [
	"backup",
	"original_archive",
	"unverified"
];
var CLEANUP_STATUSES = [
	"completed",
	"partial",
	"rejected"
];
function expectOneOf(cmd, field, v, allowed) {
	if (typeof v !== "string" || !allowed.includes(v)) throw new IpcValidationError(cmd, field, v);
	return v;
}
function validateOperationArtifact(cmd, at, item) {
	const o = expectObject(cmd, at, item);
	return {
		artifact_id: expectString(cmd, `${at}.artifact_id`, o.artifact_id),
		operation_id: expectStringOrNull(cmd, `${at}.operation_id`, o.operation_id),
		kind: expectOneOf(cmd, `${at}.kind`, o.kind, ARTIFACT_KINDS),
		size_bytes: expectNumber(cmd, `${at}.size_bytes`, o.size_bytes),
		cleanup_allowed: expectBoolean(cmd, `${at}.cleanup_allowed`, o.cleanup_allowed),
		blocked_reason: expectStringOrNull(cmd, `${at}.blocked_reason`, o.blocked_reason)
	};
}
function validateOperationArtifactArray(cmd, raw) {
	return expectArray(cmd, "(root)", raw).map((item, i) => validateOperationArtifact(cmd, `[${i}]`, item));
}
function validateOperationArtifactPreview(cmd, raw) {
	const o = expectObject(cmd, "(root)", raw);
	return {
		preview_token: expectString(cmd, "preview_token", o.preview_token),
		expires_at_unix_ms: expectNumber(cmd, "expires_at_unix_ms", o.expires_at_unix_ms),
		total_bytes: expectNumber(cmd, "total_bytes", o.total_bytes),
		artifacts: expectArray(cmd, "artifacts", o.artifacts).map((item, i) => validateOperationArtifact(cmd, `artifacts[${i}]`, item))
	};
}
function validateOperationArtifactCleanupResult(cmd, raw) {
	const o = expectObject(cmd, "(root)", raw);
	return {
		attempt_id: expectString(cmd, "attempt_id", o.attempt_id),
		status: expectOneOf(cmd, "status", o.status, CLEANUP_STATUSES),
		entries: expectArray(cmd, "entries", o.entries).map((item, i) => {
			const e = expectObject(cmd, `entries[${i}]`, item);
			return {
				artifact_id: expectString(cmd, `entries[${i}].artifact_id`, e.artifact_id),
				deleted_files: expectNumber(cmd, `entries[${i}].deleted_files`, e.deleted_files),
				remaining_files: expectNumber(cmd, `entries[${i}].remaining_files`, e.remaining_files),
				error_code: expectStringOrNull(cmd, `entries[${i}].error_code`, e.error_code)
			};
		})
	};
}
function validateFailedTaskArray(cmd, raw) {
	return expectArray(cmd, "(root)", raw).map((item, i) => {
		const o = expectObject(cmd, `[${i}]`, item);
		return {
			task_id: expectNumber(cmd, `[${i}].task_id`, o.task_id),
			path: expectString(cmd, `[${i}].path`, o.path),
			reason: expectString(cmd, `[${i}].reason`, o.reason),
			attempts: expectNumber(cmd, `[${i}].attempts`, o.attempts)
		};
	});
}
var WIRE_REVIEW_DECISIONS = [
	"NotDuplicate",
	"KeepBoth",
	"Hold"
];
function validateReviewPairDecisionArray(cmd, raw) {
	return expectArray(cmd, "(root)", raw).map((item, i) => {
		const o = expectObject(cmd, `[${i}]`, item);
		return {
			file_a: expectNumber(cmd, `[${i}].file_a`, o.file_a),
			file_b: expectNumber(cmd, `[${i}].file_b`, o.file_b),
			decision: expectOneOf(cmd, `[${i}].decision`, o.decision, WIRE_REVIEW_DECISIONS)
		};
	});
}
function validateCrossGroupConflictArray(cmd, raw) {
	return expectArray(cmd, "(root)", raw).map((item, i) => {
		const o = expectObject(cmd, `[${i}]`, item);
		const memberships = expectArray(cmd, `[${i}].memberships`, o.memberships).map((m, j) => {
			const mo = expectObject(cmd, `[${i}].memberships[${j}]`, m);
			return {
				group_id: expectNumber(cmd, `[${i}].memberships[${j}].group_id`, mo.group_id),
				trust: expectOneOf(cmd, `[${i}].memberships[${j}].trust`, mo.trust, WIRE_TRUST_LEVELS),
				is_best: expectBoolean(cmd, `[${i}].memberships[${j}].is_best`, mo.is_best)
			};
		});
		return {
			file_id: expectNumber(cmd, `[${i}].file_id`, o.file_id),
			path: expectString(cmd, `[${i}].path`, o.path),
			memberships
		};
	});
}
function validateLogFilterStatus(cmd, field, raw) {
	const o = expectObject(cmd, field, raw);
	return {
		default_level: o.default_level === "off" ? "off" : expectLogLevel(cmd, `${field}.default_level`, o.default_level),
		env_default_level: o.env_default_level === "off" ? "off" : expectLogLevelOrNull(cmd, `${field}.env_default_level`, o.env_default_level),
		has_operator_directives: expectBoolean(cmd, `${field}.has_operator_directives`, o.has_operator_directives)
	};
}
var COMPARISON_EVIDENCE_KINDS = ["scene_match", "learned_alignment"];
var PICTURE_MATCH_SOURCES = [
	"phash",
	"learned",
	"both"
];
var AUDIO_MATCH_STATUSES = [
	"confirmed",
	"mismatch",
	"unavailable"
];
var ALIGNMENT_CONTINUITIES = [
	"continuous",
	"fragmented",
	"none"
];
var MAX_COMPARISON_SEGMENTS = 200;
var MAX_DIFFERING_SCENES = 3;
function expectNonNegativeSafeInt(cmd, field, v) {
	const n = expectNumber(cmd, field, v);
	if (!Number.isSafeInteger(n) || n < 0) throw new IpcValidationError(cmd, field, v);
	return n;
}
function validateComparisonSegment(cmd, field, raw) {
	const o = expectObject(cmd, field, raw);
	const left_start_ms = expectTimestampMs(cmd, `${field}.left_start_ms`, o.left_start_ms);
	const left_end_ms = expectTimestampMs(cmd, `${field}.left_end_ms`, o.left_end_ms);
	const right_start_ms = expectTimestampMs(cmd, `${field}.right_start_ms`, o.right_start_ms);
	const right_end_ms = expectTimestampMs(cmd, `${field}.right_end_ms`, o.right_end_ms);
	const matched_scenes = expectNonNegativeSafeInt(cmd, `${field}.matched_scenes`, o.matched_scenes);
	const total_scenes = expectNonNegativeSafeInt(cmd, `${field}.total_scenes`, o.total_scenes);
	const intro_outro = o.intro_outro === void 0 ? false : expectBoolean(cmd, `${field}.intro_outro`, o.intro_outro);
	if (left_end_ms < left_start_ms || right_end_ms < right_start_ms || total_scenes < matched_scenes) throw new IpcValidationError(cmd, field, o);
	return {
		left_start_ms,
		left_end_ms,
		right_start_ms,
		right_end_ms,
		matched_scenes,
		total_scenes,
		intro_outro
	};
}
function validateComparisonSummary(cmd, raw) {
	const o = expectObject(cmd, "summary", raw);
	const picture_source = expectOneOf(cmd, "summary.picture_source", o.picture_source, PICTURE_MATCH_SOURCES);
	const matched_scenes = expectNonNegativeSafeInt(cmd, "summary.matched_scenes", o.matched_scenes);
	const total_scenes = expectNonNegativeSafeInt(cmd, "summary.total_scenes", o.total_scenes);
	if (total_scenes < matched_scenes) throw new IpcValidationError(cmd, "summary.total_scenes", total_scenes);
	const audio_status = expectOneOf(cmd, "summary.audio_status", o.audio_status, AUDIO_MATCH_STATUSES);
	let audio_similarity_x1000;
	if (o.audio_similarity_x1000 !== void 0 && o.audio_similarity_x1000 !== null) {
		const sim = expectNonNegativeSafeInt(cmd, "summary.audio_similarity_x1000", o.audio_similarity_x1000);
		if (sim > 1e3) throw new IpcValidationError(cmd, "summary.audio_similarity_x1000", sim);
		audio_similarity_x1000 = sim;
	} else if (o.audio_similarity_x1000 === null) audio_similarity_x1000 = null;
	const continuity = expectOneOf(cmd, "summary.continuity", o.continuity, ALIGNMENT_CONTINUITIES);
	const max_gap_ms = expectTimestampMs(cmd, "summary.max_gap_ms", o.max_gap_ms);
	const static_background_caution = expectBoolean(cmd, "summary.static_background_caution", o.static_background_caution);
	return {
		picture_source,
		matched_scenes,
		total_scenes,
		audio_status,
		...audio_similarity_x1000 !== void 0 ? { audio_similarity_x1000 } : {},
		continuity,
		max_gap_ms,
		static_background_caution
	};
}
function validateComparisonSceneSample(cmd, field, raw) {
	const o = expectObject(cmd, field, raw);
	return {
		left_timestamp_ms: expectTimestampMs(cmd, `${field}.left_timestamp_ms`, o.left_timestamp_ms),
		right_timestamp_ms: expectTimestampMs(cmd, `${field}.right_timestamp_ms`, o.right_timestamp_ms),
		left_thumbnail_revision: expectString(cmd, `${field}.left_thumbnail_revision`, o.left_thumbnail_revision),
		right_thumbnail_revision: expectString(cmd, `${field}.right_thumbnail_revision`, o.right_thumbnail_revision)
	};
}
function validateComparisonFrameSide(cmd, field, raw) {
	const o = expectObject(cmd, field, raw);
	const fileId = expectNumber(cmd, `${field}.file_id`, o.file_id);
	if (!Number.isSafeInteger(fileId) || fileId <= 0) throw new IpcValidationError(cmd, `${field}.file_id`, fileId);
	return {
		file_id: fileId,
		timestamp_ms: expectTimestampMs(cmd, `${field}.timestamp_ms`, o.timestamp_ms),
		thumbnail_revision: expectString(cmd, `${field}.thumbnail_revision`, o.thumbnail_revision)
	};
}
function validateComparisonEvidence(cmd, raw, requested) {
	if (raw === null) return null;
	const o = expectObject(cmd, "(root)", raw);
	const left = validateComparisonFrameSide(cmd, "left", o.left);
	const right = validateComparisonFrameSide(cmd, "right", o.right);
	if (left.file_id === right.file_id || requested && (left.file_id !== requested[0] || right.file_id !== requested[1])) throw new IpcValidationError(cmd, "pair", [left.file_id, right.file_id]);
	const kind = expectOneOf(cmd, "kind", o.kind, COMPARISON_EVIDENCE_KINDS);
	const rawSegments = expectArray(cmd, "segments", o.segments);
	if (rawSegments.length > MAX_COMPARISON_SEGMENTS) throw new IpcValidationError(cmd, "segments", rawSegments.length);
	const segments = rawSegments.map((seg, i) => validateComparisonSegment(cmd, `segments[${i}]`, seg));
	const summary = validateComparisonSummary(cmd, o.summary);
	const rawDiffering = expectArray(cmd, "differing_scenes", o.differing_scenes);
	if (rawDiffering.length > MAX_DIFFERING_SCENES) throw new IpcValidationError(cmd, "differing_scenes", rawDiffering.length);
	const differing_scenes = rawDiffering.map((sample, i) => validateComparisonSceneSample(cmd, `differing_scenes[${i}]`, sample));
	if (kind === "learned_alignment") {
		const extent = expectObject(cmd, "alignment", o.alignment);
		const left_end_ms = expectTimestampMs(cmd, "left_end_ms", extent.left_end_ms);
		const right_end_ms = expectTimestampMs(cmd, "right_end_ms", extent.right_end_ms);
		const matched_scenes = expectNumber(cmd, "matched_scenes", extent.matched_scenes);
		const clip_scenes = expectNumber(cmd, "clip_scenes", extent.clip_scenes);
		if (left_end_ms < left.timestamp_ms || right_end_ms < right.timestamp_ms || !Number.isSafeInteger(matched_scenes) || !Number.isSafeInteger(clip_scenes) || matched_scenes <= 0 || clip_scenes < matched_scenes) throw new IpcValidationError(cmd, "alignment", extent);
		return {
			left,
			right,
			kind,
			alignment: {
				left_end_ms,
				right_end_ms,
				matched_scenes,
				clip_scenes
			},
			segments,
			summary,
			differing_scenes
		};
	}
	if (o.alignment != null) throw new IpcValidationError(cmd, "alignment", o.alignment);
	return {
		left,
		right,
		kind,
		segments,
		summary,
		differing_scenes
	};
}
function validateHwaccelDevices(cmd, raw) {
	return expectArray(cmd, "(root)", raw).map((item, i) => {
		const o = expectObject(cmd, `[${i}]`, item);
		return {
			id: expectString(cmd, `[${i}].id`, o.id),
			label: expectString(cmd, `[${i}].label`, o.label),
			available: expectBoolean(cmd, `[${i}].available`, o.available),
			reason: expectStringOrNull(cmd, `[${i}].reason`, o.reason ?? null)
		};
	});
}
function validateWireSettings(cmd, raw) {
	const o = expectObject(cmd, "(root)", raw);
	return {
		scan_folders: expectStringArray(cmd, "scan_folders", o.scan_folders),
		auto_index: expectBoolean(cmd, "auto_index", o.auto_index),
		exclude_rules: expectStringArray(cmd, "exclude_rules", o.exclude_rules),
		run_on_boot: expectBoolean(cmd, "run_on_boot", o.run_on_boot),
		cpu_throttle: expectString(cmd, "cpu_throttle", o.cpu_throttle),
		best_copy_mode: expectString(cmd, "best_copy_mode", o.best_copy_mode),
		idle_worker_count: expectNumberOrNullOptional(cmd, "idle_worker_count", o.idle_worker_count),
		cpu_cores: expectNumberOptional(cmd, "cpu_cores", o.cpu_cores),
		indexing_enabled: expectBooleanOptional(cmd, "indexing_enabled", o.indexing_enabled),
		hwaccel_decode: expectBooleanOptional(cmd, "hwaccel_decode", o.hwaccel_decode),
		gpu_inference: expectBooleanOptional(cmd, "gpu_inference", o.gpu_inference),
		decode_file_budget_minutes: expectNumberOptional(cmd, "decode_file_budget_minutes", o.decode_file_budget_minutes),
		folder_match_mode: o.folder_match_mode === void 0 ? void 0 : expectFolderMatchMode(cmd, o.folder_match_mode),
		hwaccel_device: o.hwaccel_device === void 0 ? void 0 : expectStringOrNull(cmd, "hwaccel_device", o.hwaccel_device),
		learned_analysis_enabled: expectBooleanOptional(cmd, "learned_analysis_enabled", o.learned_analysis_enabled),
		log_level: expectLogLevelOrNullOptional(cmd, "log_level", o.log_level),
		log_filter: validateLogFilterStatus(cmd, "log_filter", o.log_filter)
	};
}
// src/lib/model/format.ts
function fileName(path) {
	const normalised = path.replace(/\\/g, "/");
	const idx = normalised.lastIndexOf("/");
	return idx === -1 ? normalised : normalised.slice(idx + 1);
}
function splitFileName(name) {
	const dot = name.lastIndexOf(".");
	if (dot <= 0 || dot === name.length - 1 || name.length - dot > 8) return {
		stem: name,
		ext: ""
	};
	return {
		stem: name.slice(0, dot),
		ext: name.slice(dot)
	};
}
function parentDir(path) {
	const normalised = path.replace(/\\/g, "/");
	const idx = normalised.lastIndexOf("/");
	return idx === -1 ? "" : normalised.slice(0, idx);
}
function shortParentDir(path, peerPaths) {
	const dir = parentDir(path);
	if (!dir) return "";
	const segments = dir.split("/").filter(Boolean);
	if (segments.length <= 1) return dir;
	if (peerPaths && peerPaths.length >= 2) {
		const peerSegLists = peerPaths.map((p) => parentDir(p).split("/").filter(Boolean)).filter((segs) => segs.length > 0);
		if (peerSegLists.length >= 2) {
			let common = 0;
			const minLen = Math.min(...peerSegLists.map((s) => s.length));
			while (common < minLen - 1 && peerSegLists.every((s) => s[common] === peerSegLists[0][common])) common += 1;
			if (common >= 2 && segments.length > common) return `…/${segments.slice(common).join("/")}`;
		}
	}
	if (dir.length > 36 && segments.length > 2) return `…/${segments.slice(-2).join("/")}`;
	return dir;
}
var BYTE_UNITS = [
	"B",
	"KB",
	"MB",
	"GB",
	"TB",
	"PB"
];
function formatByteMagnitude(absBytes, options) {
	if (!Number.isFinite(absBytes) || absBytes <= 0) return "0 B";
	const exp = Math.min(BYTE_UNITS.length - 1, Math.floor(Math.log(absBytes) / Math.log(1024)));
	const value = absBytes / 1024 ** exp;
	return `${exp === 0 || options?.dropWholeDecimal && value % 1 === 0 ? formatNumber(value, { maximumFractionDigits: 0 }) : formatNumber(value, {
		minimumFractionDigits: 1,
		maximumFractionDigits: 1
	})} ${BYTE_UNITS[exp]}`;
}
function formatBytes(bytes) {
	return formatByteMagnitude(bytes);
}
function formatDuration(durationMs, precision = "seconds") {
	const totalSeconds = Math.max(0, precision === "milliseconds" ? Math.floor(durationMs / 1e3) : Math.round(durationMs / 1e3));
	const hours = Math.floor(totalSeconds / 3600);
	const minutes = Math.floor(totalSeconds % 3600 / 60);
	const seconds = totalSeconds % 60;
	const pad = (n) => String(n).padStart(2, "0");
	const whole = hours > 0 ? `${hours}:${pad(minutes)}:${pad(seconds)}` : `${precision === "milliseconds" ? pad(minutes) : minutes}:${pad(seconds)}`;
	return precision === "milliseconds" ? `${whole}.${String(Math.max(0, durationMs) % 1e3).padStart(3, "0")}` : whole;
}
function formatResolution(width, height) {
	return `${width}×${height}`;
}
function resolutionLabel(width, height) {
	const longEdge = Math.max(width, height);
	const shortEdge = Math.min(width, height);
	if (longEdge >= 3840) return "4K";
	if (longEdge >= 2560) return "1440p";
	if (shortEdge >= 1080) return "1080p";
	if (shortEdge >= 720) return "720p";
	if (shortEdge >= 480) return "480p";
	return `${shortEdge}p`;
}
function formatBitrate(bitrateBps) {
	if (!Number.isFinite(bitrateBps) || bitrateBps <= 0) return "—";
	return `${formatNumber(bitrateBps / 1e6, {
		minimumFractionDigits: 1,
		maximumFractionDigits: 1
	})} Mbps`;
}
function trustLabel(trust) {
	switch (trust) {
		case "EXACT": return t("trust.exact");
		case "VERY_LIKELY": return t("trust.very_likely");
		case "POSSIBLE": return t("trust.possible");
	}
}
function trustShortLabel(trust) {
	switch (trust) {
		case "EXACT": return t("trust.exact");
		case "VERY_LIKELY": return t("trust.very_likely_short");
		case "POSSIBLE": return t("trust.possible_short");
	}
}
function trustClass(trust) {
	switch (trust) {
		case "EXACT": return "exact";
		case "VERY_LIKELY": return "very-likely";
		case "POSSIBLE": return "possible";
	}
}
// src/lib/errors/normalizeError.ts
var PATH_RE = /[A-Za-z]:[\\\/][^\s"',;)[\]]*|\\\\[^\s"',;)[\]]+|\/(?:home|Users|mnt|var|tmp|opt|data|srv)\/[^\s"',;)[\]]*/g;
function redactPaths(msg) {
	return msg.replace(PATH_RE, (match) => {
		const name = fileName(match);
		return name.length > 0 ? name : t("error.path_redacted");
	});
}
function normalizeError(input) {
	if (typeof PromiseRejectionEvent !== "undefined" && input instanceof PromiseRejectionEvent) return normalizeError(input.reason);
	if (input instanceof IpcValidationError) {
		const messageParams = { field: input.field };
		return {
			message: t("error.ipc_validation", messageParams),
			messageKey: "error.ipc_validation",
			messageParams,
			severity: "warning"
		};
	}
	if (input == null) return {
		message: t("common.unknown_error"),
		messageKey: "common.unknown_error",
		severity: "error"
	};
	if (input instanceof Error) return {
		message: redactPaths(input.message),
		severity: "error"
	};
	if (typeof input === "string") {
		const trimmed = input.trim();
		if (trimmed.length === 0) return {
			message: t("common.unknown_error"),
			messageKey: "common.unknown_error",
			severity: "error"
		};
		return {
			message: redactPaths(trimmed),
			severity: "error"
		};
	}
	return {
		message: redactPaths(String(input)),
		severity: "error"
	};
}
// src/lib/stores/errorStore.svelte.ts
var MAX_ERRORS = 10;
var MAX_NOTICES = 4;
var DEFAULT_NOTICE_DURATION_MS = 3500;
var nextId = 0;
var entries = [];
var noticeEntries = [];
var noticeTimers = /* @__PURE__ */ new Map();
var resolvedEntries = derived(() => entries.map((entry) => ({
	id: entry.id,
	message: entry.messageKey ? t(entry.messageKey, entry.messageParams) : entry.rawMessage,
	severity: entry.severity,
	count: entry.count
})));
var resolvedNotices = derived(() => noticeEntries.map((entry) => ({
	id: entry.id,
	message: entry.messageKey ? t(entry.messageKey, entry.messageParams) : entry.rawMessage,
	severity: entry.severity
})));
function clearNoticeTimer(id) {
	const timer = noticeTimers.get(id);
	if (timer !== void 0) {
		clearTimeout(timer);
		noticeTimers.delete(id);
	}
}
function scheduleNoticeTimer(id, durationMs) {
	clearNoticeTimer(id);
	if (durationMs <= 0) return;
	const timer = setTimeout(() => {
		noticeTimers.delete(id);
		noticeEntries = noticeEntries.filter((n) => n.id !== id);
	}, durationMs);
	noticeTimers.set(id, timer);
}
var errorStore = {
	get errors() {
		return resolvedEntries();
	},
	get notices() {
		return resolvedNotices();
	},
	reportError(input) {
		const { message, severity, messageKey, messageParams } = normalizeError(input);
		const dedupeKey = messageKey ? `key:${messageKey}:${messageParams ? JSON.stringify(messageParams) : ""}` : `msg:${message}`;
		const idx = entries.findIndex((e) => e.dedupeKey === dedupeKey);
		if (idx !== -1) {
			entries = entries.map((e, i) => i === idx ? {
				...e,
				count: e.count + 1
			} : e);
			return;
		}
		const entry = {
			id: nextId++,
			dedupeKey,
			rawMessage: message,
			messageKey,
			messageParams,
			severity,
			count: 1
		};
		entries = [...entries, entry];
		if (entries.length > MAX_ERRORS) entries = entries.slice(1);
	},
	notify(input, options = {}) {
		const severity = options.severity ?? "success";
		const durationMs = options.durationMs ?? DEFAULT_NOTICE_DURATION_MS;
		const messageKey = typeof input === "string" ? void 0 : input.key;
		const messageParams = typeof input === "string" ? void 0 : input.params;
		const rawMessage = typeof input === "string" ? input : t(input.key, input.params);
		const dedupeKey = messageKey ? `${severity}:key:${messageKey}:${messageParams ? JSON.stringify(messageParams) : ""}` : `${severity}:msg:${rawMessage}`;
		const existing = noticeEntries.find((n) => n.dedupeKey === dedupeKey);
		if (existing) {
			scheduleNoticeTimer(existing.id, durationMs);
			return existing.id;
		}
		const id = nextId++;
		const entry = {
			id,
			dedupeKey,
			rawMessage,
			messageKey,
			messageParams,
			severity,
			durationMs
		};
		let nextList = [...noticeEntries, entry];
		while (nextList.length > MAX_NOTICES) {
			const evicted = nextList.shift();
			if (evicted) clearNoticeTimer(evicted.id);
		}
		noticeEntries = nextList;
		scheduleNoticeTimer(id, durationMs);
		return id;
	},
	pauseNotice(id) {
		clearNoticeTimer(id);
	},
	resumeNotice(id) {
		const entry = noticeEntries.find((n) => n.id === id);
		if (entry) scheduleNoticeTimer(entry.id, entry.durationMs);
	},
	dismissNotice(id) {
		clearNoticeTimer(id);
		noticeEntries = noticeEntries.filter((n) => n.id !== id);
	},
	dismiss(id) {
		entries = entries.filter((e) => e.id !== id);
	},
	dismissAll() {
		for (const timer of noticeTimers.values()) clearTimeout(timer);
		noticeTimers.clear();
		entries = [];
		noticeEntries = [];
	}
};
// src/lib/data/safe-storage.ts
function resolveLocalStorage() {
	try {
		if (typeof window !== "undefined" && window.localStorage) return window.localStorage;
		if (typeof localStorage !== "undefined") return localStorage;
	} catch {}
	return null;
}
function safeStorageGet(key) {
	const storage = resolveLocalStorage();
	if (!storage) return null;
	try {
		return storage.getItem(key);
	} catch {
		return null;
	}
}
function safeStorageSet(key, value) {
	const storage = resolveLocalStorage();
	if (!storage) return;
	try {
		storage.setItem(key, value);
	} catch {}
}
function safeStorageRemove(key) {
	const storage = resolveLocalStorage();
	if (!storage) return;
	try {
		storage.removeItem(key);
	} catch {}
}
function resolveSessionStorage() {
	try {
		if (typeof window !== "undefined" && window.sessionStorage) return window.sessionStorage;
		if (typeof sessionStorage !== "undefined") return sessionStorage;
	} catch {}
	return null;
}
function safeSessionStorageGet(key) {
	const storage = resolveSessionStorage();
	if (!storage) return null;
	try {
		return storage.getItem(key);
	} catch {
		return null;
	}
}
function safeSessionStorageSet(key, value) {
	const storage = resolveSessionStorage();
	if (!storage) return;
	try {
		storage.setItem(key, value);
	} catch {}
}
function safeSessionStorageRemove(key) {
	const storage = resolveSessionStorage();
	if (!storage) return;
	try {
		storage.removeItem(key);
	} catch {}
}
// src/lib/i18n/i18n.svelte.ts
function detectInitialLocale() {
	const stored = safeStorageGet(LOCALE_STORAGE_KEY);
	if (stored === "ko" || stored === "en") return stored;
	try {
		if (typeof navigator !== "undefined" && typeof navigator.language === "string" && navigator.language.toLowerCase().startsWith("en")) return "en";
	} catch {}
	return "ko";
}
var initialLocale = detectInitialLocale();
var currentLocale = initialLocale;
var enDict = null;
var enLoadPromise = null;
function ensureEnLoaded() {
	if (enDict) return Promise.resolve(enDict);
	if (!enLoadPromise) enLoadPromise = import("./en.js").then((mod) => {
		enDict = mod.en;
		return mod.en;
	}).catch((err) => {
		enLoadPromise = null;
		throw err;
	});
	return enLoadPromise;
}
if (initialLocale === "en") ensureEnLoaded().catch(() => {});
function ensureLocaleReady() {
	if (currentLocale === "en" && !enDict) return ensureEnLoaded().then(() => void 0, () => void 0);
	return Promise.resolve();
}
try {
	if (typeof document !== "undefined" && document.documentElement) document.documentElement.lang = initialLocale;
} catch {}
var localeStore = {
	get current() {
		return currentLocale;
	},
	set(locale) {
		const commit = () => {
			currentLocale = locale;
			safeStorageSet(LOCALE_STORAGE_KEY, locale);
			try {
				if (typeof document !== "undefined" && document.documentElement) document.documentElement.lang = locale;
			} catch {}
		};
		if (locale === "en" && !enDict) return ensureEnLoaded().then(() => {
			commit();
		}, (err) => {
			errorStore.reportError(err);
		});
		commit();
		return Promise.resolve();
	},
	reset(locale = "ko") {
		const commit = () => {
			currentLocale = locale;
			safeStorageRemove(LOCALE_STORAGE_KEY);
			try {
				if (typeof document !== "undefined" && document.documentElement) document.documentElement.lang = locale;
			} catch {}
		};
		if (locale === "en" && !enDict) return ensureEnLoaded().then(() => {
			commit();
		}, (err) => {
			errorStore.reportError(err);
		});
		commit();
		return Promise.resolve();
	}
};
function t(key, params) {
	let text = (localeStore.current === "en" ? enDict ?? ko : ko)[key] || ko[key] || key;
	if (params) for (const [k, v] of Object.entries(params)) text = text.replaceAll(`{${k}}`, String(v));
	return text;
}
var MAX_FORMATTER_CACHE = 64;
var numberFormatCache = /* @__PURE__ */ new Map();
var dateTimeFormatCache = /* @__PURE__ */ new Map();
function getNumberFormatter(locale, options) {
	const key = options ? `${locale}|${JSON.stringify(options)}` : locale;
	let formatter = numberFormatCache.get(key);
	if (!formatter) {
		if (numberFormatCache.size >= MAX_FORMATTER_CACHE) numberFormatCache.clear();
		formatter = new Intl.NumberFormat(locale, options);
		numberFormatCache.set(key, formatter);
	}
	return formatter;
}
function getDateTimeFormatter(locale, options) {
	const key = options ? `${locale}|${JSON.stringify(options)}` : locale;
	let formatter = dateTimeFormatCache.get(key);
	if (!formatter) {
		if (dateTimeFormatCache.size >= MAX_FORMATTER_CACHE) dateTimeFormatCache.clear();
		formatter = new Intl.DateTimeFormat(locale, options);
		dateTimeFormatCache.set(key, formatter);
	}
	return formatter;
}
var DEFAULT_TIME_OPTIONS = {
	hour: "2-digit",
	minute: "2-digit"
};
function formatNumber(value, options) {
	return getNumberFormatter(localeStore.current, options).format(value);
}
function formatDate(value, options) {
	const d = typeof value === "number" ? new Date(value) : value;
	return getDateTimeFormatter(localeStore.current, options).format(d);
}
function formatTime(value, options) {
	const d = typeof value === "number" ? new Date(value) : value;
	const resolved = options ? {
		...DEFAULT_TIME_OPTIONS,
		...options
	} : DEFAULT_TIME_OPTIONS;
	return getDateTimeFormatter(localeStore.current, resolved).format(d);
}
function hasTranslationKey(key) {
	return key in ko;
}
function translateCode(prefix, code, params) {
	if (!code) return void 0;
	const key = `${prefix}.${code.toLowerCase()}`;
	return hasTranslationKey(key) ? t(key, params ?? void 0) : void 0;
}
function translateServerError(code, params) {
	return translateCode("server_errors", code, params);
}
export { validateHwaccelDevices as $, IpcValidationError as A, validateClusterChanges as B, parentDir as C, trustClass as D, splitFileName as E, validateBackupList as F, validateClusterTabCounts as G, validateClusterPage as H, validateBootstrapState as I, validateDeleteResult as J, validateComparisonEvidence as K, validateBrowseDirectory as L, parseWireErrorBody as M, validateActionResult as N, trustLabel as O, validateActionResultArray as P, validateFolderStatArray as Q, validateCancelRestoreResult as R, formatResolution as S, shortParentDir as T, validateClusterStats as U, validateClusterLocation as V, validateClusterSummaryArray as W, validateEngineStatus as X, validateDeleteResultArray as Y, validateFailedTaskArray as Z, fileName as _, validateWireSettings as _t, localeStore as a, validateOperationArtifactPreview as at, formatBytes as b, translateServerError as c, validateRedownloadCount as ct, safeSessionStorageSet as d, validateRestorePreview as dt, validateKept as et, safeStorageGet as f, validateRestoreRequestResult as ft, normalizeError as g, validateUndoResultArray as gt, errorStore as h, validateUndoResult as ht, formatTime as i, validateOperationArtifactCleanupResult as it, PRODUCT_ID as j, trustShortLabel as k, safeSessionStorageGet as l, validateRedownloads as lt, safeStorageSet as m, validateStringResponse as mt, formatDate as n, validateMissingHolds as nt, t as o, validatePingVersion as ot, safeStorageRemove as p, validateReviewPairDecisionArray as pt, validateCrossGroupConflictArray as q, formatNumber as r, validateOperationArtifactArray as rt, translateCode as s, validateProgressSnapshot as st, ensureLocaleReady as t, validateLearnedEmbeddingsCleared as tt, safeSessionStorageRemove as u, validateRelocationSuggestion as ut, formatBitrate as v, resolutionLabel as w, formatDuration as x, formatByteMagnitude as y, validateClipOverlapArray as z };

//# sourceMappingURL=i18n.js.map