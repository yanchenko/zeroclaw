### Dashboard translations. English provides the fallback for missing entries.

web-voice-sample_text = 안녕하세요. 선택한 음성의 예시입니다.
web-sidebar-update_available = 업데이트 사용 가능
web-upgrade-title = 업그레이드
web-upgrade-current = 현재
web-upgrade-latest = 최신
web-upgrade-up_to_date = 최신 버전을 사용 중입니다.
web-upgrade-notes = 릴리스 노트
web-upgrade-check_failed = 업데이트 확인 실패
web-upgrade-open_release = 릴리스 보기
web-upgrade-close = 닫기
web-upgrade-checking = 업데이트 확인 중…
web-upgrade-do_upgrade = 지금 업그레이드
web-upgrade-confirm = 업그레이드 확인
web-upgrade-cancel = 취소
web-upgrade-confirm_body = 실행 중인 바이너리를 다운로드하여 교체합니다. 이전 버전은 백업됩니다. 적용하려면 서비스를 다시 시작해야 합니다(또는 슈퍼바이저 하에서 자동 재시작을 활성화).
web-upgrade-auto_restart = 업그레이드 후 자동으로 다시 시작
web-upgrade-self_respawn_note = 여기에는 슈퍼바이저가 없습니다 — 데몬이 스스로 다시 시작합니다. 새 버전이 시작되지 않으면 서비스가 중단된 상태로 유지됩니다(.bak 백업에서 복구).
web-upgrade-manual_note = 업그레이드 후 적용하려면 서비스를 다시 시작하세요:
web-upgrade-upgrading = 업그레이드 중…
web-upgrade-restarting = 서비스 다시 시작 중…
web-upgrade-log = 로그
web-upgrade-done = 업그레이드 완료
web-upgrade-now_running = 현재 실행 중
web-upgrade-restart_to_apply = 적용하려면 다시 시작:
web-upgrade-failed = 업그레이드 실패
web-upgrade-disabled = 이 게이트웨이에서는 자체 업그레이드가 비활성화되어 있습니다(gateway.allow_self_upgrade 설정).
web-upgrade-checks_disabled = 자동 업데이트 확인이 비활성화되어 있습니다(gateway.check_updates 설정).
web-upgrade-recheck = 다시 확인
web-upgrade-restart_waiting = 새 프로세스가 다시 온라인 상태가 될 때까지 대기 중
web-upgrade-restart_elapsed = 경과
web-upgrade-reloading = 대시보드를 다시 로드하는 중…
web-upgrade-phase-preflight = 사전 점검
web-upgrade-phase-download = 다운로드
web-upgrade-phase-backup = 백업
web-upgrade-phase-verify = 검증
web-upgrade-phase-swap = 교체
web-upgrade-phase-cleanup = 정리

# Navigation
web-nav-dashboard = 대시보드
web-nav-agent = 에이전트
web-nav-agents = 에이전트
web-nav-tools = 도구
web-nav-cron = 예약 작업
web-nav-integrations = 통합
web-nav-skills = 기술
web-nav-memory = 메모리
web-nav-config = Config
web-nav-logs = 로그
web-nav-doctor = 진단
web-nav-canvas = 캔버스
web-nav-acp = ACP

# Dashboard
web-dashboard-uptime = 가동 시간
web-dashboard-gateway_port = 게이트웨이 포트
web-dashboard-channels = 채널
web-dashboard-health = 상태

# Agent / Chat
web-agent-send = 전송
web-agent-start_conversation = 메시지를 보내 대화를 시작하세요
web-agent-type_message = 메시지를 입력하세요...
web-agent-connecting = 연결 중...
web-agent-connection_error = 연결 오류. 재연결을 시도하고 있습니다...
web-agent-tool_call_prefix = [도구 호출]
web-agent-tool_result_prefix = [도구 결과]
web-agent-error_prefix = [오류]
web-agent-unknown_error = 알 수 없는 오류
web-agent-send_error = 메시지 전송에 실패했습니다. 다시 시도해 주세요.
web-agent-copy_message = 메시지 복사
web-agent-connected_status = 연결됨
web-agent-disconnected_status = 연결 끊김

# Slash commands
web-agent-cmd_unknown = { "알 수 없는 명령: {cmd}. 사용 가능한 명령을 보려면 /help을 입력하세요." }
web-agent-cmd_help_header = 사용 가능한 명령:
web-agent-cmd_help_help = 이 명령 목록 표시
web-agent-cmd_help_clear = 대화 지우기
web-agent-cmd_help_model = 활성 모델 표시 또는 전환
web-agent-cmd_cleared = 대화가 지워졌습니다.
web-agent-cmd_model_current = { "현재 모델: {model}" }
web-agent-cmd_model_none = 현재 선택된 모델이 없습니다.
web-agent-cmd_model_available = { "사용 가능한 모델: {models}" }
web-agent-cmd_model_unknown = { "알 수 없는 모델: {model}. 사용 가능한 모델: {models}" }
web-agent-cmd_model_switching = { "모델로 전환 중: {model}…" }
web-agent-cmd_model_busy = 모델 전환이 이미 진행 중입니다. 완료될 때까지 기다려 주세요.
web-agent-cmd_model_failed = { "모델로 전환 실패: {model}." }
web-agent-cmd_help_escape = 팁: /로 시작하는 메시지를 보내려면 대신 //를 입력하세요(예: //foo는 /foo를 전송합니다).
web-agent-cmd_hint_title = 명령

# Tools
web-tools-title = 사용 가능한 도구
web-tools-name = 이름
web-tools-search = 도구 검색...
web-tools-empty = 사용 가능한 도구가 없습니다.
web-tools-agent_tools = 에이전트 도구
web-tools-cli_tools = CLI 도구
web-tools-parameter_schema = 매개변수 스키마
web-tools-path = 경로
web-tools-version = 버전
web-tools-category = 카테고리
web-tools-load_error = 도구를 불러오지 못했습니다

# Cron
web-cron-scheduled_tasks = 예약된 작업
web-cron-add_job = 작업 추가
web-cron-add_modal_title = Cron 작업 추가
web-cron-delete = 삭제
web-cron-name = 이름
web-cron-name_optional = 이름 (선택사항)
web-cron-command = 명령어
web-cron-command_required = 명령어
web-cron-schedule_required = 스케줄
web-cron-next_run = 다음 실행
web-cron-last_status = 마지막 상태
web-cron-enabled = 활성화됨
web-cron-enabled_status = 활성화됨
web-cron-disabled_status = 비활성화됨
web-cron-empty = 예약된 작업이 없습니다.
web-cron-confirm_delete = 이 작업을 삭제하시겠습니까?
web-cron-load_error = Cron 작업을 불러오지 못했습니다
web-cron-validation_error = 스케줄과 명령어는 필수입니다.
web-cron-add_error = 작업 추가에 실패했습니다
web-cron-delete_error = 작업 삭제에 실패했습니다
web-cron-cancel = 취소
web-cron-adding = 추가 중...
web-cron-id = ID
web-cron-actions = 작업
web-cron-loading_run_history = 실행 기록을 불러오는 중...
web-cron-load_run_history_error = 실행 기록을 불러오지 못했습니다
web-cron-no_runs = 아직 실행 기록이 없습니다.
web-cron-recent_runs = 최근 실행
web-cron-yes = 예
web-cron-no = 아니오
web-cron-edit = 편집
web-cron-edit_modal_title = Cron 작업 편집
web-cron-edit_error = 작업 업데이트에 실패했습니다
web-cron-saving = 저장 중...
web-cron-save = 저장
web-cron-job_type = 작업 유형
web-cron-job_type_shell = Shell
web-cron-job_type_agent = 에이전트
web-cron-prompt_required = 프롬프트
web-cron-prompt_placeholder = 예: 최신 시스템 로그를 요약해 주세요
web-cron-prompt_required_error = 에이전트 작업에는 프롬프트가 필요합니다.
web-cron-command_required_error = Shell 작업에는 명령이 필요합니다.
web-cron-model_optional = 모델 (선택사항)
web-cron-model_placeholder = 예: gpt-4o (비어있으면 기본값 사용)
web-cron-session_target = 세션 대상
web-cron-session_isolated = 격리
web-cron-session_main = 메인
web-cron-allowed_tools_optional = 허용 도구 (선택사항)
web-cron-uses_memory = 메모리 사용
web-cron-uses_memory_help = 이 cron 작업의 메모리 액세스 활성화 (기본: 활성화)
web-cron-trigger = 지금 실행
web-cron-trigger_error = 작업 실행 실패
web-cron-dismiss = 닫기

# Integrations
web-integrations-title = 통합
web-integrations-empty = 통합을 찾을 수 없습니다.
web-integrations-load_error = 통합을 불러오지 못했습니다
web-integrations-status_active = 활성
web-integrations-status_available = 사용 가능

# Config

# Logs
web-logs-title = 실시간 로그
web-logs-pause = 일시 정지
web-logs-resume = 재개
web-logs-events = 이벤트

# Doctor
web-doctor-diagnostics_title = 진단
web-doctor-run_diagnostics = 진단 실행
web-doctor-running_btn = 실행 중...
web-doctor-running_desc = 진단 실행 중...
web-doctor-running_hint = 몇 초 정도 걸릴 수 있습니다.
web-doctor-issues_found = 발견된 문제
web-doctor-warnings_summary = 경고
web-doctor-all_clear = 문제 없음
web-doctor-system_diagnostics = 시스템 진단
web-doctor-empty_hint = "진단 실행"을 클릭하여 ZeroClaw 설치를 확인하세요.

# Auth / Pairing
web-auth-logout = 로그아웃

# Dashboard sign-in
web-auth-signin-with = { "{provider}(으)로 로그인" }
web-auth-signin-redirecting = 리디렉션 중…
web-auth-signin-or_pair = 또는 이 브라우저를 페어링
web-auth-signin-signed_out_note = { "ZeroClaw에서 로그아웃되었습니다. {provider}에는 아직 로그인되어 있을 수 있습니다." }
web-auth-signin-session_ended = 세션이 종료되었습니다. 계속하려면 다시 로그인하세요.
web-auth-signin-pairing_status_host = 게이트웨이 호스트의 페어링 코드를 입력하세요
web-auth-signin-pairing_status_checking = 페어링 상태 확인 중…
web-auth-signin-pairing_status_ready = 페어링 코드 — 연결하려면 페어를 클릭하세요
web-auth-signin-pairing_recovery = { "이 브라우저를 페어링하려면 먼저 게이트웨이가 실행 중인 머신에서 코드를 생성하세요. 실행: {command}" }
web-auth-sign_out = 로그아웃
web-auth-sign_out_failed = 로그아웃할 수 없습니다. 연결을 확인한 후 다시 시도해 주세요.
web-auth-account-menu = 계정
web-auth-account-signed_in_with = { "{provider}(으)로 로그인됨" }
web-auth-account-admin = 관리자
web-auth-account-sign_out_note = { "ZeroClaw에서만 로그아웃되며 {provider}에서는 로그아웃되지 않습니다." }
web-auth-reauth-expiring = 로그인이 2분 이내에 만료됩니다.
web-auth-reauth-sign_in_again = 다시 로그인
web-auth-reauth-title = 로그인이 만료되었습니다
web-auth-reauth-body = { "계속하려면 {provider}(으)로 다시 로그인하세요. 이 페이지와 입력 중이던 내용은 그대로 유지됩니다." }
web-auth-reauth-waiting = 열린 창에서 로그인을 완료하세요.
web-auth-reauth-check_again = 다시 확인
web-auth-reauth-popup_blocked = 브라우저가 로그인 창을 차단했습니다. 이 사이트의 팝업을 허용한 후 다시 시도하거나 이 탭에서 계속하세요(이 페이지의 저장되지 않은 변경 사항은 손실될 수 있습니다).
web-auth-reauth-continue_here = 이 탭에서 계속
web-auth-not_available = 이 계정에서는 사용할 수 없음
web-auth-not_available_body = 계정에 이 페이지에 대한 액세스 권한이 없습니다. 필요하면 관리자에게 요청하세요.
web-auth-not_available_pairing = 이 페이지는 페어링된 브라우저가 필요합니다. 공급자로 로그인한 경우에는 사용할 수 없습니다.
web-agents_list-available_description = 대화할 수 있는 에이전트입니다.
web-agents_list-available_empty = 이 계정에서 사용할 수 있는 에이전트가 없습니다.
web-agent-availability_load_failed = 이 계정에서 이 에이전트를 사용할 수 있는지 확인하지 못했습니다.
web-agent-conversation_limit = 모든 대화가 다른 탭이나 창에서 열려 있습니다. 하나를 닫은 후 다시 시도하세요.
web-agent-conversation_ended = 이 대화는 종료되었습니다. 메시지는 여기에 남아 있으며, 메시지를 보내면 새 대화가 시작됩니다.
web-agent-conversation_ends_with_page = 이 페이지를 떠나거나 새로 고치거나 로그아웃하면 이 대화가 종료됩니다.
web-agent-ready_status = 준비됨
web-agent-conversation_started_over = 이 대화가 처음부터 다시 시작되었습니다. 에이전트에게는 이전 메시지가 더 이상 없습니다.

# Common
web-common-loading = 로딩 중...
web-common-retry = 재시도
web-common-cancel = 취소
web-common-confirm = 확인
web-common-save = 저장
web-common-delete = 삭제
web-common-edit = 편집
web-common-close = 닫기
web-common-refresh = 새로고침
web-common-back = 뒤로
web-common-name = 이름
web-common-status = 상태

# Dashboard
web-dashboard-since_last_restart = 마지막 재시작 이후
web-dashboard-cost_overview = 비용 개요
web-dashboard-filter_active = 활성
web-dashboard-filter_all = 전체
web-dashboard-no_active_channels = 활성 채널이 없습니다
web-dashboard-component_health = 구성 요소 상태
web-dashboard-load_error = 대시보드를 불러오지 못했습니다
web-dashboard-session_label = 세션
web-dashboard-daily_label = 일일
web-dashboard-monthly_label = 월간
web-dashboard-total_tokens_label = 전체 Token 수
web-dashboard-requests_label = 요청
web-dashboard-no_channels = 설정된 채널이 없습니다
web-dashboard-active = 활성
web-dashboard-inactive = 비활성
web-dashboard-no_components = 보고 중인 구성 요소가 없습니다
web-dashboard-restarts = 재시작
web-dashboard-tab_overview = 개요
web-dashboard-tab_sessions = 세션
web-dashboard-tab_channels = 채널
web-dashboard-sessions_title = 활성 세션
web-dashboard-no_sessions = 활성 세션이 없습니다
web-dashboard-no_channels_detail = 채널 상세 정보가 없습니다
web-dashboard-loading_sessions = 세션을 불러오는 중...
web-dashboard-loading_channels = 채널을 불러오는 중...
web-dashboard-load_sessions_error = 세션을 불러오지 못했습니다
web-dashboard-load_channels_error = 채널을 불러오지 못했습니다

# Settings
web-settings-title = 설정
web-settings-tab-appearance = 외관
web-settings-tab-typography = 타이포그래피
web-settings-appearance = 외관
web-settings-typography = 타이포그래피
web-settings-fontUi = UI 글꼴
web-settings-fontMono = 코드 글꼴
web-settings-fontSize = UI 글꼴 크기
web-settings-fontMonoSize = 코드 글꼴 크기
web-settings-preview = 미리보기
web-settings-previewText = 다람쥐 헌 쳇바퀴에 타고파.
web-settings-language = 언어

# Theme
web-theme-mode = 테마 모드
web-theme-accent = 강조 색상
web-theme-system = 시스템
web-theme-dark = 다크
web-theme-light = 라이트
web-theme-oled = OLED 블랙
