### Dashboard translations. English provides the fallback for missing entries.

web-voice-sample_text = สวัสดี นี่คือตัวอย่างเสียงที่เลือก
web-sidebar-update_available = มีอัปเดต
web-upgrade-title = อัปเกรด
web-upgrade-current = ปัจจุบัน
web-upgrade-latest = ล่าสุด
web-upgrade-up_to_date = คุณใช้เวอร์ชันล่าสุดแล้ว
web-upgrade-notes = บันทึกการเผยแพร่
web-upgrade-check_failed = ตรวจหาอัปเดตไม่สำเร็จ
web-upgrade-open_release = ดูการเผยแพร่
web-upgrade-close = ปิด
web-upgrade-checking = กำลังตรวจหาอัปเดต…
web-upgrade-do_upgrade = อัปเกรดเดี๋ยวนี้
web-upgrade-confirm = ยืนยันการอัปเกรด
web-upgrade-cancel = ยกเลิก
web-upgrade-confirm_body = การดำเนินการนี้จะดาวน์โหลดและแทนที่ไบนารีที่กำลังทำงาน เวอร์ชันก่อนหน้าจะถูกสำรองไว้ คุณต้องรีสตาร์ทบริการเพื่อให้มีผล (หรือเปิดใช้การรีสตาร์ทอัตโนมัติภายใต้ตัวกำกับดูแล)
web-upgrade-auto_restart = รีสตาร์ทอัตโนมัติหลังอัปเกรด
web-upgrade-self_respawn_note = ไม่มีตัวกำกับดูแลที่นี่ — เดมอนจะรีสตาร์ทตัวเอง หากเวอร์ชันใหม่เริ่มไม่สำเร็จ บริการจะหยุดทำงาน (กู้คืนจากข้อมูลสำรอง .bak)
web-upgrade-manual_note = หลังอัปเกรด ให้รีสตาร์ทบริการเพื่อให้มีผล:
web-upgrade-upgrading = กำลังอัปเกรด…
web-upgrade-restarting = กำลังรีสตาร์ทบริการ…
web-upgrade-log = บันทึก
web-upgrade-done = อัปเกรดเสร็จสมบูรณ์
web-upgrade-now_running = กำลังทำงานอยู่
web-upgrade-restart_to_apply = รีสตาร์ทเพื่อให้มีผล:
web-upgrade-failed = อัปเกรดล้มเหลว
web-upgrade-disabled = การอัปเกรดด้วยตนเองถูกปิดใช้งานบนเกตเวย์นี้ (ตั้งค่า gateway.allow_self_upgrade)
web-upgrade-checks_disabled = การตรวจสอบการอัปเดตอัตโนมัติถูกปิดใช้งาน (ตั้งค่า gateway.check_updates)
web-upgrade-recheck = ตรวจสอบอีกครั้ง
web-upgrade-restart_waiting = กำลังรอให้กระบวนการใหม่กลับมาออนไลน์
web-upgrade-restart_elapsed = ผ่านไป
web-upgrade-reloading = กำลังโหลดแดชบอร์ดอีกครั้ง…
web-upgrade-phase-preflight = ตรวจสอบก่อน
web-upgrade-phase-download = ดาวน์โหลด
web-upgrade-phase-backup = สำรองข้อมูล
web-upgrade-phase-verify = ตรวจสอบ
web-upgrade-phase-swap = สลับ
web-upgrade-phase-cleanup = ล้างข้อมูล

# Navigation
web-nav-dashboard = แดชบอร์ด
web-nav-agent = เอเจนต์
web-nav-agents = เอเจนต์
web-nav-tools = เครื่องมือ
web-nav-cron = งานตามกำหนดเวลา
web-nav-integrations = การเชื่อมต่อ
web-nav-skills = ทักษะ
web-nav-memory = หน่วยความจำ
web-nav-config = Config
web-nav-logs = บันทึก
web-nav-doctor = วินิจฉัย
web-nav-canvas = แคนวาส
web-nav-acp = ACP

# Dashboard
web-dashboard-uptime = เวลาทำงาน
web-dashboard-gateway_port = พอร์ตเกตเวย์
web-dashboard-channels = ช่องทาง
web-dashboard-health = สถานะสุขภาพ

# Agent / Chat
web-agent-send = ส่ง
web-agent-start_conversation = ส่งข้อความเพื่อเริ่มการสนทนา
web-agent-type_message = พิมพ์ข้อความ...
web-agent-connecting = กำลังเชื่อมต่อ...
web-agent-connection_error = เกิดข้อผิดพลาดในการเชื่อมต่อ กำลังพยายามเชื่อมต่อใหม่...
web-agent-tool_call_prefix = [เรียกใช้เครื่องมือ]
web-agent-tool_result_prefix = [ผลลัพธ์เครื่องมือ]
web-agent-error_prefix = [ข้อผิดพลาด]
web-agent-unknown_error = ข้อผิดพลาดที่ไม่ทราบสาเหตุ
web-agent-send_error = ไม่สามารถส่งข้อความได้ กรุณาลองอีกครั้ง
web-agent-copy_message = คัดลอกข้อความ
web-agent-connected_status = เชื่อมต่อแล้ว
web-agent-disconnected_status = ตัดการเชื่อมต่อ

# Slash commands
web-agent-cmd_unknown = { "คำสั่งที่ไม่รู้จัก: {cmd} พิมพ์ /help เพื่อดูคำสั่งที่ใช้ได้" }
web-agent-cmd_help_header = คำสั่งที่ใช้ได้:
web-agent-cmd_help_help = แสดงรายการคำสั่งนี้
web-agent-cmd_help_clear = ล้างการสนทนา
web-agent-cmd_help_model = แสดงหรือเปลี่ยนโมเดลที่ใช้งานอยู่
web-agent-cmd_cleared = ล้างการสนทนาแล้ว
web-agent-cmd_model_current = { "โมเดลปัจจุบัน: {model}" }
web-agent-cmd_model_none = ขณะนี้ไม่ได้เลือกโมเดลใด
web-agent-cmd_model_available = { "โมเดลที่ใช้ได้: {models}" }
web-agent-cmd_model_unknown = { "โมเดลที่ไม่รู้จัก: {model} โมเดลที่ใช้ได้: {models}" }
web-agent-cmd_model_switching = { "กำลังเปลี่ยนเป็นโมเดล: {model}…" }
web-agent-cmd_model_busy = กำลังเปลี่ยนโมเดลอยู่ โปรดรอจนกว่าจะเสร็จสิ้น
web-agent-cmd_model_failed = { "ไม่สามารถเปลี่ยนเป็นโมเดล: {model}" }
web-agent-cmd_help_escape = เคล็ดลับ: หากต้องการส่งข้อความที่ขึ้นต้นด้วย / ให้พิมพ์ // แทน (เช่น //foo จะส่ง /foo)
web-agent-cmd_hint_title = คำสั่ง

# Tools
web-tools-title = เครื่องมือที่ใช้ได้
web-tools-name = ชื่อ
web-tools-search = ค้นหาเครื่องมือ...
web-tools-empty = ไม่มีเครื่องมือที่ใช้ได้
web-tools-agent_tools = เครื่องมือเอเจนต์
web-tools-cli_tools = เครื่องมือ CLI
web-tools-parameter_schema = สคีมาพารามิเตอร์
web-tools-path = เส้นทาง
web-tools-version = เวอร์ชัน
web-tools-category = หมวดหมู่
web-tools-load_error = ไม่สามารถโหลดเครื่องมือได้

# Cron
web-cron-scheduled_tasks = งานตามกำหนดเวลา
web-cron-add_job = เพิ่มงาน
web-cron-add_modal_title = เพิ่มงาน Cron
web-cron-delete = ลบ
web-cron-name = ชื่อ
web-cron-name_optional = ชื่อ (ไม่บังคับ)
web-cron-command = คำสั่ง
web-cron-command_required = คำสั่ง
web-cron-schedule_required = กำหนดเวลา
web-cron-next_run = การรันถัดไป
web-cron-last_status = สถานะล่าสุด
web-cron-enabled = เปิดใช้งาน
web-cron-enabled_status = เปิดใช้งาน
web-cron-disabled_status = ปิดใช้งาน
web-cron-empty = ไม่มีงานตามกำหนดเวลา
web-cron-confirm_delete = คุณแน่ใจหรือไม่ว่าต้องการลบงานนี้?
web-cron-load_error = ไม่สามารถโหลดงาน Cron ได้
web-cron-validation_error = กำหนดเวลาและคำสั่งเป็นข้อมูลจำเป็น
web-cron-add_error = ไม่สามารถเพิ่มงานได้
web-cron-delete_error = ไม่สามารถลบงานได้
web-cron-cancel = ยกเลิก
web-cron-adding = กำลังเพิ่ม...
web-cron-id = ID
web-cron-actions = การดำเนินการ
web-cron-loading_run_history = กำลังโหลดประวัติการรัน...
web-cron-load_run_history_error = ไม่สามารถโหลดประวัติการรันได้
web-cron-no_runs = ยังไม่มีบันทึกการรัน
web-cron-recent_runs = การรันล่าสุด
web-cron-yes = ใช่
web-cron-no = ไม่
web-cron-edit = แก้ไข
web-cron-edit_modal_title = แก้ไขงาน Cron
web-cron-edit_error = ไม่สามารถอัปเดตงานได้
web-cron-saving = กำลังบันทึก...
web-cron-save = บันทึก
web-cron-job_type = ประเภทงาน
web-cron-job_type_shell = Shell
web-cron-job_type_agent = เอเจนต์
web-cron-prompt_required = พรอมต์
web-cron-prompt_placeholder = เช่น สรุปบันทึกระบบล่าสุด
web-cron-prompt_required_error = พรอมต์จำเป็นสำหรับงานเอเจนต์
web-cron-command_required_error = คำสั่งจำเป็นสำหรับงาน Shell
web-cron-model_optional = โมเดล (ไม่บังคับ)
web-cron-model_placeholder = เช่น gpt-4o (ใช้ค่าเริ่มต้นถ้าว่าง)
web-cron-session_target = เป้าหมายเซสชัน
web-cron-session_isolated = แยก
web-cron-session_main = หลัก
web-cron-allowed_tools_optional = เครื่องมือที่อนุญาต (ไม่บังคับ)
web-cron-uses_memory = ใช้หน่วยความจำ
web-cron-uses_memory_help = เปิดการเข้าถึงหน่วยความจำสำหรับงานนี้ (ค่าเริ่มต้น: เปิด)
web-cron-trigger = เรียกใช้ตอนนี้
web-cron-trigger_error = ทริกเกอร์งานล้มเหลว
web-cron-dismiss = ปิด

# Integrations
web-integrations-title = การเชื่อมต่อ
web-integrations-empty = ไม่พบการเชื่อมต่อ
web-integrations-load_error = ไม่สามารถโหลดการเชื่อมต่อได้
web-integrations-status_active = ใช้งานอยู่
web-integrations-status_available = พร้อมใช้งาน

# Config

# Logs
web-logs-title = บันทึกแบบเรียลไทม์
web-logs-pause = หยุดชั่วคราว
web-logs-resume = ดำเนินการต่อ
web-logs-events = เหตุการณ์

# Doctor
web-doctor-diagnostics_title = การวินิจฉัย
web-doctor-run_diagnostics = เรียกใช้การวินิจฉัย
web-doctor-running_btn = กำลังดำเนินการ...
web-doctor-running_desc = กำลังวินิจฉัย...
web-doctor-running_hint = อาจใช้เวลาสักครู่
web-doctor-issues_found = พบปัญหา
web-doctor-warnings_summary = คำเตือน
web-doctor-all_clear = ทุกอย่างปกติ
web-doctor-system_diagnostics = การวินิจฉัยระบบ
web-doctor-empty_hint = คลิก "เรียกใช้การวินิจฉัย" เพื่อตรวจสอบการติดตั้ง ZeroClaw ของคุณ

# Auth / Pairing
web-auth-logout = ออกจากระบบ

# Dashboard sign-in
web-auth-signin-with = { "ลงชื่อเข้าใช้ด้วย {provider}" }
web-auth-signin-redirecting = กำลังเปลี่ยนเส้นทาง…
web-auth-signin-or_pair = หรือจับคู่เบราว์เซอร์นี้
web-auth-signin-signed_out_note = { "คุณออกจากระบบ ZeroClaw แล้ว คุณอาจยังลงชื่อเข้าใช้ {provider} อยู่" }
web-auth-signin-session_ended = เซสชันของคุณสิ้นสุดแล้ว ลงชื่อเข้าใช้อีกครั้งเพื่อดำเนินการต่อ
web-auth-signin-pairing_status_host = ป้อนรหัสจับคู่จากโฮสต์ของเกตเวย์
web-auth-signin-pairing_status_checking = กำลังตรวจสอบสถานะการจับคู่…
web-auth-signin-pairing_status_ready = รหัสจับคู่ของคุณ — คลิกจับคู่เพื่อเชื่อมต่อ
web-auth-signin-pairing_recovery = { "ก่อนที่เบราว์เซอร์นี้จะจับคู่ได้ ให้สร้างรหัสบนเครื่องที่รันเกตเวย์ แล้วรัน: {command}" }
web-auth-sign_out = ออกจากระบบ
web-auth-sign_out_failed = ออกจากระบบไม่สำเร็จ ตรวจสอบการเชื่อมต่อแล้วลองอีกครั้ง
web-auth-account-menu = บัญชี
web-auth-account-signed_in_with = { "ลงชื่อเข้าใช้ด้วย {provider} แล้ว" }
web-auth-account-admin = ผู้ดูแลระบบ
web-auth-account-sign_out_note = { "ออกจากระบบ ZeroClaw เท่านั้น ไม่ได้ออกจาก {provider}" }
web-auth-reauth-expiring = การลงชื่อเข้าใช้ของคุณจะหมดอายุในอีกไม่ถึง 2 นาที
web-auth-reauth-sign_in_again = ลงชื่อเข้าใช้อีกครั้ง
web-auth-reauth-title = การลงชื่อเข้าใช้ของคุณหมดอายุแล้ว
web-auth-reauth-body = { "ลงชื่อเข้าใช้อีกครั้งด้วย {provider} เพื่อดำเนินการต่อ หน้านี้และสิ่งที่คุณกำลังพิมพ์จะยังคงอยู่" }
web-auth-reauth-waiting = ลงชื่อเข้าใช้ให้เสร็จในหน้าต่างที่เปิดขึ้น
web-auth-reauth-check_again = ตรวจสอบอีกครั้ง
web-auth-reauth-popup_blocked = เบราว์เซอร์บล็อกหน้าต่างลงชื่อเข้าใช้ อนุญาตป๊อปอัปสำหรับไซต์นี้แล้วลองอีกครั้ง หรือดำเนินการต่อในแท็บนี้ (การเปลี่ยนแปลงที่ยังไม่ได้บันทึกในหน้านี้อาจสูญหาย)
web-auth-reauth-continue_here = ดำเนินการต่อในแท็บนี้
web-auth-not_available = ไม่พร้อมใช้งานสำหรับบัญชีของคุณ
web-auth-not_available_body = บัญชีของคุณไม่มีสิทธิ์เข้าถึงหน้านี้ หากต้องการ โปรดติดต่อผู้ดูแลระบบ
web-auth-not_available_pairing = หน้านี้ต้องใช้เบราว์เซอร์ที่จับคู่แล้ว ไม่สามารถใช้ได้เมื่อลงชื่อเข้าใช้ผ่านผู้ให้บริการ
web-agents_list-available_description = เอเจนต์ที่คุณแชทด้วยได้
web-agents_list-available_empty = ไม่มีเอเจนต์ที่พร้อมใช้งานสำหรับบัญชีของคุณ
web-agent-availability_load_failed = ไม่สามารถตรวจสอบได้ว่าบัญชีของคุณใช้เอเจนต์นี้ได้หรือไม่
web-agent-conversation_limit = การสนทนาทั้งหมดของคุณเปิดอยู่ในแท็บหรือแผงอื่น ปิดหนึ่งรายการแล้วลองอีกครั้ง
web-agent-conversation_ended = การสนทนานี้สิ้นสุดแล้ว ข้อความยังคงอยู่ที่นี่ ส่งข้อความเพื่อเริ่มการสนทนาใหม่
web-agent-conversation_ends_with_page = การสนทนานี้จะสิ้นสุดเมื่อคุณออกจากหน้านี้ โหลดหน้าใหม่ หรือออกจากระบบ
web-agent-ready_status = พร้อม
web-agent-conversation_started_over = การสนทนานี้เริ่มต้นใหม่แล้ว เอเจนต์ไม่มีข้อความก่อนหน้าอีกต่อไป

# Common
web-common-loading = กำลังโหลด...
web-common-retry = ลองอีกครั้ง
web-common-cancel = ยกเลิก
web-common-confirm = ยืนยัน
web-common-save = บันทึก
web-common-delete = ลบ
web-common-edit = แก้ไข
web-common-close = ปิด
web-common-refresh = รีเฟรช
web-common-back = กลับ
web-common-name = ชื่อ
web-common-status = สถานะ

# Dashboard
web-dashboard-since_last_restart = ตั้งแต่การรีสตาร์ทล่าสุด
web-dashboard-cost_overview = ภาพรวมค่าใช้จ่าย
web-dashboard-filter_active = ใช้งานอยู่
web-dashboard-filter_all = ทั้งหมด
web-dashboard-no_active_channels = ไม่มีช่องทางที่ใช้งานอยู่
web-dashboard-component_health = สถานะสุขภาพคอมโพเนนต์
web-dashboard-load_error = ไม่สามารถโหลดแดชบอร์ดได้
web-dashboard-session_label = เซสชัน
web-dashboard-daily_label = รายวัน
web-dashboard-monthly_label = รายเดือน
web-dashboard-total_tokens_label = Token ทั้งหมด
web-dashboard-requests_label = คำขอ
web-dashboard-no_channels = ไม่มีช่องทางที่ตั้งค่าไว้
web-dashboard-active = ใช้งานอยู่
web-dashboard-inactive = ไม่ใช้งาน
web-dashboard-no_components = ไม่มีคอมโพเนนต์ที่รายงาน
web-dashboard-restarts = รีสตาร์ท
web-dashboard-tab_overview = ภาพรวม
web-dashboard-tab_sessions = เซสชัน
web-dashboard-tab_channels = ช่องทาง
web-dashboard-sessions_title = เซสชันที่ใช้งานอยู่
web-dashboard-no_sessions = ไม่มีเซสชันที่ใช้งานอยู่
web-dashboard-no_channels_detail = ไม่มีรายละเอียดช่องทาง
web-dashboard-loading_sessions = กำลังโหลดเซสชัน...
web-dashboard-loading_channels = กำลังโหลดช่องทาง...
web-dashboard-load_sessions_error = ไม่สามารถโหลดเซสชันได้
web-dashboard-load_channels_error = ไม่สามารถโหลดช่องทางได้

# Settings
web-settings-title = การตั้งค่า
web-settings-tab-appearance = ลักษณะที่ปรากฏ
web-settings-tab-typography = ตัวอักษร
web-settings-appearance = ลักษณะที่ปรากฏ
web-settings-typography = ตัวอักษร
web-settings-fontUi = ฟอนต์ UI
web-settings-fontMono = ฟอนต์โค้ด
web-settings-fontSize = ขนาดฟอนต์ UI
web-settings-fontMonoSize = ขนาดฟอนต์โค้ด
web-settings-preview = ตัวอย่าง
web-settings-previewText = นายสมชายชอบกินข้าวผัดกระเพราไก่ไข่ดาวทุกวัน
web-settings-language = ภาษา

# Theme
web-theme-mode = โหมดธีม
web-theme-accent = สีเน้น
web-theme-system = ระบบ
web-theme-dark = มืด
web-theme-light = สว่าง
web-theme-oled = OLED ดำ
