### Dashboard translations. English provides the fallback for missing entries.

web-voice-sample_text = Dobrý den. Toto je ukázka vybraného hlasu.
web-sidebar-update_available = Dostupná aktualizace
web-upgrade-title = Aktualizovat
web-upgrade-current = Aktuální
web-upgrade-latest = Nejnovější
web-upgrade-up_to_date = Máte nejnovější verzi.
web-upgrade-notes = Poznámky k vydání
web-upgrade-check_failed = Nepodařilo se zkontrolovat aktualizace
web-upgrade-open_release = Zobrazit vydání
web-upgrade-close = Zavřít
web-upgrade-checking = Kontrola aktualizací…
web-upgrade-do_upgrade = Aktualizovat nyní
web-upgrade-confirm = Potvrdit aktualizaci
web-upgrade-cancel = Zrušit
web-upgrade-confirm_body = Tímto se stáhne a nahradí běžící binární soubor. Předchozí verze se zálohuje. Pro použití bude nutné restartovat službu (nebo povolit automatický restart pod správcem).
web-upgrade-auto_restart = Po aktualizaci automaticky restartovat
web-upgrade-self_respawn_note = Zde není žádný správce — démon se restartuje sám. Pokud se nová verze nespustí, služba zůstane vypnutá (obnovte ze zálohy .bak).
web-upgrade-manual_note = Po aktualizaci restartujte službu, aby se projevila:
web-upgrade-upgrading = Aktualizace…
web-upgrade-restarting = Restartování služby…
web-upgrade-log = Protokol
web-upgrade-done = Aktualizace dokončena
web-upgrade-now_running = nyní běží
web-upgrade-restart_to_apply = Restartujte pro použití:
web-upgrade-failed = Aktualizace selhala
web-upgrade-disabled = Vlastní aktualizace je na této bráně zakázána (nastavte gateway.allow_self_upgrade).
web-upgrade-checks_disabled = Automatické kontroly aktualizací jsou zakázány (nastavte gateway.check_updates).
web-upgrade-recheck = Zkontrolovat znovu
web-upgrade-restart_waiting = Čeká se na opětovné spuštění nového procesu
web-upgrade-restart_elapsed = Uplynulo
web-upgrade-reloading = Načítání řídicího panelu…
web-upgrade-phase-preflight = Předběžná kontrola
web-upgrade-phase-download = Stažení
web-upgrade-phase-backup = Záloha
web-upgrade-phase-verify = Ověření
web-upgrade-phase-swap = Výměna
web-upgrade-phase-cleanup = Úklid

# Navigation
web-nav-dashboard = Přehled
web-nav-agent = Agent
web-nav-agents = Agent
web-nav-tools = Nástroje
web-nav-cron = Plánované úlohy
web-nav-integrations = Integrace
web-nav-skills = Dovednosti
web-nav-memory = Paměť
web-nav-config = Config
web-nav-logs = Protokoly
web-nav-doctor = Diagnostika
web-nav-canvas = Plátno
web-nav-acp = ACP

# Dashboard
web-dashboard-uptime = Doba provozu
web-dashboard-gateway_port = Port brány
web-dashboard-channels = Kanály
web-dashboard-health = Stav

# Agent / Chat
web-agent-send = Odeslat
web-agent-start_conversation = Pošlete zprávu pro zahájení konverzace
web-agent-type_message = Napište zprávu...
web-agent-connecting = Připojování...
web-agent-connection_error = Chyba připojení. Pokus o opětovné připojení...
web-agent-tool_call_prefix = [Volání nástroje]
web-agent-tool_result_prefix = [Výsledek nástroje]
web-agent-error_prefix = [Chyba]
web-agent-unknown_error = Neznámá chyba
web-agent-send_error = Odeslání zprávy se nezdařilo. Zkuste to prosím znovu.
web-agent-copy_message = Kopírovat zprávu
web-agent-connected_status = Připojeno
web-agent-disconnected_status = Odpojeno

# Slash commands
web-agent-cmd_unknown = { "Neznámý příkaz: {cmd}. Napište /help pro zobrazení dostupných příkazů." }
web-agent-cmd_help_header = Dostupné příkazy:
web-agent-cmd_help_help = zobrazit tento seznam příkazů
web-agent-cmd_help_clear = vymazat konverzaci
web-agent-cmd_help_model = zobrazit nebo přepnout aktivní model
web-agent-cmd_cleared = Konverzace vymazána.
web-agent-cmd_model_current = { "Aktuální model: {model}" }
web-agent-cmd_model_none = Aktuálně není vybrán žádný model.
web-agent-cmd_model_available = { "Dostupné modely: {models}" }
web-agent-cmd_model_unknown = { "Neznámý model: {model}. Dostupné modely: {models}" }
web-agent-cmd_model_switching = { "Přepínání na model: {model}…" }
web-agent-cmd_model_busy = Přepnutí modelu již probíhá. Počkejte prosím na jeho dokončení.
web-agent-cmd_model_failed = { "Přepnutí na model selhalo: {model}." }
web-agent-cmd_help_escape = Tip: Chcete-li odeslat zprávu začínající na /, napište místo toho // (např. //foo odešle /foo).
web-agent-cmd_hint_title = Příkazy

# Tools
web-tools-title = Dostupné nástroje
web-tools-name = Název
web-tools-search = Hledat nástroje...
web-tools-empty = Žádné nástroje nejsou k dispozici.
web-tools-agent_tools = Nástroje agenta
web-tools-cli_tools = Nástroje CLI
web-tools-parameter_schema = Schéma parametrů
web-tools-path = Cesta
web-tools-version = Verze
web-tools-category = Kategorie
web-tools-load_error = Nepodařilo se načíst nástroje

# Cron
web-cron-scheduled_tasks = Plánované úlohy
web-cron-add_job = Přidat úlohu
web-cron-add_modal_title = Přidat úlohu Cron
web-cron-delete = Smazat
web-cron-name = Název
web-cron-name_optional = Název (volitelné)
web-cron-command = Příkaz
web-cron-command_required = Příkaz
web-cron-schedule_required = Plán
web-cron-next_run = Příští spuštění
web-cron-last_status = Poslední stav
web-cron-enabled = Povoleno
web-cron-enabled_status = Povoleno
web-cron-disabled_status = Zakázáno
web-cron-empty = Žádné plánované úlohy.
web-cron-confirm_delete = Opravdu chcete tuto úlohu smazat?
web-cron-load_error = Nepodařilo se načíst úlohy Cron
web-cron-validation_error = Plán a příkaz jsou povinné.
web-cron-add_error = Nepodařilo se přidat úlohu
web-cron-delete_error = Nepodařilo se smazat úlohu
web-cron-cancel = Zrušit
web-cron-adding = Přidávání...
web-cron-id = ID
web-cron-actions = Akce
web-cron-loading_run_history = Načítání historie spuštění...
web-cron-load_run_history_error = Nepodařilo se načíst historii spuštění
web-cron-no_runs = Zatím nebyly zaznamenány žádné spuštění.
web-cron-recent_runs = Nedávná spuštění
web-cron-yes = Ano
web-cron-no = Ne
web-cron-edit = Upravit
web-cron-edit_modal_title = Upravit úlohu Cron
web-cron-edit_error = Nepodařilo se aktualizovat úlohu
web-cron-saving = Ukládání...
web-cron-save = Uložit
web-cron-job_type = Typ úlohy
web-cron-job_type_shell = Shell
web-cron-job_type_agent = Agent
web-cron-prompt_required = Výzva
web-cron-prompt_placeholder = např. Shrňte nejnovější systémové protokoly
web-cron-prompt_required_error = Pro agentní úlohy je vyžadována výzva.
web-cron-command_required_error = Pro shell úlohy je vyžadován příkaz.
web-cron-model_optional = Model (volitelný)
web-cron-model_placeholder = např. gpt-4o (prázdné = výchozí)
web-cron-session_target = Cíl relace
web-cron-session_isolated = Izolovaná
web-cron-session_main = Hlavní
web-cron-allowed_tools_optional = Povolené nástroje (volitelné)
web-cron-uses_memory = Použít Paměť
web-cron-uses_memory_help = Povolit přístup k paměti pro tuto cron úlohu (výchozí: povoleno)
web-cron-trigger = Spustit nyní
web-cron-trigger_error = Spuštění úlohy selhalo
web-cron-dismiss = Zavřít

# Integrations
web-integrations-title = Integrace
web-integrations-empty = Nebyly nalezeny žádné integrace.
web-integrations-load_error = Nepodařilo se načíst integrace
web-integrations-status_active = Aktivní
web-integrations-status_available = Dostupné

# Config

# Logs
web-logs-title = Živé protokoly
web-logs-pause = Pozastavit
web-logs-resume = Pokračovat
web-logs-events = události

# Doctor
web-doctor-diagnostics_title = Diagnostika
web-doctor-run_diagnostics = Spustit diagnostiku
web-doctor-running_btn = Probíhá...
web-doctor-running_desc = Probíhá diagnostika...
web-doctor-running_hint = Může to trvat několik sekund.
web-doctor-issues_found = Nalezené problémy
web-doctor-warnings_summary = Varování
web-doctor-all_clear = Vše v pořádku
web-doctor-system_diagnostics = Diagnostika systému
web-doctor-empty_hint = Klikněte na "Spustit diagnostiku" pro kontrolu instalace ZeroClaw.

# Auth / Pairing
web-auth-logout = Odhlásit se

# Dashboard sign-in
web-auth-signin-with = { "Přihlásit se přes {provider}" }
web-auth-signin-redirecting = Přesměrování…
web-auth-signin-or_pair = nebo spárujte tento prohlížeč
web-auth-signin-signed_out_note = { "Byli jste odhlášeni ze ZeroClaw. U {provider} můžete být stále přihlášeni." }
web-auth-signin-session_ended = Vaše relace skončila. Pro pokračování se znovu přihlaste.
web-auth-signin-pairing_status_host = Zadejte párovací kód z hostitele brány
web-auth-signin-pairing_status_checking = Kontroluje se stav párování…
web-auth-signin-pairing_status_ready = Váš párovací kód — připojte se kliknutím na Spárovat
web-auth-signin-pairing_recovery = { "Než se bude moci tento prohlížeč spárovat, vygenerujte kód na počítači, kde běží brána. Spusťte: {command}" }
web-auth-sign_out = Odhlásit se
web-auth-sign_out_failed = Odhlášení se nezdařilo. Zkontrolujte připojení a zkuste to znovu.
web-auth-account-menu = Účet
web-auth-account-signed_in_with = { "Přihlášeno přes {provider}" }
web-auth-account-admin = Správce
web-auth-account-sign_out_note = { "Odhlásí vás pouze ze ZeroClaw, ne z {provider}." }
web-auth-reauth-expiring = Vaše přihlášení vyprší za méně než 2 minuty.
web-auth-reauth-sign_in_again = Přihlásit se znovu
web-auth-reauth-title = Vaše přihlášení vypršelo
web-auth-reauth-body = { "Pro pokračování se znovu přihlaste přes {provider}. Tato stránka i vše, co jste psali, zůstane zachováno." }
web-auth-reauth-waiting = Dokončete přihlášení v okně, které se otevřelo.
web-auth-reauth-check_again = Zkontrolovat znovu
web-auth-reauth-popup_blocked = Prohlížeč zablokoval přihlašovací okno. Povolte pro tento web vyskakovací okna a zkuste to znovu, nebo pokračujte v této kartě (neuložené změny na této stránce mohou být ztraceny).
web-auth-reauth-continue_here = Pokračovat v této kartě
web-auth-not_available = Pro váš účet není k dispozici
web-auth-not_available_body = Váš účet nemá k této stránce přístup. Pokud ho potřebujete, obraťte se na správce.
web-auth-not_available_pairing = Tato stránka vyžaduje spárovaný prohlížeč. Při přihlášení přes poskytovatele není k dispozici.
web-agents_list-available_description = Agenti, se kterými můžete chatovat.
web-agents_list-available_empty = Pro váš účet nejsou k dispozici žádní agenti.
web-agent-availability_load_failed = Nepodařilo se ověřit, zda může váš účet používat tohoto agenta.
web-agent-conversation_limit = Všechny vaše konverzace jsou otevřené v jiných kartách nebo panelech. Jednu zavřete a zkuste to znovu.
web-agent-conversation_ended = Tato konverzace skončila. Její zprávy zůstávají zde; novou konverzaci zahájíte odesláním zprávy.
web-agent-conversation_ends_with_page = Tato konverzace skončí, když stránku opustíte, znovu načtete nebo se odhlásíte.
web-agent-ready_status = Připraveno
web-agent-conversation_started_over = Tato konverzace začala znovu. Agent už nemá dřívější zprávy.

# Common
web-common-loading = Načítání...
web-common-retry = Zkusit znovu
web-common-cancel = Zrušit
web-common-confirm = Potvrdit
web-common-save = Uložit
web-common-delete = Smazat
web-common-edit = Upravit
web-common-close = Zavřít
web-common-refresh = Obnovit
web-common-back = Zpět
web-common-name = Název
web-common-status = Stav

# Dashboard
web-dashboard-since_last_restart = Od posledního restartu
web-dashboard-cost_overview = Přehled nákladů
web-dashboard-filter_active = Aktivní
web-dashboard-filter_all = Vše
web-dashboard-no_active_channels = Žádné aktivní kanály
web-dashboard-component_health = Stav komponent
web-dashboard-load_error = Nepodařilo se načíst přehled
web-dashboard-session_label = Relace
web-dashboard-daily_label = Denní
web-dashboard-monthly_label = Měsíční
web-dashboard-total_tokens_label = Celkem Token
web-dashboard-requests_label = Požadavky
web-dashboard-no_channels = Žádné nakonfigurované kanály
web-dashboard-active = Aktivní
web-dashboard-inactive = Neaktivní
web-dashboard-no_components = Žádné komponenty nehlásí stav
web-dashboard-restarts = Restarty
web-dashboard-tab_overview = Přehled
web-dashboard-tab_sessions = Relace
web-dashboard-tab_channels = Kanály
web-dashboard-sessions_title = Aktivní relace
web-dashboard-no_sessions = Žádné aktivní relace
web-dashboard-no_channels_detail = Žádné podrobnosti o kanálech nejsou k dispozici
web-dashboard-loading_sessions = Načítání relací...
web-dashboard-loading_channels = Načítání kanálů...
web-dashboard-load_sessions_error = Nepodařilo se načíst relace
web-dashboard-load_channels_error = Nepodařilo se načíst kanály

# Settings
web-settings-title = Nastavení
web-settings-tab-appearance = Vzhled
web-settings-tab-typography = Typografie
web-settings-appearance = Vzhled
web-settings-typography = Typografie
web-settings-fontUi = Písmo rozhraní
web-settings-fontMono = Písmo kódu
web-settings-fontSize = Velikost písma rozhraní
web-settings-fontMonoSize = Velikost písma kódu
web-settings-preview = Náhled
web-settings-previewText = Příliš žluťoučký kůň úpěl ďábelské ódy.
web-settings-language = Jazyk

# Theme
web-theme-mode = Režim motivu
web-theme-accent = Barva zvýraznění
web-theme-system = Systém
web-theme-dark = Tmavý
web-theme-light = Světlý
web-theme-oled = OLED černá
