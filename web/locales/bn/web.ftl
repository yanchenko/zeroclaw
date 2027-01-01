### Dashboard translations. English provides the fallback for missing entries.

web-voice-sample_text = নমস্কার। এটি নির্বাচিত কণ্ঠের একটি নমুনা।
web-sidebar-update_available = আপডেট উপলব্ধ
web-upgrade-title = আপগ্রেড
web-upgrade-current = বর্তমান
web-upgrade-latest = সর্বশেষ
web-upgrade-up_to_date = আপনি সর্বশেষ সংস্করণে আছেন।
web-upgrade-notes = রিলিজ নোট
web-upgrade-check_failed = আপডেট পরীক্ষা করা যায়নি
web-upgrade-open_release = রিলিজ দেখুন
web-upgrade-close = বন্ধ করুন
web-upgrade-checking = আপডেট পরীক্ষা করা হচ্ছে…
web-upgrade-do_upgrade = এখনই আপগ্রেড
web-upgrade-confirm = আপগ্রেড নিশ্চিত করুন
web-upgrade-cancel = বাতিল
web-upgrade-confirm_body = এটি চলমান বাইনারি ডাউনলোড করে প্রতিস্থাপন করবে। পূর্ববর্তী সংস্করণ ব্যাকআপ রাখা হয়। প্রয়োগ করতে সার্ভিস পুনরায় চালু করতে হবে (অথবা সুপারভাইজারের অধীনে স্বয়ংক্রিয় রিস্টার্ট সক্ষম করুন)।
web-upgrade-auto_restart = আপগ্রেডের পরে স্বয়ংক্রিয়ভাবে রিস্টার্ট
web-upgrade-self_respawn_note = এখানে কোনো সুপারভাইজার নেই — ডেমন নিজেই পুনরায় চালু হয়। নতুন সংস্করণ চালু না হলে সার্ভিস বন্ধ থাকবে (.bak ব্যাকআপ থেকে পুনরুদ্ধার করুন)।
web-upgrade-manual_note = আপগ্রেডের পরে প্রয়োগ করতে সার্ভিস রিস্টার্ট করুন:
web-upgrade-upgrading = আপগ্রেড হচ্ছে…
web-upgrade-restarting = সার্ভিস রিস্টার্ট হচ্ছে…
web-upgrade-log = লগ
web-upgrade-done = আপগ্রেড সম্পূর্ণ
web-upgrade-now_running = এখন চলছে
web-upgrade-restart_to_apply = প্রয়োগ করতে রিস্টার্ট করুন:
web-upgrade-failed = আপগ্রেড ব্যর্থ
web-upgrade-disabled = এই গেটওয়েতে সেলফ-আপগ্রেড নিষ্ক্রিয় (gateway.allow_self_upgrade সেট করুন)।
web-upgrade-checks_disabled = স্বয়ংক্রিয় আপডেট পরীক্ষা নিষ্ক্রিয় (gateway.check_updates সেট করুন)।
web-upgrade-recheck = আবার পরীক্ষা করুন
web-upgrade-restart_waiting = নতুন প্রক্রিয়া অনলাইনে ফিরে আসার জন্য অপেক্ষা
web-upgrade-restart_elapsed = অতিবাহিত
web-upgrade-reloading = ড্যাশবোর্ড পুনরায় লোড হচ্ছে…
web-upgrade-phase-preflight = প্রিফ্লাইট
web-upgrade-phase-download = ডাউনলোড
web-upgrade-phase-backup = ব্যাকআপ
web-upgrade-phase-verify = যাচাই
web-upgrade-phase-swap = অদলবদল
web-upgrade-phase-cleanup = পরিষ্কার

# Navigation
web-nav-dashboard = ড্যাশবোর্ড
web-nav-agent = এজেন্ট
web-nav-agents = এজেন্ট
web-nav-tools = টুলস
web-nav-cron = নির্ধারিত কাজ
web-nav-integrations = ইন্টিগ্রেশন
web-nav-skills = দক্ষতা
web-nav-memory = মেমরি
web-nav-config = Config
web-nav-logs = লগ
web-nav-doctor = ডক্টর
web-nav-canvas = ক্যানভাস
web-nav-acp = ACP

# Dashboard
web-dashboard-uptime = আপটাইম
web-dashboard-gateway_port = গেটওয়ে পোর্ট
web-dashboard-channels = চ্যানেল
web-dashboard-health = স্বাস্থ্য

# Agent / Chat
web-agent-send = পাঠান
web-agent-start_conversation = কথোপকথন শুরু করতে একটি বার্তা পাঠান
web-agent-type_message = একটি বার্তা লিখুন...
web-agent-connecting = সংযোগ হচ্ছে...
web-agent-connection_error = সংযোগ ত্রুটি। পুনরায় সংযোগের চেষ্টা করা হচ্ছে...
web-agent-tool_call_prefix = [টুল কল]
web-agent-tool_result_prefix = [টুল ফলাফল]
web-agent-error_prefix = [ত্রুটি]
web-agent-unknown_error = অজানা ত্রুটি
web-agent-send_error = বার্তা পাঠাতে ব্যর্থ। অনুগ্রহ করে আবার চেষ্টা করুন।
web-agent-copy_message = বার্তা কপি করুন
web-agent-connected_status = সংযুক্ত
web-agent-disconnected_status = সংযোগ বিচ্ছিন্ন

# Slash commands
web-agent-cmd_unknown = { "অজানা কমান্ড: {cmd}। উপলব্ধ কমান্ড দেখতে /help টাইপ করুন।" }
web-agent-cmd_help_header = উপলব্ধ কমান্ড:
web-agent-cmd_help_help = এই কমান্ড তালিকা দেখান
web-agent-cmd_help_clear = কথোপকথন পরিষ্কার করুন
web-agent-cmd_help_model = সক্রিয় মডেল দেখান বা পরিবর্তন করুন
web-agent-cmd_cleared = কথোপকথন পরিষ্কার করা হয়েছে।
web-agent-cmd_model_current = { "বর্তমান মডেল: {model}" }
web-agent-cmd_model_none = বর্তমানে কোনো মডেল নির্বাচিত নেই।
web-agent-cmd_model_available = { "উপলব্ধ মডেল: {models}" }
web-agent-cmd_model_unknown = { "অজানা মডেল: {model}। উপলব্ধ মডেল: {models}" }
web-agent-cmd_model_switching = { "মডেলে স্যুইচ করা হচ্ছে: {model}…" }
web-agent-cmd_model_busy = একটি মডেল পরিবর্তন ইতিমধ্যে চলছে। অনুগ্রহ করে শেষ হওয়ার জন্য অপেক্ষা করুন।
web-agent-cmd_model_failed = { "মডেলে স্যুইচ ব্যর্থ: {model}।" }
web-agent-cmd_help_escape = টিপ: / দিয়ে শুরু হওয়া বার্তা পাঠাতে, পরিবর্তে // টাইপ করুন (যেমন //foo পাঠাবে /foo)।
web-agent-cmd_hint_title = কমান্ড

# Tools
web-tools-title = উপলব্ধ টুলস
web-tools-name = নাম
web-tools-search = টুলস খুঁজুন...
web-tools-empty = কোনো টুল উপলব্ধ নেই।
web-tools-agent_tools = এজেন্ট টুলস
web-tools-cli_tools = CLI টুলস
web-tools-parameter_schema = প্যারামিটার স্কিমা
web-tools-path = পাথ
web-tools-version = সংস্করণ
web-tools-category = বিভাগ
web-tools-load_error = টুলস লোড করতে ব্যর্থ

# Cron
web-cron-scheduled_tasks = নির্ধারিত কাজ
web-cron-add_job = কাজ যোগ করুন
web-cron-add_modal_title = Cron কাজ যোগ করুন
web-cron-delete = মুছুন
web-cron-name = নাম
web-cron-name_optional = নাম (ঐচ্ছিক)
web-cron-command = কমান্ড
web-cron-command_required = কমান্ড
web-cron-schedule_required = সময়সূচি
web-cron-next_run = পরবর্তী রান
web-cron-last_status = শেষ স্থিতি
web-cron-enabled = সক্রিয়
web-cron-enabled_status = সক্রিয়
web-cron-disabled_status = নিষ্ক্রিয়
web-cron-empty = কোনো নির্ধারিত কাজ নেই।
web-cron-confirm_delete = আপনি কি এই কাজটি মুছে ফেলতে চান?
web-cron-load_error = Cron কাজ লোড করতে ব্যর্থ
web-cron-validation_error = সময়সূচি এবং কমান্ড আবশ্যক।
web-cron-add_error = কাজ যোগ করতে ব্যর্থ
web-cron-delete_error = কাজ মুছতে ব্যর্থ
web-cron-cancel = বাতিল
web-cron-adding = যোগ হচ্ছে...
web-cron-id = ID
web-cron-actions = কার্যক্রম
web-cron-loading_run_history = রান ইতিহাস লোড হচ্ছে...
web-cron-load_run_history_error = রান ইতিহাস লোড করতে ব্যর্থ
web-cron-no_runs = এখনো কোনো রান রেকর্ড হয়নি।
web-cron-recent_runs = সাম্প্রতিক রান
web-cron-yes = হ্যাঁ
web-cron-no = না
web-cron-edit = সম্পাদনা
web-cron-edit_modal_title = Cron কাজ সম্পাদনা করুন
web-cron-edit_error = কাজ আপডেট করতে ব্যর্থ
web-cron-saving = সংরক্ষণ হচ্ছে...
web-cron-save = সংরক্ষণ
web-cron-job_type = কাজের ধরন
web-cron-job_type_shell = Shell
web-cron-job_type_agent = এজেন্ট
web-cron-prompt_required = প্রম্পট
web-cron-prompt_placeholder = যেমন: সর্বশেষ সিস্টেম লগগুলি সংক্ষেপ করুন
web-cron-prompt_required_error = এজেন্ট কাজের জন্য প্রম্পট প্রয়োজন।
web-cron-command_required_error = Shell কাজের জন্য কমান্ড প্রয়োজন।
web-cron-model_optional = মডেল (ঐচ্ছিক)
web-cron-model_placeholder = যেমন: gpt-4o (খালি রাখলে ডিফল্ট ব্যবহৃত হবে)
web-cron-session_target = সেশন লক্ষ্য
web-cron-session_isolated = বিচ্ছিন্ন
web-cron-session_main = প্রধান
web-cron-allowed_tools_optional = অনুমোদিত সরঞ্জাম (ঐচ্ছিক)
web-cron-uses_memory = মেমোরি ব্যবহার
web-cron-uses_memory_help = এই ক্রন জবের জন্য মেমোরি অ্যাক্সেস সক্রিয় করুন (ডিফল্ট: সক্রিয়)
web-cron-trigger = এখন চালান
web-cron-trigger_error = কাজ ট্রিগার করতে ব্যর্থ
web-cron-dismiss = বন্ধ করুন

# Integrations
web-integrations-title = ইন্টিগ্রেশন
web-integrations-empty = কোনো ইন্টিগ্রেশন পাওয়া যায়নি।
web-integrations-load_error = ইন্টিগ্রেশন লোড করতে ব্যর্থ
web-integrations-status_active = সক্রিয়
web-integrations-status_available = উপলব্ধ

# Config

# Logs
web-logs-title = লাইভ লগ
web-logs-pause = বিরতি
web-logs-resume = পুনরায় শুরু
web-logs-events = ইভেন্ট

# Doctor
web-doctor-diagnostics_title = ডায়াগনস্টিকস
web-doctor-run_diagnostics = ডায়াগনস্টিকস চালান
web-doctor-running_btn = চলছে...
web-doctor-running_desc = ডায়াগনস্টিকস চলছে...
web-doctor-running_hint = এটি কয়েক সেকেন্ড সময় নিতে পারে।
web-doctor-issues_found = সমস্যা পাওয়া গেছে
web-doctor-warnings_summary = সতর্কতা
web-doctor-all_clear = সব ঠিক আছে
web-doctor-system_diagnostics = সিস্টেম ডায়াগনস্টিকস
web-doctor-empty_hint = আপনার ZeroClaw ইনস্টলেশন পরীক্ষা করতে "ডায়াগনস্টিকস চালান" ক্লিক করুন।

# Auth / Pairing
web-auth-logout = লগআউট

# Dashboard sign-in
web-auth-signin-with = { "{provider} দিয়ে সাইন ইন করুন" }
web-auth-signin-redirecting = পুনঃনির্দেশ করা হচ্ছে…
web-auth-signin-or_pair = অথবা এই ব্রাউজারটি পেয়ার করুন
web-auth-signin-signed_out_note = { "আপনি ZeroClaw থেকে সাইন আউট হয়েছেন। আপনি হয়তো এখনও {provider}-এ সাইন ইন করা আছেন।" }
web-auth-signin-session_ended = আপনার সেশন শেষ হয়েছে। চালিয়ে যেতে আবার সাইন ইন করুন।
web-auth-signin-pairing_status_host = গেটওয়ে হোস্টের পেয়ারিং কোডটি লিখুন
web-auth-signin-pairing_status_checking = পেয়ারিংয়ের অবস্থা যাচাই করা হচ্ছে…
web-auth-signin-pairing_status_ready = আপনার পেয়ারিং কোড — সংযোগ করতে পেয়ার ক্লিক করুন
web-auth-signin-pairing_recovery = { "এই ব্রাউজারটি পেয়ার করার আগে, গেটওয়ে চালানো মেশিনে একটি কোড তৈরি করুন। চালান: {command}" }
web-auth-sign_out = সাইন আউট
web-auth-sign_out_failed = সাইন আউট করা যায়নি। আপনার সংযোগ পরীক্ষা করে আবার চেষ্টা করুন।
web-auth-account-menu = অ্যাকাউন্ট
web-auth-account-signed_in_with = { "{provider} দিয়ে সাইন ইন করা হয়েছে" }
web-auth-account-admin = অ্যাডমিনিস্ট্রেটর
web-auth-account-sign_out_note = { "শুধু ZeroClaw থেকে সাইন আউট করে, {provider} থেকে নয়।" }
web-auth-reauth-expiring = আপনার সাইন-ইনের মেয়াদ ২ মিনিটের কম সময়ের মধ্যে শেষ হবে।
web-auth-reauth-sign_in_again = আবার সাইন ইন করুন
web-auth-reauth-title = আপনার সাইন-ইনের মেয়াদ শেষ হয়েছে
web-auth-reauth-body = { "চালিয়ে যেতে {provider} দিয়ে আবার সাইন ইন করুন। এই পেজ এবং আপনি যা লিখছিলেন তা যেমন আছে তেমনই থাকবে।" }
web-auth-reauth-waiting = যে উইন্ডোটি খুলেছে সেখানে সাইন ইন সম্পূর্ণ করুন।
web-auth-reauth-check_again = আবার পরীক্ষা করুন
web-auth-reauth-popup_blocked = আপনার ব্রাউজার সাইন-ইন উইন্ডোটি ব্লক করেছে। এই সাইটের জন্য পপ-আপ অনুমতি দিয়ে আবার চেষ্টা করুন, অথবা এই ট্যাবেই চালিয়ে যান (এই পেজের অসংরক্ষিত পরিবর্তন হারিয়ে যেতে পারে)।
web-auth-reauth-continue_here = এই ট্যাবে চালিয়ে যান
web-auth-not_available = আপনার অ্যাকাউন্টের জন্য উপলব্ধ নয়
web-auth-not_available_body = আপনার অ্যাকাউন্টের এই পেজে অ্যাক্সেস নেই। প্রয়োজন হলে একজন অ্যাডমিনিস্ট্রেটরকে জিজ্ঞাসা করুন।
web-auth-not_available_pairing = এই পেজের জন্য একটি পেয়ার করা ব্রাউজার প্রয়োজন। কোনো প্রোভাইডার দিয়ে সাইন ইন করলে এটি উপলব্ধ নয়।
web-agents_list-available_description = যে এজেন্টদের সাথে আপনি চ্যাট করতে পারেন।
web-agents_list-available_empty = আপনার অ্যাকাউন্টের জন্য কোনো এজেন্ট উপলব্ধ নেই।
web-agent-availability_load_failed = আপনার অ্যাকাউন্ট এই এজেন্ট ব্যবহার করতে পারে কি না তা যাচাই করা যায়নি।
web-agent-conversation_limit = আপনার সব কথোপকথন অন্য ট্যাব বা প্যানে খোলা আছে। একটি বন্ধ করে আবার চেষ্টা করুন।
web-agent-conversation_ended = এই কথোপকথন শেষ হয়েছে। এর বার্তাগুলো এখানে থাকবে; নতুন কথোপকথন শুরু করতে একটি বার্তা পাঠান।
web-agent-conversation_ends_with_page = এই পেজ ছেড়ে গেলে, রিলোড করলে বা সাইন আউট করলে এই কথোপকথন শেষ হয়ে যায়।
web-agent-ready_status = প্রস্তুত
web-agent-conversation_started_over = এই কথোপকথনটি নতুন করে শুরু হয়েছে। এজেন্টের কাছে আগের বার্তাগুলো আর নেই।

# Common
web-common-loading = লোড হচ্ছে...
web-common-retry = পুনরায় চেষ্টা
web-common-cancel = বাতিল
web-common-confirm = নিশ্চিত করুন
web-common-save = সংরক্ষণ
web-common-delete = মুছুন
web-common-edit = সম্পাদনা
web-common-close = বন্ধ
web-common-refresh = রিফ্রেশ
web-common-back = পিছনে
web-common-name = নাম
web-common-status = স্থিতি

# Dashboard
web-dashboard-since_last_restart = শেষ রিস্টার্টের পর থেকে
web-dashboard-cost_overview = খরচের সংক্ষিপ্ত বিবরণ
web-dashboard-filter_active = সক্রিয়
web-dashboard-filter_all = সমস্ত
web-dashboard-no_active_channels = কোনো সক্রিয় চ্যানেল নেই
web-dashboard-component_health = উপাদানের স্বাস্থ্য
web-dashboard-load_error = ড্যাশবোর্ড লোড করতে ব্যর্থ
web-dashboard-session_label = সেশন
web-dashboard-daily_label = দৈনিক
web-dashboard-monthly_label = মাসিক
web-dashboard-total_tokens_label = মোট Token
web-dashboard-requests_label = অনুরোধ
web-dashboard-no_channels = কোনো চ্যানেল কনফিগার করা হয়নি
web-dashboard-active = সক্রিয়
web-dashboard-inactive = নিষ্ক্রিয়
web-dashboard-no_components = কোনো উপাদান রিপোর্ট করছে না
web-dashboard-restarts = পুনরায় চালু
web-dashboard-tab_overview = সংক্ষিপ্ত বিবরণ
web-dashboard-tab_sessions = সেশন
web-dashboard-tab_channels = চ্যানেল
web-dashboard-sessions_title = সক্রিয় সেশন
web-dashboard-no_sessions = কোনো সক্রিয় সেশন নেই
web-dashboard-no_channels_detail = কোনো চ্যানেল বিবরণ উপলব্ধ নেই
web-dashboard-loading_sessions = সেশন লোড হচ্ছে...
web-dashboard-loading_channels = চ্যানেল লোড হচ্ছে...
web-dashboard-load_sessions_error = সেশন লোড করতে ব্যর্থ
web-dashboard-load_channels_error = চ্যানেল লোড করতে ব্যর্থ

# Settings
web-settings-title = সেটিংস
web-settings-tab-appearance = চেহারা
web-settings-tab-typography = টাইপোগ্রাফি
web-settings-appearance = চেহারা
web-settings-typography = টাইপোগ্রাফি
web-settings-fontUi = UI ফন্ট
web-settings-fontMono = কোড ফন্ট
web-settings-fontSize = UI ফন্ট সাইজ
web-settings-fontMonoSize = কোড ফন্ট সাইজ
web-settings-preview = প্রিভিউ
web-settings-previewText = দ্রুত বাদামি শিয়াল অলস কুকুরের উপর দিয়ে লাফ দেয়।
web-settings-language = ভাষা

# Theme
web-theme-mode = থিম মোড
web-theme-accent = অ্যাকসেন্ট রঙ
web-theme-system = সিস্টেম
web-theme-dark = ডার্ক
web-theme-light = লাইট
web-theme-oled = OLED কালো
