### Dashboard translations. English provides the fallback for missing entries.

web-voice-sample_text = Xin chào. Đây là mẫu của giọng đã chọn.
web-sidebar-update_available = Có bản cập nhật
web-upgrade-title = Nâng cấp
web-upgrade-current = Hiện tại
web-upgrade-latest = Mới nhất
web-upgrade-up_to_date = Bạn đang dùng phiên bản mới nhất.
web-upgrade-notes = Ghi chú phát hành
web-upgrade-check_failed = Không thể kiểm tra cập nhật
web-upgrade-open_release = Xem bản phát hành
web-upgrade-close = Đóng
web-upgrade-checking = Đang kiểm tra cập nhật…
web-upgrade-do_upgrade = Nâng cấp ngay
web-upgrade-confirm = Xác nhận nâng cấp
web-upgrade-cancel = Hủy
web-upgrade-confirm_body = Thao tác này tải xuống và thay thế tệp nhị phân đang chạy. Phiên bản trước được sao lưu. Bạn sẽ cần khởi động lại dịch vụ để áp dụng (hoặc bật tự khởi động lại dưới trình giám sát).
web-upgrade-auto_restart = Tự động khởi động lại sau khi nâng cấp
web-upgrade-self_respawn_note = Không có trình giám sát ở đây — daemon tự khởi động lại. Nếu phiên bản mới không khởi động được, dịch vụ sẽ ngừng (khôi phục từ bản sao lưu .bak).
web-upgrade-manual_note = Sau khi nâng cấp, khởi động lại dịch vụ để áp dụng:
web-upgrade-upgrading = Đang nâng cấp…
web-upgrade-restarting = Đang khởi động lại dịch vụ…
web-upgrade-log = Nhật ký
web-upgrade-done = Nâng cấp hoàn tất
web-upgrade-now_running = hiện đang chạy
web-upgrade-restart_to_apply = Khởi động lại để áp dụng:
web-upgrade-failed = Nâng cấp thất bại
web-upgrade-disabled = Tự nâng cấp bị tắt trên cổng này (đặt gateway.allow_self_upgrade).
web-upgrade-checks_disabled = Kiểm tra cập nhật tự động đã bị tắt (đặt gateway.check_updates).
web-upgrade-recheck = Kiểm tra lại
web-upgrade-restart_waiting = Đang chờ tiến trình mới khởi động lại
web-upgrade-restart_elapsed = Đã trôi qua
web-upgrade-reloading = Đang tải lại bảng điều khiển…
web-upgrade-phase-preflight = Kiểm tra trước
web-upgrade-phase-download = Tải xuống
web-upgrade-phase-backup = Sao lưu
web-upgrade-phase-verify = Xác minh
web-upgrade-phase-swap = Thay thế
web-upgrade-phase-cleanup = Dọn dẹp

# Navigation
web-nav-dashboard = Bảng điều khiển
web-nav-agent = Tác nhân
web-nav-agents = Tác nhân
web-nav-tools = Công cụ
web-nav-cron = Tác vụ đã lên lịch
web-nav-integrations = Tích hợp
web-nav-skills = Kỹ năng
web-nav-memory = Bộ nhớ
web-nav-config = Config
web-nav-logs = Nhật ký
web-nav-doctor = Chẩn đoán
web-nav-canvas = Canvas
web-nav-acp = ACP

# Dashboard
web-dashboard-uptime = Thời gian hoạt động
web-dashboard-gateway_port = Cổng gateway
web-dashboard-channels = Kênh
web-dashboard-health = Sức khỏe

# Agent / Chat
web-agent-send = Gửi
web-agent-start_conversation = Gửi tin nhắn để bắt đầu cuộc trò chuyện
web-agent-type_message = Nhập tin nhắn...
web-agent-connecting = Đang kết nối...
web-agent-connection_error = Lỗi kết nối. Đang thử kết nối lại...
web-agent-tool_call_prefix = [Gọi công cụ]
web-agent-tool_result_prefix = [Kết quả công cụ]
web-agent-error_prefix = [Lỗi]
web-agent-unknown_error = Lỗi không xác định
web-agent-send_error = Không thể gửi tin nhắn. Vui lòng thử lại.
web-agent-copy_message = Sao chép tin nhắn
web-agent-connected_status = Đã kết nối
web-agent-disconnected_status = Đã ngắt kết nối

# Slash commands
web-agent-cmd_unknown = { "Lệnh không xác định: {cmd}. Gõ /help để xem các lệnh khả dụng." }
web-agent-cmd_help_header = Các lệnh khả dụng:
web-agent-cmd_help_help = hiển thị danh sách lệnh này
web-agent-cmd_help_clear = xóa cuộc trò chuyện
web-agent-cmd_help_model = hiển thị hoặc chuyển đổi mô hình đang hoạt động
web-agent-cmd_cleared = Đã xóa cuộc trò chuyện.
web-agent-cmd_model_current = { "Mô hình hiện tại: {model}" }
web-agent-cmd_model_none = Hiện không có mô hình nào được chọn.
web-agent-cmd_model_available = { "Các mô hình khả dụng: {models}" }
web-agent-cmd_model_unknown = { "Mô hình không xác định: {model}. Các mô hình khả dụng: {models}" }
web-agent-cmd_model_switching = { "Đang chuyển sang mô hình: {model}…" }
web-agent-cmd_model_busy = Quá trình chuyển đổi mô hình đang diễn ra. Vui lòng đợi cho đến khi hoàn tất.
web-agent-cmd_model_failed = { "Không thể chuyển sang mô hình: {model}." }
web-agent-cmd_help_escape = Mẹo: để gửi một thông báo bắt đầu bằng /, hãy nhập // thay vào đó (ví dụ: //foo sẽ gửi /foo).
web-agent-cmd_hint_title = Lệnh

# Tools
web-tools-title = Công cụ khả dụng
web-tools-name = Tên
web-tools-search = Tìm kiếm công cụ...
web-tools-empty = Không có công cụ khả dụng.
web-tools-agent_tools = Công cụ tác nhân
web-tools-cli_tools = Công cụ CLI
web-tools-parameter_schema = Sơ đồ tham số
web-tools-path = Đường dẫn
web-tools-version = Phiên bản
web-tools-category = Danh mục
web-tools-load_error = Không thể tải công cụ

# Cron
web-cron-scheduled_tasks = Tác vụ đã lên lịch
web-cron-add_job = Thêm tác vụ
web-cron-add_modal_title = Thêm tác vụ Cron
web-cron-delete = Xóa
web-cron-name = Tên
web-cron-name_optional = Tên (tùy chọn)
web-cron-command = Lệnh
web-cron-command_required = Lệnh
web-cron-schedule_required = Lịch trình
web-cron-next_run = Lần chạy tiếp theo
web-cron-last_status = Trạng thái cuối
web-cron-enabled = Đã bật
web-cron-enabled_status = Đã bật
web-cron-disabled_status = Đã tắt
web-cron-empty = Không có tác vụ đã lên lịch.
web-cron-confirm_delete = Bạn có chắc chắn muốn xóa tác vụ này không?
web-cron-load_error = Không thể tải tác vụ Cron
web-cron-validation_error = Lịch trình và lệnh là bắt buộc.
web-cron-add_error = Không thể thêm tác vụ
web-cron-delete_error = Không thể xóa tác vụ
web-cron-cancel = Hủy
web-cron-adding = Đang thêm...
web-cron-id = ID
web-cron-actions = Hành động
web-cron-loading_run_history = Đang tải lịch sử chạy...
web-cron-load_run_history_error = Không thể tải lịch sử chạy
web-cron-no_runs = Chưa có lần chạy nào được ghi nhận.
web-cron-recent_runs = Các lần chạy gần đây
web-cron-yes = Có
web-cron-no = Không
web-cron-edit = Chỉnh sửa
web-cron-edit_modal_title = Chỉnh sửa tác vụ Cron
web-cron-edit_error = Không thể cập nhật tác vụ
web-cron-saving = Đang lưu...
web-cron-save = Lưu
web-cron-job_type = Loại Công Việc
web-cron-job_type_shell = Shell
web-cron-job_type_agent = Tác Tử
web-cron-prompt_required = Lời nhắc
web-cron-prompt_placeholder = vd. Tóm tắt nhật ký hệ thống mới nhất
web-cron-prompt_required_error = Lời nhắc là bắt buộc cho công việc tác tử.
web-cron-command_required_error = Lệnh là bắt buộc cho công việc shell.
web-cron-model_optional = Mô hình (tùy chọn)
web-cron-model_placeholder = vd. gpt-4o (dùng mặc định nếu để trống)
web-cron-session_target = Mục Tiêu Phiên
web-cron-session_isolated = Cô Lập
web-cron-session_main = Chính
web-cron-allowed_tools_optional = Công Cụ Được Phép (tùy chọn)
web-cron-uses_memory = Sử Dụng Bộ Nhớ
web-cron-uses_memory_help = Bật truy cập bộ nhớ cho tác vụ này (mặc định: bật)
web-cron-trigger = Chạy ngay
web-cron-trigger_error = Không thể kích hoạt tác vụ
web-cron-dismiss = Đóng

# Integrations
web-integrations-title = Tích hợp
web-integrations-empty = Không tìm thấy tích hợp nào.
web-integrations-load_error = Không thể tải tích hợp
web-integrations-status_active = Đang hoạt động
web-integrations-status_available = Khả dụng

# Config

# Logs
web-logs-title = Nhật ký trực tiếp
web-logs-pause = Tạm dừng
web-logs-resume = Tiếp tục
web-logs-events = sự kiện

# Doctor
web-doctor-diagnostics_title = Chẩn đoán
web-doctor-run_diagnostics = Chạy chẩn đoán
web-doctor-running_btn = Đang chạy...
web-doctor-running_desc = Đang chạy chẩn đoán...
web-doctor-running_hint = Quá trình này có thể mất vài giây.
web-doctor-issues_found = Vấn đề phát hiện
web-doctor-warnings_summary = Cảnh báo
web-doctor-all_clear = Mọi thứ bình thường
web-doctor-system_diagnostics = Chẩn đoán hệ thống
web-doctor-empty_hint = Nhấn "Chạy chẩn đoán" để kiểm tra cài đặt ZeroClaw của bạn.

# Auth / Pairing
web-auth-logout = Đăng xuất

# Dashboard sign-in
web-auth-signin-with = { "Đăng nhập bằng {provider}" }
web-auth-signin-redirecting = Đang chuyển hướng…
web-auth-signin-or_pair = hoặc ghép nối trình duyệt này
web-auth-signin-signed_out_note = { "Bạn đã đăng xuất khỏi ZeroClaw. Có thể bạn vẫn đang đăng nhập tại {provider}." }
web-auth-signin-session_ended = Phiên của bạn đã kết thúc. Đăng nhập lại để tiếp tục.
web-auth-signin-pairing_status_host = Nhập mã ghép nối từ máy chủ cổng
web-auth-signin-pairing_status_checking = Đang kiểm tra trạng thái ghép nối…
web-auth-signin-pairing_status_ready = Mã ghép nối của bạn — nhấn Ghép nối để kết nối
web-auth-signin-pairing_recovery = { "Trước khi trình duyệt này có thể ghép nối, hãy tạo mã trên máy đang chạy cổng. Chạy: {command}" }
web-auth-sign_out = Đăng xuất
web-auth-sign_out_failed = Không thể đăng xuất. Kiểm tra kết nối và thử lại.
web-auth-account-menu = Tài khoản
web-auth-account-signed_in_with = { "Đã đăng nhập bằng {provider}" }
web-auth-account-admin = Quản trị viên
web-auth-account-sign_out_note = { "Chỉ đăng xuất bạn khỏi ZeroClaw, không đăng xuất khỏi {provider}." }
web-auth-reauth-expiring = Phiên đăng nhập của bạn sẽ hết hạn trong chưa đầy 2 phút.
web-auth-reauth-sign_in_again = Đăng nhập lại
web-auth-reauth-title = Phiên đăng nhập của bạn đã hết hạn
web-auth-reauth-body = { "Đăng nhập lại bằng {provider} để tiếp tục. Trang này và nội dung bạn đang nhập vẫn được giữ nguyên." }
web-auth-reauth-waiting = Hoàn tất đăng nhập trong cửa sổ vừa mở.
web-auth-reauth-check_again = Kiểm tra lại
web-auth-reauth-popup_blocked = Trình duyệt đã chặn cửa sổ đăng nhập. Hãy cho phép cửa sổ bật lên cho trang này rồi thử lại, hoặc tiếp tục trong thẻ này (các thay đổi chưa lưu trên trang này có thể bị mất).
web-auth-reauth-continue_here = Tiếp tục trong thẻ này
web-auth-not_available = Không khả dụng cho tài khoản của bạn
web-auth-not_available_body = Tài khoản của bạn không có quyền truy cập trang này. Hãy hỏi quản trị viên nếu bạn cần.
web-auth-not_available_pairing = Trang này cần một trình duyệt đã ghép nối. Trang không khả dụng khi bạn đăng nhập qua nhà cung cấp.
web-agents_list-available_description = Các tác nhân bạn có thể trò chuyện.
web-agents_list-available_empty = Không có tác nhân nào khả dụng cho tài khoản của bạn.
web-agent-availability_load_failed = Không thể kiểm tra xem tài khoản của bạn có thể dùng tác nhân này hay không.
web-agent-conversation_limit = Tất cả cuộc trò chuyện của bạn đang mở ở các tab hoặc ngăn khác. Hãy đóng một cuộc rồi thử lại.
web-agent-conversation_ended = Cuộc trò chuyện này đã kết thúc. Tin nhắn vẫn được giữ ở đây; hãy gửi một tin nhắn để bắt đầu cuộc trò chuyện mới.
web-agent-conversation_ends_with_page = Cuộc trò chuyện này kết thúc khi bạn rời khỏi hoặc tải lại trang này, hoặc đăng xuất.
web-agent-ready_status = Sẵn sàng
web-agent-conversation_started_over = Cuộc trò chuyện này đã bắt đầu lại. Tác nhân không còn các tin nhắn trước đó.
web-pairing-title = Ghép nối thiết bị
web-pairing-pair_new_device = Ghép nối thiết bị mới
web-pairing-pairing_code = Mã ghép nối
web-pairing-code_hint = Nhập mã này trên thiết bị mới
web-pairing-paired_devices = Thiết bị đã ghép nối
web-pairing-no_devices = Không có thiết bị nào được ghép nối.
web-pairing-name = Tên
web-pairing-type = Loại
web-pairing-paired = Đã ghép nối
web-pairing-last_seen = Lần cuối thấy
web-pairing-actions = Hành động
web-pairing-load_error = Không thể tải thiết bị
web-pairing-generate_error = Không thể tạo mã ghép nối
web-pairing-revoke_error = Không thể thu hồi thiết bị

# Common
web-common-loading = Đang tải...
web-common-retry = Thử lại
web-common-cancel = Hủy
web-common-confirm = Xác nhận
web-common-save = Lưu
web-common-delete = Xóa
web-common-edit = Chỉnh sửa
web-common-close = Đóng
web-common-refresh = Làm mới
web-common-back = Quay lại
web-common-name = Tên
web-common-status = Trạng thái

# Dashboard
web-dashboard-since_last_restart = Kể từ lần khởi động lại cuối
web-dashboard-cost_overview = Tổng quan chi phí
web-dashboard-filter_active = Đang hoạt động
web-dashboard-filter_all = Tất cả
web-dashboard-no_active_channels = Không có kênh đang hoạt động
web-dashboard-component_health = Sức khỏe thành phần
web-dashboard-load_error = Không thể tải bảng điều khiển
web-dashboard-session_label = Phiên
web-dashboard-daily_label = Hàng ngày
web-dashboard-monthly_label = Hàng tháng
web-dashboard-total_tokens_label = Tổng số token
web-dashboard-requests_label = Yêu cầu
web-dashboard-no_channels = Chưa cấu hình kênh nào
web-dashboard-active = Đang hoạt động
web-dashboard-inactive = Không hoạt động
web-dashboard-no_components = Không có thành phần nào báo cáo
web-dashboard-restarts = Khởi động lại
web-dashboard-tab_overview = Tổng quan
web-dashboard-tab_sessions = Phiên
web-dashboard-tab_channels = Kênh
web-dashboard-sessions_title = Phiên đang hoạt động
web-dashboard-no_sessions = Không có phiên đang hoạt động
web-dashboard-no_channels_detail = Không có chi tiết kênh
web-dashboard-loading_sessions = Đang tải phiên...
web-dashboard-loading_channels = Đang tải kênh...
web-dashboard-load_sessions_error = Không thể tải phiên
web-dashboard-load_channels_error = Không thể tải kênh

# Settings
web-settings-title = Cài đặt
web-settings-tab-appearance = Giao diện
web-settings-tab-typography = Kiểu chữ
web-settings-appearance = Giao diện
web-settings-typography = Kiểu chữ
web-settings-fontUi = Phông chữ giao diện
web-settings-fontMono = Phông chữ mã
web-settings-fontSize = Cỡ phông giao diện
web-settings-fontMonoSize = Cỡ phông mã
web-settings-preview = Xem trước
web-settings-previewText = Con cáo nâu nhanh nhẹn nhảy qua con chó lười biếng.
web-settings-language = Ngôn ngữ

# Theme
web-theme-mode = Chế độ giao diện
web-theme-accent = Màu nhấn
web-theme-system = Hệ thống
web-theme-dark = Tối
web-theme-light = Sáng
web-theme-oled = OLED đen
