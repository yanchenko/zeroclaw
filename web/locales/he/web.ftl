### Dashboard translations. English provides the fallback for missing entries.

web-voice-sample_text = שלום. זוהי דוגמה לקול שנבחר.
web-sidebar-update_available = עדכון זמין
web-upgrade-title = שדרוג
web-upgrade-current = נוכחית
web-upgrade-latest = האחרונה
web-upgrade-up_to_date = אתה בגרסה האחרונה.
web-upgrade-notes = הערות גרסה
web-upgrade-check_failed = בדיקת העדכונים נכשלה
web-upgrade-open_release = הצג גרסה
web-upgrade-close = סגור
web-upgrade-checking = בודק עדכונים…
web-upgrade-do_upgrade = שדרג עכשיו
web-upgrade-confirm = אשר שדרוג
web-upgrade-cancel = ביטול
web-upgrade-confirm_body = פעולה זו מורידה ומחליפה את הקובץ הבינארי הרץ. הגרסה הקודמת מגובה. יהיה עליך להפעיל מחדש את השירות כדי להחיל אותה (או להפעיל הפעלה מחדש אוטומטית תחת מפקח).
web-upgrade-auto_restart = הפעל מחדש אוטומטית לאחר השדרוג
web-upgrade-self_respawn_note = אין כאן מפקח — הדמון מפעיל את עצמו מחדש. אם הגרסה החדשה לא עולה, השירות יישאר כבוי (שחזר מגיבוי ה-.bak).
web-upgrade-manual_note = לאחר השדרוג, הפעל מחדש את השירות כדי להחיל:
web-upgrade-upgrading = משדרג…
web-upgrade-restarting = מפעיל מחדש את השירות…
web-upgrade-log = יומן
web-upgrade-done = השדרוג הושלם
web-upgrade-now_running = פועל כעת
web-upgrade-restart_to_apply = הפעל מחדש כדי להחיל:
web-upgrade-failed = השדרוג נכשל
web-upgrade-disabled = שדרוג עצמי מושבת בשער זה (הגדר gateway.allow_self_upgrade).
web-upgrade-checks_disabled = בדיקות עדכון אוטומטיות מושבתות (הגדר gateway.check_updates).
web-upgrade-recheck = בדוק שוב
web-upgrade-restart_waiting = ממתין שתהליך החדש יחזור לפעולה
web-upgrade-restart_elapsed = חלפו
web-upgrade-reloading = טוען מחדש את לוח הבקרה…
web-upgrade-phase-preflight = בדיקה מקדימה
web-upgrade-phase-download = הורדה
web-upgrade-phase-backup = גיבוי
web-upgrade-phase-verify = אימות
web-upgrade-phase-swap = החלפה
web-upgrade-phase-cleanup = ניקוי

# Navigation
web-nav-dashboard = לוח בקרה
web-nav-agent = סוכן
web-nav-agents = סוכן
web-nav-tools = כלים
web-nav-cron = משימות מתוזמנות
web-nav-integrations = אינטגרציות
web-nav-skills = כישורים
web-nav-memory = זיכרון
web-nav-config = Config
web-nav-logs = יומנים
web-nav-doctor = אבחון
web-nav-canvas = Canvas
web-nav-acp = ACP

# Dashboard
web-dashboard-uptime = זמן פעילות
web-dashboard-gateway_port = פורט שער
web-dashboard-channels = ערוצים
web-dashboard-health = תקינות

# Agent / Chat
web-agent-send = שלח
web-agent-start_conversation = שלח הודעה כדי להתחיל את השיחה
web-agent-type_message = הקלד הודעה...
web-agent-connecting = מתחבר...
web-agent-connection_error = שגיאת חיבור. מנסה להתחבר מחדש...
web-agent-tool_call_prefix = [קריאת כלי]
web-agent-tool_result_prefix = [תוצאת כלי]
web-agent-error_prefix = [שגיאה]
web-agent-unknown_error = שגיאה לא ידועה
web-agent-send_error = שליחת ההודעה נכשלה. אנא נסה שוב.
web-agent-copy_message = העתק הודעה
web-agent-connected_status = מחובר
web-agent-disconnected_status = מנותק

# Slash commands
web-agent-cmd_unknown = { "פקודה לא ידועה: {cmd}. הקלד /help כדי לראות פקודות זמינות." }
web-agent-cmd_help_header = פקודות זמינות:
web-agent-cmd_help_help = הצג רשימת פקודות זו
web-agent-cmd_help_clear = נקה את השיחה
web-agent-cmd_help_model = הצג או החלף את המודל הפעיל
web-agent-cmd_cleared = השיחה נוקתה.
web-agent-cmd_model_current = { "מודל נוכחי: {model}" }
web-agent-cmd_model_none = אין מודל שנבחר כעת.
web-agent-cmd_model_available = { "מודלים זמינים: {models}" }
web-agent-cmd_model_unknown = { "מודל לא ידוע: {model}. מודלים זמינים: {models}" }
web-agent-cmd_model_switching = { "מחליף למודל: {model}…" }
web-agent-cmd_model_busy = החלפת מודל כבר מתבצעת. אנא המתן לסיומה.
web-agent-cmd_model_failed = { "ההחלפה למודל נכשלה: {model}." }
web-agent-cmd_help_escape = טיפ: כדי לשלוח הודעה שמתחילה ב-/, הקלידו // במקום זאת (למשל //foo ישלח /foo).
web-agent-cmd_hint_title = פקודות

# Tools
web-tools-title = כלים זמינים
web-tools-name = שם
web-tools-search = חפש כלים...
web-tools-empty = אין כלים זמינים.
web-tools-agent_tools = כלי סוכן
web-tools-cli_tools = כלי CLI
web-tools-parameter_schema = סכמת פרמטרים
web-tools-path = נתיב
web-tools-version = גרסה
web-tools-category = קטגוריה
web-tools-load_error = טעינת הכלים נכשלה

# Cron
web-cron-scheduled_tasks = משימות מתוזמנות
web-cron-add_job = הוסף משימה
web-cron-add_modal_title = הוסף משימת Cron
web-cron-delete = מחק
web-cron-name = שם
web-cron-name_optional = שם (אופציונלי)
web-cron-command = פקודה
web-cron-command_required = פקודה
web-cron-schedule_required = תזמון
web-cron-next_run = ריצה הבאה
web-cron-last_status = סטטוס אחרון
web-cron-enabled = מופעל
web-cron-enabled_status = מופעל
web-cron-disabled_status = מושבת
web-cron-empty = אין משימות מתוזמנות.
web-cron-confirm_delete = האם אתה בטוח שברצונך למחוק משימה זו?
web-cron-load_error = טעינת משימות Cron נכשלה
web-cron-validation_error = תזמון ופקודה הם שדות חובה.
web-cron-add_error = הוספת המשימה נכשלה
web-cron-delete_error = מחיקת המשימה נכשלה
web-cron-cancel = ביטול
web-cron-adding = מוסיף...
web-cron-id = ID
web-cron-actions = פעולות
web-cron-loading_run_history = טוען היסטוריית ריצות...
web-cron-load_run_history_error = טעינת היסטוריית הריצות נכשלה
web-cron-no_runs = אין ריצות מתועדות עדיין.
web-cron-recent_runs = ריצות אחרונות
web-cron-yes = כן
web-cron-no = לא
web-cron-edit = ערוך
web-cron-edit_modal_title = ערוך משימת Cron
web-cron-edit_error = עדכון המשימה נכשל
web-cron-saving = שומר...
web-cron-save = שמור
web-cron-job_type = סוג משימה
web-cron-job_type_shell = Shell
web-cron-job_type_agent = סוכן
web-cron-prompt_required = הנחיה
web-cron-prompt_placeholder = לדוגמה: סכם את יומני המערכת האחרונים
web-cron-prompt_required_error = הנחיה נדרשת למשימות סוכן.
web-cron-command_required_error = פקודה נדרשת למשימות shell.
web-cron-model_optional = מודל (אופציונלי)
web-cron-model_placeholder = לדוגמה: gpt-4o (משתמש בברירת מחדל אם ריק)
web-cron-session_target = יעד הפגישה
web-cron-session_isolated = מבודד
web-cron-session_main = ראשי
web-cron-allowed_tools_optional = כלים מותרים (אופציונלי)
web-cron-uses_memory = השתמש בזיכרון
web-cron-uses_memory_help = הפעל גישה לזיכרון עבור משימה זו (ברירת מחדל: מופעל)
web-cron-trigger = הפעל עכשיו
web-cron-trigger_error = הפעלת המשימה נכשלה
web-cron-dismiss = סגור

# Integrations
web-integrations-title = אינטגרציות
web-integrations-empty = לא נמצאו אינטגרציות.
web-integrations-load_error = טעינת האינטגרציות נכשלה
web-integrations-status_active = פעיל
web-integrations-status_available = זמין

# Config

# Logs
web-logs-title = יומנים חיים
web-logs-pause = השהה
web-logs-resume = המשך
web-logs-events = אירועים

# Doctor
web-doctor-diagnostics_title = אבחון
web-doctor-run_diagnostics = הפעל אבחון
web-doctor-running_btn = מריץ...
web-doctor-running_desc = מריץ אבחון...
web-doctor-running_hint = פעולה זו עשויה להימשך מספר שניות.
web-doctor-issues_found = בעיות שנמצאו
web-doctor-warnings_summary = אזהרות
web-doctor-all_clear = הכל תקין
web-doctor-system_diagnostics = אבחון מערכת
web-doctor-empty_hint = לחץ על "הפעל אבחון" כדי לבדוק את התקנת ZeroClaw שלך.

# Auth / Pairing
web-auth-logout = התנתק

# Dashboard sign-in
web-auth-signin-with = { "התחברות באמצעות {provider}" }
web-auth-signin-redirecting = מפנה…
web-auth-signin-or_pair = או צמד את הדפדפן הזה
web-auth-signin-signed_out_note = { "התנתקת מ-ZeroClaw. ייתכן שאתה עדיין מחובר ב-{provider}." }
web-auth-signin-session_ended = ההפעלה שלך הסתיימה. התחבר שוב כדי להמשיך.
web-auth-signin-pairing_status_host = הזינו את קוד הצימוד ממארח השער
web-auth-signin-pairing_status_checking = בודק את מצב הצימוד…
web-auth-signin-pairing_status_ready = קוד הצימוד שלך — לחץ על צמד כדי להתחבר
web-auth-signin-pairing_recovery = { "לפני שהדפדפן הזה יכול להתצמד, צרו קוד במחשב שבו פועל השער. הריצו: {command}" }
web-auth-sign_out = התנתקות
web-auth-sign_out_failed = לא ניתן להתנתק. בדוק את החיבור ונסה שוב.
web-auth-account-menu = חשבון
web-auth-account-signed_in_with = { "מחובר באמצעות {provider}" }
web-auth-account-admin = מנהל מערכת
web-auth-account-sign_out_note = { "מנתק אותך מ-ZeroClaw בלבד, לא מ-{provider}." }
web-auth-reauth-expiring = ההתחברות שלך תפוג בעוד פחות מ-2 דקות.
web-auth-reauth-sign_in_again = התחבר שוב
web-auth-reauth-title = ההתחברות שלך פגה
web-auth-reauth-body = { "התחבר שוב באמצעות {provider} כדי להמשיך. הדף הזה וכל מה שהקלדת יישארו כפי שהם." }
web-auth-reauth-waiting = השלם את ההתחברות בחלון שנפתח.
web-auth-reauth-check_again = בדוק שוב
web-auth-reauth-popup_blocked = הדפדפן חסם את חלון ההתחברות. אפשר חלונות קופצים לאתר הזה ונסה שוב, או המשך בכרטיסייה הזו (שינויים שלא נשמרו בדף הזה עלולים ללכת לאיבוד).
web-auth-reauth-continue_here = המשך בכרטיסייה הזו
web-auth-not_available = לא זמין עבור החשבון שלך
web-auth-not_available_body = לחשבון שלך אין גישה לדף הזה. פנה למנהל מערכת אם אתה צריך אותו.
web-auth-not_available_pairing = דף זה דורש דפדפן מצומד. הוא אינו זמין כשמתחברים באמצעות ספק זהות.
web-agents_list-available_description = סוכנים שאפשר לשוחח איתם.
web-agents_list-available_empty = אין סוכנים זמינים עבור החשבון שלך.
web-agent-availability_load_failed = לא ניתן היה לבדוק אם החשבון שלך יכול להשתמש בסוכן הזה.
web-agent-conversation_limit = כל השיחות שלך פתוחות בכרטיסיות או בחלוניות אחרות. סגור אחת ונסה שוב.
web-agent-conversation_ended = השיחה הזו הסתיימה. ההודעות שלה נשארות כאן; שלח הודעה כדי להתחיל שיחה חדשה.
web-agent-conversation_ends_with_page = השיחה הזו מסתיימת כשעוזבים את הדף, טוענים אותו מחדש או מתנתקים.
web-agent-ready_status = מוכן
web-agent-conversation_started_over = השיחה הזו התחילה מחדש. לסוכן כבר אין את ההודעות הקודמות.

# Common
web-common-loading = טוען...
web-common-retry = נסה שוב
web-common-cancel = ביטול
web-common-confirm = אשר
web-common-save = שמור
web-common-delete = מחק
web-common-edit = ערוך
web-common-close = סגור
web-common-refresh = רענן
web-common-back = חזרה
web-common-name = שם
web-common-status = סטטוס

# Dashboard
web-dashboard-since_last_restart = מאז ההפעלה מחדש האחרונה
web-dashboard-cost_overview = סקירת עלויות
web-dashboard-filter_active = פעילים
web-dashboard-filter_all = הכל
web-dashboard-no_active_channels = אין ערוצים פעילים
web-dashboard-component_health = תקינות רכיבים
web-dashboard-load_error = טעינת לוח הבקרה נכשלה
web-dashboard-session_label = סשן
web-dashboard-daily_label = יומי
web-dashboard-monthly_label = חודשי
web-dashboard-total_tokens_label = סך הטוקנים
web-dashboard-requests_label = בקשות
web-dashboard-no_channels = לא הוגדרו ערוצים
web-dashboard-active = פעיל
web-dashboard-inactive = לא פעיל
web-dashboard-no_components = אין רכיבים מדווחים
web-dashboard-restarts = הפעלות מחדש
web-dashboard-tab_overview = סקירה כללית
web-dashboard-tab_sessions = סשנים
web-dashboard-tab_channels = ערוצים
web-dashboard-sessions_title = סשנים פעילים
web-dashboard-no_sessions = אין סשנים פעילים
web-dashboard-no_channels_detail = אין פרטי ערוצים זמינים
web-dashboard-loading_sessions = טוען סשנים...
web-dashboard-loading_channels = טוען ערוצים...
web-dashboard-load_sessions_error = טעינת הסשנים נכשלה
web-dashboard-load_channels_error = טעינת הערוצים נכשלה

# Settings
web-settings-title = הגדרות
web-settings-tab-appearance = מראה
web-settings-tab-typography = טיפוגרפיה
web-settings-appearance = מראה
web-settings-typography = טיפוגרפיה
web-settings-fontUi = גופן ממשק
web-settings-fontMono = גופן קוד
web-settings-fontSize = גודל גופן ממשק
web-settings-fontMonoSize = גודל גופן קוד
web-settings-preview = תצוגה מקדימה
web-settings-previewText = דג סקרן שט לו בים זך אך לפתע פגש חבורה נחמדה.
web-settings-language = שפה

# Theme
web-theme-mode = מצב ערכת נושא
web-theme-accent = צבע הדגשה
web-theme-system = מערכת
web-theme-dark = כהה
web-theme-light = בהיר
web-theme-oled = שחור OLED
