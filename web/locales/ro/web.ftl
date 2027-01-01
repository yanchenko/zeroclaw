### Dashboard translations. English provides the fallback for missing entries.

web-voice-sample_text = Bună ziua. Acesta este un exemplu al vocii selectate.
web-sidebar-update_available = Actualizare disponibilă
web-upgrade-title = Actualizează
web-upgrade-current = Curentă
web-upgrade-latest = Cea mai recentă
web-upgrade-up_to_date = Ai cea mai recentă versiune.
web-upgrade-notes = Note de lansare
web-upgrade-check_failed = Verificarea actualizărilor a eșuat
web-upgrade-open_release = Vezi lansarea
web-upgrade-close = Închide
web-upgrade-checking = Se verifică actualizările…
web-upgrade-do_upgrade = Actualizează acum
web-upgrade-confirm = Confirmă actualizarea
web-upgrade-cancel = Anulează
web-upgrade-confirm_body = Aceasta descarcă și înlocuiește binarul în execuție. Versiunea anterioară este salvată. Va trebui să reporniți serviciul pentru a o aplica (sau activați repornirea automată sub un supervizor).
web-upgrade-auto_restart = Repornire automată după actualizare
web-upgrade-self_respawn_note = Niciun supervizor aici — demonul se repornește singur. Dacă noua versiune nu pornește, serviciul rămâne oprit (restaurați din copia .bak).
web-upgrade-manual_note = După actualizare, reporniți serviciul pentru a o aplica:
web-upgrade-upgrading = Se actualizează…
web-upgrade-restarting = Se repornește serviciul…
web-upgrade-log = Jurnal
web-upgrade-done = Actualizare finalizată
web-upgrade-now_running = rulează acum
web-upgrade-restart_to_apply = Reporniți pentru a aplica:
web-upgrade-failed = Actualizarea a eșuat
web-upgrade-disabled = Auto-actualizarea este dezactivată pe acest gateway (setați gateway.allow_self_upgrade).
web-upgrade-checks_disabled = Verificările automate de actualizări sunt dezactivate (setați gateway.check_updates).
web-upgrade-recheck = Verifică din nou
web-upgrade-restart_waiting = Se așteaptă revenirea online a noului proces
web-upgrade-restart_elapsed = Scurs
web-upgrade-reloading = Se reîncarcă tabloul de bord…
web-upgrade-phase-preflight = Preverificare
web-upgrade-phase-download = Descărcare
web-upgrade-phase-backup = Copie de rezervă
web-upgrade-phase-verify = Verificare
web-upgrade-phase-swap = Înlocuire
web-upgrade-phase-cleanup = Curățare

# Navigation
web-nav-dashboard = Panou de control
web-nav-agent = Agent
web-nav-agents = Agent
web-nav-tools = Instrumente
web-nav-cron = Sarcini programate
web-nav-integrations = Integrări
web-nav-skills = Abilități
web-nav-memory = Memorie
web-nav-config = Config
web-nav-logs = Jurnale
web-nav-doctor = Diagnosticare
web-nav-canvas = Canvas
web-nav-acp = ACP

# Dashboard
web-dashboard-uptime = Timp de funcționare
web-dashboard-gateway_port = Port Gateway
web-dashboard-channels = Canale
web-dashboard-health = Sănătate

# Agent / Chat
web-agent-send = Trimite
web-agent-start_conversation = Trimite un mesaj pentru a începe conversația
web-agent-type_message = Scrie un mesaj...
web-agent-connecting = Se conectează...
web-agent-connection_error = Eroare de conexiune. Se încearcă reconectarea...
web-agent-tool_call_prefix = [Apel instrument]
web-agent-tool_result_prefix = [Rezultat instrument]
web-agent-error_prefix = [Eroare]
web-agent-unknown_error = Eroare necunoscută
web-agent-send_error = Nu s-a putut trimite mesajul. Vă rugăm încercați din nou.
web-agent-copy_message = Copiază mesajul
web-agent-connected_status = Conectat
web-agent-disconnected_status = Deconectat

# Slash commands
web-agent-cmd_unknown = { "Comandă necunoscută: {cmd}. Tastați /help pentru a vedea comenzile disponibile." }
web-agent-cmd_help_header = Comenzi disponibile:
web-agent-cmd_help_help = afișează această listă de comenzi
web-agent-cmd_help_clear = șterge conversația
web-agent-cmd_help_model = afișează sau schimbă modelul activ
web-agent-cmd_cleared = Conversație ștearsă.
web-agent-cmd_model_current = { "Model curent: {model}" }
web-agent-cmd_model_none = În prezent nu este selectat niciun model.
web-agent-cmd_model_available = { "Modele disponibile: {models}" }
web-agent-cmd_model_unknown = { "Model necunoscut: {model}. Modele disponibile: {models}" }
web-agent-cmd_model_switching = { "Se trece la modelul: {model}…" }
web-agent-cmd_model_busy = O schimbare de model este deja în curs. Așteptați să se termine.
web-agent-cmd_model_failed = { "Trecerea la model a eșuat: {model}." }
web-agent-cmd_help_escape = Sfat: pentru a trimite un mesaj care începe cu /, tastați // în schimb (de exemplu, //foo trimite /foo).
web-agent-cmd_hint_title = Comenzi

# Tools
web-tools-title = Instrumente disponibile
web-tools-name = Nume
web-tools-search = Caută instrumente...
web-tools-empty = Nu sunt instrumente disponibile.
web-tools-agent_tools = Instrumente agent
web-tools-cli_tools = Instrumente CLI
web-tools-parameter_schema = Schema parametrilor
web-tools-path = Cale
web-tools-version = Versiune
web-tools-category = Categorie
web-tools-load_error = Nu s-au putut încărca instrumentele

# Cron
web-cron-scheduled_tasks = Sarcini programate
web-cron-add_job = Adaugă sarcină
web-cron-add_modal_title = Adaugă sarcină Cron
web-cron-delete = Șterge
web-cron-name = Nume
web-cron-name_optional = Nume (opțional)
web-cron-command = Comandă
web-cron-command_required = Comandă
web-cron-schedule_required = Program
web-cron-next_run = Următoarea rulare
web-cron-last_status = Ultima stare
web-cron-enabled = Activat
web-cron-enabled_status = Activat
web-cron-disabled_status = Dezactivat
web-cron-empty = Nu există sarcini programate.
web-cron-confirm_delete = Sunteți sigur că doriți să ștergeți această sarcină?
web-cron-load_error = Nu s-au putut încărca sarcinile Cron
web-cron-validation_error = Programul și comanda sunt obligatorii.
web-cron-add_error = Nu s-a putut adăuga sarcina
web-cron-delete_error = Nu s-a putut șterge sarcina
web-cron-cancel = Anulare
web-cron-adding = Se adaugă...
web-cron-id = ID
web-cron-actions = Acțiuni
web-cron-loading_run_history = Se încarcă istoricul rulărilor...
web-cron-load_run_history_error = Nu s-a putut încărca istoricul rulărilor
web-cron-no_runs = Nicio rulare înregistrată încă.
web-cron-recent_runs = Rulări recente
web-cron-yes = Da
web-cron-no = Nu
web-cron-edit = Editează
web-cron-edit_modal_title = Editează sarcina Cron
web-cron-edit_error = Nu s-a putut actualiza sarcina
web-cron-saving = Se salvează...
web-cron-save = Salvează
web-cron-job_type = Tip Sarcină
web-cron-job_type_shell = Shell
web-cron-job_type_agent = Agent
web-cron-prompt_required = Prompt
web-cron-prompt_placeholder = ex. Rezumă cele mai recente jurnale de sistem
web-cron-prompt_required_error = Prompt-ul este obligatoriu pentru sarcinile de agent.
web-cron-command_required_error = Comanda este obligatorie pentru sarcinile shell.
web-cron-model_optional = Model (opțional)
web-cron-model_placeholder = ex. gpt-4o (folosește implicit dacă e gol)
web-cron-session_target = Ținta Sesiunii
web-cron-session_isolated = Izolată
web-cron-session_main = Principală
web-cron-allowed_tools_optional = Instrumente Permise (opțional)
web-cron-uses_memory = Folosește Memoria
web-cron-uses_memory_help = Activează accesul la memorie pentru această sarcină programată (implicit: activat)
web-cron-trigger = Rulează acum
web-cron-trigger_error = Declanșarea sarcinii a eșuat
web-cron-dismiss = Închide

# Integrations
web-integrations-title = Integrări
web-integrations-empty = Nu s-au găsit integrări.
web-integrations-load_error = Nu s-au putut încărca integrările
web-integrations-status_active = Activ
web-integrations-status_available = Disponibil

# Config

# Logs
web-logs-title = Jurnale în timp real
web-logs-pause = Pauză
web-logs-resume = Reia
web-logs-events = evenimente

# Doctor
web-doctor-diagnostics_title = Diagnosticare
web-doctor-run_diagnostics = Rulează diagnosticarea
web-doctor-running_btn = Se rulează...
web-doctor-running_desc = Se rulează diagnosticarea...
web-doctor-running_hint = Aceasta poate dura câteva secunde.
web-doctor-issues_found = Probleme găsite
web-doctor-warnings_summary = Avertismente
web-doctor-all_clear = Totul în regulă
web-doctor-system_diagnostics = Diagnosticarea sistemului
web-doctor-empty_hint = Faceți clic pe "Rulează diagnosticarea" pentru a verifica instalarea ZeroClaw.

# Auth / Pairing
web-auth-logout = Deconectare

# Dashboard sign-in
web-auth-signin-with = { "Conectați-vă cu {provider}" }
web-auth-signin-redirecting = Se redirecționează…
web-auth-signin-or_pair = sau împerecheați acest browser
web-auth-signin-signed_out_note = { "V-ați deconectat de la ZeroClaw. Este posibil să fiți încă conectat la {provider}." }
web-auth-signin-session_ended = Sesiunea dvs. s-a încheiat. Conectați-vă din nou pentru a continua.
web-auth-signin-pairing_status_host = Introduceți codul de asociere de pe gazda gateway-ului
web-auth-signin-pairing_status_checking = Se verifică starea asocierii…
web-auth-signin-pairing_status_ready = Codul dvs. de asociere — faceți clic pe Asociere pentru a vă conecta
web-auth-signin-pairing_recovery = { "Înainte ca acest browser să poată fi asociat, generați un cod pe mașina care rulează gateway-ul. Rulați: {command}" }
web-auth-sign_out = Deconectare
web-auth-sign_out_failed = Deconectarea nu a reușit. Verificați conexiunea și încercați din nou.
web-auth-account-menu = Cont
web-auth-account-signed_in_with = { "Conectat cu {provider}" }
web-auth-account-admin = Administrator
web-auth-account-sign_out_note = { "Vă deconectează doar de la ZeroClaw, nu și de la {provider}." }
web-auth-reauth-expiring = Conectarea dvs. expiră în mai puțin de 2 minute.
web-auth-reauth-sign_in_again = Conectați-vă din nou
web-auth-reauth-title = Conectarea dvs. a expirat
web-auth-reauth-body = { "Conectați-vă din nou cu {provider} pentru a continua. Această pagină și ce scriați rămân neschimbate." }
web-auth-reauth-waiting = Finalizați conectarea în fereastra care s-a deschis.
web-auth-reauth-check_again = Verificați din nou
web-auth-reauth-popup_blocked = Browserul a blocat fereastra de conectare. Permiteți ferestrele pop-up pentru acest site și încercați din nou sau continuați în această filă (modificările nesalvate de pe această pagină se pot pierde).
web-auth-reauth-continue_here = Continuați în această filă
web-auth-not_available = Indisponibil pentru contul dvs.
web-auth-not_available_body = Contul dvs. nu are acces la această pagină. Dacă aveți nevoie de ea, adresați-vă unui administrator.
web-auth-not_available_pairing = Această pagină necesită un browser împerecheat. Nu este disponibilă când vă conectați printr-un furnizor.
web-agents_list-available_description = Agenții cu care puteți conversa.
web-agents_list-available_empty = Nu există agenți disponibili pentru contul dvs.
web-agent-availability_load_failed = Nu s-a putut verifica dacă contul dvs. poate folosi acest agent.
web-agent-conversation_limit = Toate conversațiile dvs. sunt deschise în alte file sau panouri. Închideți una, apoi încercați din nou.
web-agent-conversation_ended = Această conversație s-a încheiat. Mesajele ei rămân aici; trimiteți un mesaj pentru a începe o conversație nouă.
web-agent-conversation_ends_with_page = Această conversație se încheie când părăsiți sau reîncărcați această pagină ori vă deconectați.
web-agent-ready_status = Pregătit
web-agent-conversation_started_over = Această conversație a început din nou. Agentul nu mai are mesajele anterioare.

# Common
web-common-loading = Se încarcă...
web-common-retry = Reîncearcă
web-common-cancel = Anulare
web-common-confirm = Confirmă
web-common-save = Salvează
web-common-delete = Șterge
web-common-edit = Editează
web-common-close = Închide
web-common-refresh = Reîmprospătează
web-common-back = Înapoi
web-common-name = Nume
web-common-status = Stare

# Dashboard
web-dashboard-since_last_restart = De la ultima repornire
web-dashboard-cost_overview = Prezentare generală costuri
web-dashboard-filter_active = Active
web-dashboard-filter_all = Toate
web-dashboard-no_active_channels = Nu există canale active
web-dashboard-component_health = Sănătatea componentelor
web-dashboard-load_error = Nu s-a putut încărca panoul de control
web-dashboard-session_label = Sesiune
web-dashboard-daily_label = Zilnic
web-dashboard-monthly_label = Lunar
web-dashboard-total_tokens_label = Total Token
web-dashboard-requests_label = Cereri
web-dashboard-no_channels = Nu sunt canale configurate
web-dashboard-active = Activ
web-dashboard-inactive = Inactiv
web-dashboard-no_components = Nu sunt componente care raportează
web-dashboard-restarts = Reporniri
web-dashboard-tab_overview = Prezentare generală
web-dashboard-tab_sessions = Sesiuni
web-dashboard-tab_channels = Canale
web-dashboard-sessions_title = Sesiuni active
web-dashboard-no_sessions = Nu există sesiuni active
web-dashboard-no_channels_detail = Nu sunt detalii despre canal disponibile
web-dashboard-loading_sessions = Se încarcă sesiunile...
web-dashboard-loading_channels = Se încarcă canalele...
web-dashboard-load_sessions_error = Nu s-au putut încărca sesiunile
web-dashboard-load_channels_error = Nu s-au putut încărca canalele

# Settings
web-settings-title = Setări
web-settings-tab-appearance = Aspect
web-settings-tab-typography = Tipografie
web-settings-appearance = Aspect
web-settings-typography = Tipografie
web-settings-fontUi = Font UI
web-settings-fontMono = Font cod
web-settings-fontSize = Dimensiune font UI
web-settings-fontMonoSize = Dimensiune font cod
web-settings-preview = Previzualizare
web-settings-previewText = Vulpea maro și rapidă sare peste câinele leneș.
web-settings-language = Limbă

# Theme
web-theme-mode = Mod temă
web-theme-accent = Culoare de accent
web-theme-system = Sistem
web-theme-dark = Întunecat
web-theme-light = Luminos
web-theme-oled = OLED Negru
