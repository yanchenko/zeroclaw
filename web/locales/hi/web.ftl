### Dashboard translations. English provides the fallback for missing entries.

web-voice-sample_text = नमस्ते। यह चुनी गई आवाज़ का एक नमूना है।
web-sidebar-update_available = अपडेट उपलब्ध
web-upgrade-title = अपग्रेड
web-upgrade-current = वर्तमान
web-upgrade-latest = नवीनतम
web-upgrade-up_to_date = आप नवीनतम संस्करण पर हैं।
web-upgrade-notes = रिलीज़ नोट्स
web-upgrade-check_failed = अपडेट जाँच विफल
web-upgrade-open_release = रिलीज़ देखें
web-upgrade-close = बंद करें
web-upgrade-checking = अपडेट जाँच रहे हैं…
web-upgrade-do_upgrade = अभी अपग्रेड करें
web-upgrade-confirm = अपग्रेड की पुष्टि करें
web-upgrade-cancel = रद्द करें
web-upgrade-confirm_body = यह चल रही बाइनरी को डाउनलोड कर बदल देगा। पिछला संस्करण बैकअप किया जाता है। लागू करने के लिए सेवा पुनः आरंभ करनी होगी (या सुपरवाइज़र के अंतर्गत स्वतः पुनः आरंभ सक्षम करें)।
web-upgrade-auto_restart = अपग्रेड के बाद स्वतः पुनः आरंभ करें
web-upgrade-self_respawn_note = यहाँ कोई सुपरवाइज़र नहीं है — डेमॉन स्वयं पुनः आरंभ होता है। यदि नया संस्करण आरंभ न हो, तो सेवा बंद रहेगी (.bak बैकअप से पुनर्प्राप्त करें)।
web-upgrade-manual_note = अपग्रेड के बाद लागू करने के लिए सेवा पुनः आरंभ करें:
web-upgrade-upgrading = अपग्रेड हो रहा है…
web-upgrade-restarting = सेवा पुनः आरंभ हो रही है…
web-upgrade-log = लॉग
web-upgrade-done = अपग्रेड पूर्ण
web-upgrade-now_running = अभी चल रहा है
web-upgrade-restart_to_apply = लागू करने के लिए पुनः आरंभ करें:
web-upgrade-failed = अपग्रेड विफल
web-upgrade-disabled = इस गेटवे पर स्व-अपग्रेड अक्षम है (gateway.allow_self_upgrade सेट करें)।
web-upgrade-checks_disabled = स्वचालित अपडेट जांच अक्षम है (gateway.check_updates सेट करें)।
web-upgrade-recheck = फिर से जाँचें
web-upgrade-restart_waiting = नई प्रक्रिया के पुनः ऑनलाइन होने की प्रतीक्षा
web-upgrade-restart_elapsed = बीता समय
web-upgrade-reloading = डैशबोर्ड पुनः लोड हो रहा है…
web-upgrade-phase-preflight = प्रीफ़्लाइट
web-upgrade-phase-download = डाउनलोड
web-upgrade-phase-backup = बैकअप
web-upgrade-phase-verify = सत्यापन
web-upgrade-phase-swap = अदला-बदली
web-upgrade-phase-cleanup = सफाई

# Navigation
web-nav-dashboard = डैशबोर्ड
web-nav-agent = एजेंट
web-nav-agents = एजेंट
web-nav-tools = उपकरण
web-nav-cron = शेड्यूल्ड कार्य
web-nav-integrations = इंटीग्रेशन
web-nav-skills = कौशल
web-nav-memory = मेमोरी
web-nav-config = Config
web-nav-logs = लॉग
web-nav-doctor = डॉक्टर
web-nav-canvas = Canvas
web-nav-acp = ACP

# Dashboard
web-dashboard-uptime = अपटाइम
web-dashboard-gateway_port = गेटवे पोर्ट
web-dashboard-channels = चैनल
web-dashboard-health = स्वास्थ्य

# Agent / Chat
web-agent-send = भेजें
web-agent-start_conversation = बातचीत शुरू करने के लिए संदेश भेजें
web-agent-type_message = संदेश लिखें...
web-agent-connecting = कनेक्ट हो रहा है...
web-agent-connection_error = कनेक्शन त्रुटि। पुनः कनेक्ट करने का प्रयास...
web-agent-tool_call_prefix = [टूल कॉल]
web-agent-tool_result_prefix = [टूल परिणाम]
web-agent-error_prefix = [त्रुटि]
web-agent-unknown_error = अज्ञात त्रुटि
web-agent-send_error = संदेश भेजने में विफल। कृपया पुनः प्रयास करें।
web-agent-copy_message = संदेश कॉपी करें
web-agent-connected_status = कनेक्टेड
web-agent-disconnected_status = डिस्कनेक्टेड

# Slash commands
web-agent-cmd_unknown = { "अज्ञात कमांड: {cmd}. उपलब्ध कमांड देखने के लिए /help टाइप करें।" }
web-agent-cmd_help_header = उपलब्ध कमांड:
web-agent-cmd_help_help = यह कमांड सूची दिखाएं
web-agent-cmd_help_clear = बातचीत साफ़ करें
web-agent-cmd_help_model = सक्रिय मॉडल दिखाएं या बदलें
web-agent-cmd_cleared = बातचीत साफ़ कर दी गई।
web-agent-cmd_model_current = { "वर्तमान मॉडल: {model}" }
web-agent-cmd_model_none = वर्तमान में कोई मॉडल चयनित नहीं है।
web-agent-cmd_model_available = { "उपलब्ध मॉडल: {models}" }
web-agent-cmd_model_unknown = { "अज्ञात मॉडल: {model}. उपलब्ध मॉडल: {models}" }
web-agent-cmd_model_switching = { "मॉडल पर स्विच कर रहा है: {model}…" }
web-agent-cmd_model_busy = एक मॉडल स्विच पहले से ही चल रहा है। कृपया इसके समाप्त होने की प्रतीक्षा करें।
web-agent-cmd_model_failed = { "मॉडल पर स्विच विफल: {model}।" }
web-agent-cmd_help_escape = सुझाव: / से शुरू होने वाला संदेश भेजने के लिए, इसके बजाय // टाइप करें (जैसे //foo भेजने पर /foo जाएगा)।
web-agent-cmd_hint_title = कमांड

# Tools
web-tools-title = उपलब्ध उपकरण
web-tools-name = नाम
web-tools-search = उपकरण खोजें...
web-tools-empty = कोई उपकरण उपलब्ध नहीं।
web-tools-agent_tools = एजेंट उपकरण
web-tools-cli_tools = CLI उपकरण
web-tools-parameter_schema = पैरामीटर स्कीमा
web-tools-path = पथ
web-tools-version = संस्करण
web-tools-category = श्रेणी
web-tools-load_error = उपकरण लोड करने में विफल

# Cron
web-cron-scheduled_tasks = शेड्यूल्ड कार्य
web-cron-add_job = कार्य जोड़ें
web-cron-add_modal_title = Cron कार्य जोड़ें
web-cron-delete = हटाएँ
web-cron-name = नाम
web-cron-name_optional = नाम (वैकल्पिक)
web-cron-command = कमांड
web-cron-command_required = कमांड
web-cron-schedule_required = शेड्यूल
web-cron-next_run = अगला रन
web-cron-last_status = अंतिम स्थिति
web-cron-enabled = सक्षम
web-cron-enabled_status = सक्षम
web-cron-disabled_status = अक्षम
web-cron-empty = कोई शेड्यूल्ड कार्य नहीं।
web-cron-confirm_delete = क्या आप वाकई इस कार्य को हटाना चाहते हैं?
web-cron-load_error = Cron कार्य लोड करने में विफल
web-cron-validation_error = शेड्यूल और कमांड आवश्यक हैं।
web-cron-add_error = कार्य जोड़ने में विफल
web-cron-delete_error = कार्य हटाने में विफल
web-cron-cancel = रद्द करें
web-cron-adding = जोड़ रहा है...
web-cron-id = ID
web-cron-actions = कार्रवाइयाँ
web-cron-loading_run_history = रन इतिहास लोड हो रहा है...
web-cron-load_run_history_error = रन इतिहास लोड करने में विफल
web-cron-no_runs = अभी तक कोई रन रिकॉर्ड नहीं।
web-cron-recent_runs = हाल के रन
web-cron-yes = हाँ
web-cron-no = नहीं
web-cron-edit = संपादित करें
web-cron-edit_modal_title = Cron कार्य संपादित करें
web-cron-edit_error = कार्य अपडेट करने में विफल
web-cron-saving = सहेज रहा है...
web-cron-save = सहेजें
web-cron-job_type = कार्य प्रकार
web-cron-job_type_shell = Shell
web-cron-job_type_agent = एजेंट
web-cron-prompt_required = प्रॉम्प्ट
web-cron-prompt_placeholder = उदा. नवीनतम सिस्टम लॉग का सारांश दें
web-cron-prompt_required_error = एजेंट कार्यों के लिए प्रॉम्प्ट आवश्यक है।
web-cron-command_required_error = Shell कार्यों के लिए कमांड आवश्यक है।
web-cron-model_optional = मॉडल (वैकल्पिक)
web-cron-model_placeholder = उदा. gpt-4o (खाली छोड़ने पर डिफ़ॉल्ट उपयोग होगा)
web-cron-session_target = सत्र लक्ष्य
web-cron-session_isolated = पृथक
web-cron-session_main = मुख्य
web-cron-allowed_tools_optional = अनुमत उपकरण (वैकल्पिक)
web-cron-uses_memory = स्मृति का उपयोग
web-cron-uses_memory_help = इस समय-निर्धारित कार्य के लिए स्मृति एक्सेस सक्रिय करें (डिफ़ॉल्ट: सक्रिय)
web-cron-trigger = अभी चलाएँ
web-cron-trigger_error = कार्य ट्रिगर करने में विफल
web-cron-dismiss = बंद करें

# Integrations
web-integrations-title = इंटीग्रेशन
web-integrations-empty = कोई इंटीग्रेशन नहीं मिला।
web-integrations-load_error = इंटीग्रेशन लोड करने में विफल
web-integrations-status_active = सक्रिय
web-integrations-status_available = उपलब्ध

# Config

# Logs
web-logs-title = लाइव लॉग
web-logs-pause = रोकें
web-logs-resume = जारी रखें
web-logs-events = इवेंट

# Doctor
web-doctor-diagnostics_title = डायग्नोस्टिक्स
web-doctor-run_diagnostics = डायग्नोस्टिक्स चलाएँ
web-doctor-running_btn = चल रहा है...
web-doctor-running_desc = डायग्नोस्टिक्स चल रहा है...
web-doctor-running_hint = इसमें कुछ सेकंड लग सकते हैं।
web-doctor-issues_found = समस्याएँ मिलीं
web-doctor-warnings_summary = चेतावनियाँ
web-doctor-all_clear = सब ठीक है
web-doctor-system_diagnostics = सिस्टम डायग्नोस्टिक्स
web-doctor-empty_hint = अपनी ZeroClaw स्थापना की जाँच करने के लिए "डायग्नोस्टिक्स चलाएँ" पर क्लिक करें।

# Auth / Pairing
web-auth-logout = लॉगआउट

# Dashboard sign-in
web-auth-signin-with = { "{provider} से साइन इन करें" }
web-auth-signin-redirecting = रीडायरेक्ट किया जा रहा है…
web-auth-signin-or_pair = या इस ब्राउज़र को पेयर करें
web-auth-signin-signed_out_note = { "आप ZeroClaw से साइन आउट हो गए हैं। हो सकता है कि आप अभी भी {provider} में साइन इन हों।" }
web-auth-signin-session_ended = आपका सत्र समाप्त हो गया है। जारी रखने के लिए फिर से साइन इन करें।
web-auth-signin-pairing_status_host = गेटवे होस्ट का पेयरिंग कोड दर्ज करें
web-auth-signin-pairing_status_checking = पेयरिंग स्थिति जांची जा रही है…
web-auth-signin-pairing_status_ready = आपका पेयरिंग कोड — कनेक्ट करने के लिए पेयर पर क्लिक करें
web-auth-signin-pairing_recovery = { "इस ब्राउज़र के पेयर होने से पहले, गेटवे चलाने वाली मशीन पर एक कोड जनरेट करें। चलाएँ: {command}" }
web-auth-sign_out = साइन आउट
web-auth-sign_out_failed = साइन आउट नहीं हो सका। अपना कनेक्शन जाँचें और फिर से कोशिश करें।
web-auth-account-menu = खाता
web-auth-account-signed_in_with = { "{provider} से साइन इन किया गया" }
web-auth-account-admin = व्यवस्थापक
web-auth-account-sign_out_note = { "आपको केवल ZeroClaw से साइन आउट करता है, {provider} से नहीं।" }
web-auth-reauth-expiring = आपका साइन-इन 2 मिनट से कम समय में समाप्त हो जाएगा।
web-auth-reauth-sign_in_again = फिर से साइन इन करें
web-auth-reauth-title = आपका साइन-इन समाप्त हो गया है
web-auth-reauth-body = { "जारी रखने के लिए {provider} से फिर से साइन इन करें। यह पेज और आप जो लिख रहे थे, वैसे ही बने रहेंगे।" }
web-auth-reauth-waiting = खुली हुई विंडो में साइन इन पूरा करें।
web-auth-reauth-check_again = फिर से जाँचें
web-auth-reauth-popup_blocked = आपके ब्राउज़र ने साइन-इन विंडो को ब्लॉक कर दिया। इस साइट के लिए पॉप-अप की अनुमति दें और फिर से कोशिश करें, या इसी टैब में जारी रखें (इस पेज पर बिना सहेजे गए बदलाव खो सकते हैं)।
web-auth-reauth-continue_here = इसी टैब में जारी रखें
web-auth-not_available = आपके खाते के लिए उपलब्ध नहीं
web-auth-not_available_body = आपके खाते को इस पेज तक पहुँच नहीं है। ज़रूरत हो तो किसी व्यवस्थापक से पूछें।
web-auth-not_available_pairing = इस पेज के लिए पेयर किया गया ब्राउज़र चाहिए। किसी प्रोवाइडर से साइन इन करने पर यह उपलब्ध नहीं है।
web-agents_list-available_description = वे एजेंट जिनसे आप चैट कर सकते हैं।
web-agents_list-available_empty = आपके खाते के लिए कोई एजेंट उपलब्ध नहीं है।
web-agent-availability_load_failed = यह जाँचा नहीं जा सका कि आपका खाता इस एजेंट का उपयोग कर सकता है या नहीं।
web-agent-conversation_limit = आपकी सभी बातचीत दूसरे टैब या पैन में खुली हैं। एक बंद करें, फिर दोबारा कोशिश करें।
web-agent-conversation_ended = यह बातचीत समाप्त हो गई है। इसके संदेश यहीं रहेंगे; नई बातचीत शुरू करने के लिए एक संदेश भेजें।
web-agent-conversation_ends_with_page = यह पेज छोड़ने, उसे रीलोड करने या साइन आउट करने पर यह बातचीत समाप्त हो जाती है।
web-agent-ready_status = तैयार
web-agent-conversation_started_over = यह बातचीत फिर से शुरू हुई है। एजेंट के पास अब पिछले संदेश नहीं हैं।

# Common
web-common-loading = लोड हो रहा है...
web-common-retry = पुनः प्रयास करें
web-common-cancel = रद्द करें
web-common-confirm = पुष्टि करें
web-common-save = सहेजें
web-common-delete = हटाएँ
web-common-edit = संपादित करें
web-common-close = बंद करें
web-common-refresh = रिफ़्रेश करें
web-common-back = वापस
web-common-name = नाम
web-common-status = स्थिति

# Dashboard
web-dashboard-since_last_restart = अंतिम पुनः आरंभ के बाद से
web-dashboard-cost_overview = लागत अवलोकन
web-dashboard-filter_active = सक्रिय
web-dashboard-filter_all = सभी
web-dashboard-no_active_channels = कोई सक्रिय चैनल नहीं
web-dashboard-component_health = घटक स्वास्थ्य
web-dashboard-load_error = डैशबोर्ड लोड करने में विफल
web-dashboard-session_label = सत्र
web-dashboard-daily_label = दैनिक
web-dashboard-monthly_label = मासिक
web-dashboard-total_tokens_label = कुल टोकन
web-dashboard-requests_label = अनुरोध
web-dashboard-no_channels = कोई चैनल कॉन्फ़िगर नहीं
web-dashboard-active = सक्रिय
web-dashboard-inactive = निष्क्रिय
web-dashboard-no_components = कोई घटक रिपोर्ट नहीं कर रहा
web-dashboard-restarts = पुनः आरंभ
web-dashboard-tab_overview = अवलोकन
web-dashboard-tab_sessions = सत्र
web-dashboard-tab_channels = चैनल
web-dashboard-sessions_title = सक्रिय सत्र
web-dashboard-no_sessions = कोई सक्रिय सत्र नहीं
web-dashboard-no_channels_detail = कोई चैनल विवरण उपलब्ध नहीं
web-dashboard-loading_sessions = सत्र लोड हो रहे हैं...
web-dashboard-loading_channels = चैनल लोड हो रहे हैं...
web-dashboard-load_sessions_error = सत्र लोड करने में विफल
web-dashboard-load_channels_error = चैनल लोड करने में विफल

# Settings
web-settings-title = सेटिंग्स
web-settings-tab-appearance = दिखावट
web-settings-tab-typography = टाइपोग्राफी
web-settings-appearance = दिखावट
web-settings-typography = टाइपोग्राफी
web-settings-fontUi = UI फ़ॉन्ट
web-settings-fontMono = कोड फ़ॉन्ट
web-settings-fontSize = UI फ़ॉन्ट आकार
web-settings-fontMonoSize = कोड फ़ॉन्ट आकार
web-settings-preview = पूर्वावलोकन
web-settings-previewText = तेज़ भूरी लोमड़ी आलसी कुत्ते के ऊपर कूदती है।
web-settings-language = भाषा

# Theme
web-theme-mode = थीम मोड
web-theme-accent = एक्सेंट रंग
web-theme-system = सिस्टम
web-theme-dark = डार्क
web-theme-light = लाइट
web-theme-oled = OLED ब्लैक
