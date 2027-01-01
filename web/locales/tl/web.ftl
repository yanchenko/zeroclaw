### Dashboard translations. English provides the fallback for missing entries.

web-voice-sample_text = Kumusta. Ito ay halimbawa ng napiling boses.
web-sidebar-update_available = May available na update
web-upgrade-title = I-upgrade
web-upgrade-current = Kasalukuyan
web-upgrade-latest = Pinakabago
web-upgrade-up_to_date = Nasa pinakabagong bersyon ka na.
web-upgrade-notes = Release notes
web-upgrade-check_failed = Hindi matingnan ang mga update
web-upgrade-open_release = Tingnan ang release
web-upgrade-close = Isara
web-upgrade-checking = Tinitingnan ang mga update…
web-upgrade-do_upgrade = Mag-upgrade na
web-upgrade-confirm = Kumpirmahin ang upgrade
web-upgrade-cancel = Kanselahin
web-upgrade-confirm_body = Magda-download at papalitan nito ang tumatakbong binary. Naba-back up ang naunang bersyon. Kailangan mong i-restart ang serbisyo para mailapat ito (o paganahin ang awtomatikong restart sa ilalim ng supervisor).
web-upgrade-auto_restart = Awtomatikong mag-restart pagkatapos mag-upgrade
web-upgrade-self_respawn_note = Walang supervisor dito — ang daemon ang nire-restart ang sarili nito. Kung hindi makapag-simula ang bagong bersyon, mananatiling nakahinto ang serbisyo (i-recover mula sa .bak backup).
web-upgrade-manual_note = Pagkatapos mag-upgrade, i-restart ang serbisyo para mailapat:
web-upgrade-upgrading = Nag-a-upgrade…
web-upgrade-restarting = Nire-restart ang serbisyo…
web-upgrade-log = Log
web-upgrade-done = Tapos na ang upgrade
web-upgrade-now_running = tumatakbo na
web-upgrade-restart_to_apply = I-restart para mailapat:
web-upgrade-failed = Nabigo ang upgrade
web-upgrade-disabled = Naka-disable ang self-upgrade sa gateway na ito (itakda ang gateway.allow_self_upgrade).
web-upgrade-checks_disabled = Naka-disable ang awtomatikong pagsuri ng update (itakda ang gateway.check_updates).
web-upgrade-recheck = Suriin muli
web-upgrade-restart_waiting = Naghihintay na bumalik ang bagong proseso
web-upgrade-restart_elapsed = Lumipas
web-upgrade-reloading = Niri-reload ang dashboard…
web-upgrade-phase-preflight = Preflight
web-upgrade-phase-download = Download
web-upgrade-phase-backup = Backup
web-upgrade-phase-verify = Pag-verify
web-upgrade-phase-swap = Pagpapalit
web-upgrade-phase-cleanup = Paglilinis

# Navigation
web-nav-dashboard = Dashboard
web-nav-agent = Ahente
web-nav-agents = Ahente
web-nav-tools = Mga Kagamitan
web-nav-cron = Mga Nakaiskedyul na Gawain
web-nav-integrations = Mga Integrasyon
web-nav-skills = Mga Kasanayan
web-nav-memory = Memorya
web-nav-config = Config
web-nav-logs = Mga Log
web-nav-doctor = Diagnostiko
web-nav-canvas = Canvas
web-nav-acp = ACP

# Dashboard
web-dashboard-uptime = Oras ng Pagpapatakbo
web-dashboard-gateway_port = Port ng Gateway
web-dashboard-channels = Mga Channel
web-dashboard-health = Kalusugan

# Agent / Chat
web-agent-send = Ipadala
web-agent-start_conversation = Magpadala ng mensahe upang simulan ang pag-uusap
web-agent-type_message = Mag-type ng mensahe...
web-agent-connecting = Kumokonekta...
web-agent-connection_error = Error sa koneksyon. Sinusubukang kumonekta muli...
web-agent-tool_call_prefix = [Tawag sa Kagamitan]
web-agent-tool_result_prefix = [Resulta ng Kagamitan]
web-agent-error_prefix = [Error]
web-agent-unknown_error = Hindi kilalang error
web-agent-send_error = Hindi maipadala ang mensahe. Pakisubukan muli.
web-agent-copy_message = Kopyahin ang mensahe
web-agent-connected_status = Konektado
web-agent-disconnected_status = Hindi Konektado

# Slash commands
web-agent-cmd_unknown = { "Hindi kilalang utos: {cmd}. I-type ang /help para makita ang mga available na utos." }
web-agent-cmd_help_header = Mga available na utos:
web-agent-cmd_help_help = ipakita ang listahan ng mga utos na ito
web-agent-cmd_help_clear = i-clear ang pag-uusap
web-agent-cmd_help_model = ipakita o palitan ang aktibong modelo
web-agent-cmd_cleared = Na-clear ang pag-uusap.
web-agent-cmd_model_current = { "Kasalukuyang modelo: {model}" }
web-agent-cmd_model_none = Walang napiling modelo sa kasalukuyan.
web-agent-cmd_model_available = { "Mga available na modelo: {models}" }
web-agent-cmd_model_unknown = { "Hindi kilalang modelo: {model}. Mga available na modelo: {models}" }
web-agent-cmd_model_switching = { "Lumilipat sa modelo: {model}…" }
web-agent-cmd_model_busy = May kasalukuyang paglipat ng modelo. Maghintay hanggang matapos ito.
web-agent-cmd_model_failed = { "Nabigong lumipat sa modelo: {model}." }
web-agent-cmd_help_escape = Tip: upang magpadala ng mensaheng nagsisimula sa /, i-type ang // sa halip (hal., ipapadala ng //foo ang /foo).
web-agent-cmd_hint_title = Mga Utos

# Tools
web-tools-title = Mga Magagamit na Kagamitan
web-tools-name = Pangalan
web-tools-search = Maghanap ng mga kagamitan...
web-tools-empty = Walang magagamit na kagamitan.
web-tools-agent_tools = Mga Kagamitan ng Ahente
web-tools-cli_tools = Mga Kagamitan ng CLI
web-tools-parameter_schema = Schema ng Parameter
web-tools-path = Landas
web-tools-version = Bersyon
web-tools-category = Kategorya
web-tools-load_error = Hindi ma-load ang mga kagamitan

# Cron
web-cron-scheduled_tasks = Mga Nakaiskedyul na Gawain
web-cron-add_job = Magdagdag ng Gawain
web-cron-add_modal_title = Magdagdag ng Cron Job
web-cron-delete = Tanggalin
web-cron-name = Pangalan
web-cron-name_optional = Pangalan (opsyonal)
web-cron-command = Utos
web-cron-command_required = Utos
web-cron-schedule_required = Iskedyul
web-cron-next_run = Susunod na Pagpapatakbo
web-cron-last_status = Huling Katayuan
web-cron-enabled = Naka-enable
web-cron-enabled_status = Naka-enable
web-cron-disabled_status = Naka-disable
web-cron-empty = Walang nakaiskedyul na gawain.
web-cron-confirm_delete = Sigurado ka bang gusto mong tanggalin ang gawaing ito?
web-cron-load_error = Hindi ma-load ang mga Cron job
web-cron-validation_error = Kinakailangan ang iskedyul at utos.
web-cron-add_error = Hindi maidagdag ang gawain
web-cron-delete_error = Hindi matanggal ang gawain
web-cron-cancel = Kanselahin
web-cron-adding = Idinadagdag...
web-cron-id = ID
web-cron-actions = Mga Aksyon
web-cron-loading_run_history = Nilo-load ang kasaysayan ng pagpapatakbo...
web-cron-load_run_history_error = Hindi ma-load ang kasaysayan ng pagpapatakbo
web-cron-no_runs = Wala pang naitatalang pagpapatakbo.
web-cron-recent_runs = Mga Kamakailang Pagpapatakbo
web-cron-yes = Oo
web-cron-no = Hindi
web-cron-edit = I-edit
web-cron-edit_modal_title = I-edit ang Cron Job
web-cron-edit_error = Hindi ma-update ang gawain
web-cron-saving = Sine-save...
web-cron-save = I-save
web-cron-job_type = Uri ng Gawain
web-cron-job_type_shell = Shell
web-cron-job_type_agent = Ahente
web-cron-prompt_required = Prompt
web-cron-prompt_placeholder = hal. I-buod ang pinakabagong mga log ng sistema
web-cron-prompt_required_error = Kinakailangan ang prompt para sa mga gawain ng ahente.
web-cron-command_required_error = Kinakailangan ang utos para sa mga gawain ng shell.
web-cron-model_optional = Modelo (opsyonal)
web-cron-model_placeholder = hal. gpt-4o (gagamitin ang default kung walang laman)
web-cron-session_target = Target ng Session
web-cron-session_isolated = Nakahiwalay
web-cron-session_main = Pangunahin
web-cron-allowed_tools_optional = Pinapayagang Mga Kasangkapan (opsyonal)
web-cron-uses_memory = Gamitin ang Memorya
web-cron-uses_memory_help = Paganahin ang access sa memorya para sa gawaing ito (default: naka-enable)
web-cron-trigger = Patakbuhin ngayon
web-cron-trigger_error = Nabigong i-trigger ang gawain
web-cron-dismiss = Isara

# Integrations
web-integrations-title = Mga Integrasyon
web-integrations-empty = Walang nahanap na integrasyon.
web-integrations-load_error = Hindi ma-load ang mga integrasyon
web-integrations-status_active = Aktibo
web-integrations-status_available = Magagamit

# Config

# Logs
web-logs-title = Mga Live na Log
web-logs-pause = I-pause
web-logs-resume = Ituloy
web-logs-events = mga event

# Doctor
web-doctor-diagnostics_title = Diagnostiko
web-doctor-run_diagnostics = Patakbuhin ang Diagnostiko
web-doctor-running_btn = Pinapatakbo...
web-doctor-running_desc = Pinapatakbo ang diagnostiko...
web-doctor-running_hint = Maaaring tumagal ng ilang segundo.
web-doctor-issues_found = Mga Nahanap na Isyu
web-doctor-warnings_summary = Mga Babala
web-doctor-all_clear = Walang Problema
web-doctor-system_diagnostics = Diagnostiko ng Sistema
web-doctor-empty_hint = I-click ang "Patakbuhin ang Diagnostiko" upang suriin ang iyong ZeroClaw installation.

# Auth / Pairing
web-auth-logout = Mag-logout

# Dashboard sign-in
web-auth-signin-with = { "Mag-sign in gamit ang {provider}" }
web-auth-signin-redirecting = Nire-redirect…
web-auth-signin-or_pair = o ipares ang browser na ito
web-auth-signin-signed_out_note = { "Naka-sign out ka na sa ZeroClaw. Maaaring naka-sign in ka pa rin sa {provider}." }
web-auth-signin-session_ended = Natapos na ang iyong session. Mag-sign in muli para magpatuloy.
web-auth-signin-pairing_status_host = Ilagay ang pairing code mula sa gateway host
web-auth-signin-pairing_status_checking = Sinusuri ang estado ng pagpapares…
web-auth-signin-pairing_status_ready = Ang pairing code mo — i-click ang Pair para kumonekta
web-auth-signin-pairing_recovery = { "Bago maipares ang browser na ito, gumawa ng code sa makinang nagpapatakbo ng gateway. Patakbuhin: {command}" }
web-auth-sign_out = Mag-sign out
web-auth-sign_out_failed = Hindi makapag-sign out. Suriin ang iyong koneksyon at subukan muli.
web-auth-account-menu = Account
web-auth-account-signed_in_with = { "Naka-sign in gamit ang {provider}" }
web-auth-account-admin = Administrator
web-auth-account-sign_out_note = { "Sa ZeroClaw ka lang nito isa-sign out, hindi sa {provider}." }
web-auth-reauth-expiring = Mag-e-expire ang iyong sign-in sa loob ng wala pang 2 minuto.
web-auth-reauth-sign_in_again = Mag-sign in muli
web-auth-reauth-title = Nag-expire na ang iyong sign-in
web-auth-reauth-body = { "Mag-sign in muli gamit ang {provider} para magpatuloy. Mananatili ang pahinang ito at ang anumang tinatype mo." }
web-auth-reauth-waiting = Tapusin ang pag-sign in sa window na nagbukas.
web-auth-reauth-check_again = Suriin muli
web-auth-reauth-popup_blocked = Hinarang ng iyong browser ang sign-in window. Payagan ang mga pop-up para sa site na ito at subukan muli, o magpatuloy sa tab na ito (maaaring mawala ang mga hindi na-save na pagbabago sa pahinang ito).
web-auth-reauth-continue_here = Magpatuloy sa tab na ito
web-auth-not_available = Hindi available para sa iyong account
web-auth-not_available_body = Walang access ang iyong account sa pahinang ito. Magtanong sa isang administrator kung kailangan mo ito.
web-auth-not_available_pairing = Kailangan ng pahinang ito ng naka-pares na browser. Hindi ito available kapag nag-sign in ka gamit ang isang provider.
web-agents_list-available_description = Mga ahente na maaari mong kausapin.
web-agents_list-available_empty = Walang ahenteng available para sa iyong account.
web-agent-availability_load_failed = Hindi masuri kung magagamit ng iyong account ang ahenteng ito.
web-agent-conversation_limit = Bukas ang lahat ng usapan mo sa ibang tab o pane. Isara ang isa, saka subukan muli.
web-agent-conversation_ended = Natapos na ang usapang ito. Mananatili rito ang mga mensahe nito; magpadala ng mensahe para magsimula ng bagong usapan.
web-agent-conversation_ends_with_page = Natatapos ang usapang ito kapag umalis ka o nag-reload ng pahinang ito, o nag-sign out.
web-agent-ready_status = Handa
web-agent-conversation_started_over = Nagsimula muli ang usapang ito. Wala na sa ahente ang mga naunang mensahe.

# Common
web-common-loading = Nilo-load...
web-common-retry = Subukan Muli
web-common-cancel = Kanselahin
web-common-confirm = Kumpirmahin
web-common-save = I-save
web-common-delete = Tanggalin
web-common-edit = I-edit
web-common-close = Isara
web-common-refresh = I-refresh
web-common-back = Bumalik
web-common-name = Pangalan
web-common-status = Katayuan

# Dashboard
web-dashboard-since_last_restart = Mula sa huling restart
web-dashboard-cost_overview = Pangkalahatang-tanaw ng Gastos
web-dashboard-filter_active = Aktibo
web-dashboard-filter_all = Lahat
web-dashboard-no_active_channels = Walang aktibong channel
web-dashboard-component_health = Kalusugan ng Komponent
web-dashboard-load_error = Hindi ma-load ang dashboard
web-dashboard-session_label = Sesyon
web-dashboard-daily_label = Araw-araw
web-dashboard-monthly_label = Buwanan
web-dashboard-total_tokens_label = Kabuuang Token
web-dashboard-requests_label = Mga Kahilingan
web-dashboard-no_channels = Walang naka-configure na channel
web-dashboard-active = Aktibo
web-dashboard-inactive = Hindi Aktibo
web-dashboard-no_components = Walang nag-uulat na komponent
web-dashboard-restarts = Mga Restart
web-dashboard-tab_overview = Pangkalahatang-tanaw
web-dashboard-tab_sessions = Mga Sesyon
web-dashboard-tab_channels = Mga Channel
web-dashboard-sessions_title = Mga Aktibong Sesyon
web-dashboard-no_sessions = Walang aktibong sesyon
web-dashboard-no_channels_detail = Walang magagamit na detalye ng channel
web-dashboard-loading_sessions = Nilo-load ang mga sesyon...
web-dashboard-loading_channels = Nilo-load ang mga channel...
web-dashboard-load_sessions_error = Hindi ma-load ang mga sesyon
web-dashboard-load_channels_error = Hindi ma-load ang mga channel

# Settings
web-settings-title = Mga Setting
web-settings-tab-appearance = Hitsura
web-settings-tab-typography = Tipograpiya
web-settings-appearance = Hitsura
web-settings-typography = Tipograpiya
web-settings-fontUi = Font ng UI
web-settings-fontMono = Font ng Code
web-settings-fontSize = Laki ng Font ng UI
web-settings-fontMonoSize = Laki ng Font ng Code
web-settings-preview = Preview
web-settings-previewText = Ang mabilis na kayumangging soro ay tumalon sa tamad na aso.
web-settings-language = Wika

# Theme
web-theme-mode = Mode ng Tema
web-theme-accent = Kulay ng Accent
web-theme-system = Sistema
web-theme-dark = Madilim
web-theme-light = Maliwanag
web-theme-oled = OLED Itim
