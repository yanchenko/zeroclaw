### Dashboard translations. English provides the fallback for missing entries.

web-voice-sample_text = Hej. Dette er en prøve på den valgte stemme.
web-sidebar-update_available = Opdatering tilgængelig
web-upgrade-title = Opgrader
web-upgrade-current = Nuværende
web-upgrade-latest = Nyeste
web-upgrade-up_to_date = Du har den nyeste version.
web-upgrade-notes = Udgivelsesnoter
web-upgrade-check_failed = Kunne ikke søge efter opdateringer
web-upgrade-open_release = Vis udgivelse
web-upgrade-close = Luk
web-upgrade-checking = Søger efter opdateringer…
web-upgrade-do_upgrade = Opgrader nu
web-upgrade-confirm = Bekræft opgradering
web-upgrade-cancel = Annuller
web-upgrade-confirm_body = Dette downloader og udskifter den kørende binærfil. Den forrige version sikkerhedskopieres. Du skal genstarte tjenesten for at anvende den (eller aktivere automatisk genstart under en supervisor).
web-upgrade-auto_restart = Genstart automatisk efter opgradering
web-upgrade-self_respawn_note = Ingen supervisor her — daemonen genstarter sig selv. Hvis den nye version ikke starter, forbliver tjenesten nede (gendan fra .bak-sikkerhedskopien).
web-upgrade-manual_note = Genstart tjenesten efter opgraderingen for at anvende den:
web-upgrade-upgrading = Opgraderer…
web-upgrade-restarting = Genstarter tjenesten…
web-upgrade-log = Log
web-upgrade-done = Opgradering fuldført
web-upgrade-now_running = kører nu
web-upgrade-restart_to_apply = Genstart for at anvende:
web-upgrade-failed = Opgradering mislykkedes
web-upgrade-disabled = Selv-opgradering er deaktiveret på denne gateway (sæt gateway.allow_self_upgrade).
web-upgrade-checks_disabled = Automatisk søgning efter opdateringer er deaktiveret (sæt gateway.check_updates).
web-upgrade-recheck = Tjek igen
web-upgrade-restart_waiting = Venter på, at den nye proces kommer online igen
web-upgrade-restart_elapsed = Forløbet
web-upgrade-reloading = Genindlæser dashboardet…
web-upgrade-phase-preflight = Forkontrol
web-upgrade-phase-download = Download
web-upgrade-phase-backup = Sikkerhedskopi
web-upgrade-phase-verify = Verificér
web-upgrade-phase-swap = Udskift
web-upgrade-phase-cleanup = Oprydning

# Navigation
web-nav-dashboard = Dashboard
web-nav-agent = Agent
web-nav-agents = Agent
web-nav-tools = Værktøjer
web-nav-cron = Planlagte opgaver
web-nav-integrations = Integrationer
web-nav-skills = Færdigheder
web-nav-memory = Hukommelse
web-nav-config = Config
web-nav-logs = Logfiler
web-nav-doctor = Diagnostik
web-nav-canvas = Lærred
web-nav-acp = ACP

# Dashboard
web-dashboard-uptime = Oppetid
web-dashboard-gateway_port = Gateway-port
web-dashboard-channels = Kanaler
web-dashboard-health = Sundhed

# Agent / Chat
web-agent-send = Send
web-agent-start_conversation = Send en besked for at starte samtalen
web-agent-type_message = Skriv en besked...
web-agent-connecting = Forbinder...
web-agent-connection_error = Forbindelsesfejl. Forsøger at genoprette forbindelsen...
web-agent-tool_call_prefix = [Værktøjskald]
web-agent-tool_result_prefix = [Værktøjsresultat]
web-agent-error_prefix = [Fejl]
web-agent-unknown_error = Ukendt fejl
web-agent-send_error = Kunne ikke sende besked. Prøv venligst igen.
web-agent-copy_message = Kopiér besked
web-agent-connected_status = Forbundet
web-agent-disconnected_status = Afbrudt

# Slash commands
web-agent-cmd_unknown = { "Ukendt kommando: {cmd}. Skriv /help for at se tilgængelige kommandoer." }
web-agent-cmd_help_header = Tilgængelige kommandoer:
web-agent-cmd_help_help = vis denne liste over kommandoer
web-agent-cmd_help_clear = ryd samtalen
web-agent-cmd_help_model = vis eller skift den aktive model
web-agent-cmd_cleared = Samtale ryddet.
web-agent-cmd_model_current = { "Aktuel model: {model}" }
web-agent-cmd_model_none = Ingen model er valgt i øjeblikket.
web-agent-cmd_model_available = { "Tilgængelige modeller: {models}" }
web-agent-cmd_model_unknown = { "Ukendt model: {model}. Tilgængelige modeller: {models}" }
web-agent-cmd_model_switching = { "Skifter til model: {model}…" }
web-agent-cmd_model_busy = Et modelskift er allerede i gang. Vent venligst, til det er færdigt.
web-agent-cmd_model_failed = { "Kunne ikke skifte til model: {model}." }
web-agent-cmd_help_escape = Tip: For at sende en besked, der starter med /, skal du skrive // i stedet (f.eks. sender //foo /foo).
web-agent-cmd_hint_title = Kommandoer

# Tools
web-tools-title = Tilgængelige værktøjer
web-tools-name = Navn
web-tools-search = Søg i værktøjer...
web-tools-empty = Ingen værktøjer tilgængelige.
web-tools-agent_tools = Agentværktøjer
web-tools-cli_tools = CLI-værktøjer
web-tools-parameter_schema = Parameterskema
web-tools-path = Sti
web-tools-version = Version
web-tools-category = Kategori
web-tools-load_error = Kunne ikke indlæse værktøjer

# Cron
web-cron-scheduled_tasks = Planlagte opgaver
web-cron-add_job = Tilføj opgave
web-cron-add_modal_title = Tilføj Cron-opgave
web-cron-delete = Slet
web-cron-name = Navn
web-cron-name_optional = Navn (valgfrit)
web-cron-command = Kommando
web-cron-command_required = Kommando
web-cron-schedule_required = Tidsplan
web-cron-next_run = Næste kørsel
web-cron-last_status = Sidste status
web-cron-enabled = Aktiveret
web-cron-enabled_status = Aktiveret
web-cron-disabled_status = Deaktiveret
web-cron-empty = Ingen planlagte opgaver.
web-cron-confirm_delete = Er du sikker på, at du vil slette denne opgave?
web-cron-load_error = Kunne ikke indlæse Cron-opgaver
web-cron-validation_error = Tidsplan og kommando er påkrævet.
web-cron-add_error = Kunne ikke tilføje opgave
web-cron-delete_error = Kunne ikke slette opgave
web-cron-cancel = Annuller
web-cron-adding = Tilføjer...
web-cron-id = ID
web-cron-actions = Handlinger
web-cron-loading_run_history = Indlæser kørselshistorik...
web-cron-load_run_history_error = Kunne ikke indlæse kørselshistorik
web-cron-no_runs = Ingen kørsler registreret endnu.
web-cron-recent_runs = Seneste kørsler
web-cron-yes = Ja
web-cron-no = Nej
web-cron-edit = Redigér
web-cron-edit_modal_title = Redigér Cron-opgave
web-cron-edit_error = Kunne ikke opdatere opgave
web-cron-saving = Gemmer...
web-cron-save = Gem
web-cron-job_type = Jobtype
web-cron-job_type_shell = Shell
web-cron-job_type_agent = Agent
web-cron-prompt_required = Prompt
web-cron-prompt_placeholder = f.eks. Opsummer de seneste systemlogfiler
web-cron-prompt_required_error = Prompt er påkrævet for agent-jobs.
web-cron-command_required_error = Kommando er påkrævet for shell-jobs.
web-cron-model_optional = Model (valgfri)
web-cron-model_placeholder = f.eks. gpt-4o (bruger standard hvis tom)
web-cron-session_target = Sessionsmål
web-cron-session_isolated = Isoleret
web-cron-session_main = Hoved
web-cron-allowed_tools_optional = Tilladte værktøjer (valgfri)
web-cron-uses_memory = Brug Hukommelse
web-cron-uses_memory_help = Aktiver hukommelsesadgang for denne cron-job (standard: aktiveret)
web-cron-trigger = Kør nu
web-cron-trigger_error = Kunne ikke udløse opgave
web-cron-dismiss = Luk

# Integrations
web-integrations-title = Integrationer
web-integrations-empty = Ingen integrationer fundet.
web-integrations-load_error = Kunne ikke indlæse integrationer
web-integrations-status_active = Aktiv
web-integrations-status_available = Tilgængelig

# Config

# Logs
web-logs-title = Live logfiler
web-logs-pause = Pause
web-logs-resume = Genoptag
web-logs-events = hændelser

# Doctor
web-doctor-diagnostics_title = Diagnostik
web-doctor-run_diagnostics = Kør diagnostik
web-doctor-running_btn = Kører...
web-doctor-running_desc = Kører diagnostik...
web-doctor-running_hint = Dette kan tage et par sekunder.
web-doctor-issues_found = Fundne problemer
web-doctor-warnings_summary = Advarsler
web-doctor-all_clear = Alt i orden
web-doctor-system_diagnostics = Systemdiagnostik
web-doctor-empty_hint = Klik på "Kør diagnostik" for at kontrollere din ZeroClaw-installation.

# Auth / Pairing
web-auth-logout = Log ud

# Dashboard sign-in
web-auth-signin-with = { "Log ind med {provider}" }
web-auth-signin-redirecting = Omdirigerer…
web-auth-signin-or_pair = eller par denne browser
web-auth-signin-signed_out_note = { "Du er logget ud af ZeroClaw. Du er måske stadig logget ind hos {provider}." }
web-auth-signin-session_ended = Din session er afsluttet. Log ind igen for at fortsætte.
web-auth-signin-pairing_status_host = Indtast parringskoden fra gateway-værten
web-auth-signin-pairing_status_checking = Kontrollerer parringsstatus…
web-auth-signin-pairing_status_ready = Din parringskode — klik på Parr for at oprette forbindelse
web-auth-signin-pairing_recovery = { "Før denne browser kan parres, skal du generere en kode på maskinen, der kører gatewayen. Kør: {command}" }
web-auth-sign_out = Log ud
web-auth-sign_out_failed = Kunne ikke logge ud. Tjek din forbindelse, og prøv igen.
web-auth-account-menu = Konto
web-auth-account-signed_in_with = { "Logget ind med {provider}" }
web-auth-account-admin = Administrator
web-auth-account-sign_out_note = { "Logger dig kun ud af ZeroClaw, ikke af {provider}." }
web-auth-reauth-expiring = Dit login udløber om mindre end 2 minutter.
web-auth-reauth-sign_in_again = Log ind igen
web-auth-reauth-title = Dit login er udløbet
web-auth-reauth-body = { "Log ind igen med {provider} for at fortsætte. Denne side og det, du var ved at skrive, bevares." }
web-auth-reauth-waiting = Afslut login i det vindue, der blev åbnet.
web-auth-reauth-check_again = Tjek igen
web-auth-reauth-popup_blocked = Din browser blokerede login-vinduet. Tillad pop op-vinduer for dette websted, og prøv igen, eller fortsæt i denne fane (ikke-gemte ændringer på denne side kan gå tabt).
web-auth-reauth-continue_here = Fortsæt i denne fane
web-auth-not_available = Ikke tilgængelig for din konto
web-auth-not_available_body = Din konto har ikke adgang til denne side. Spørg en administrator, hvis du har brug for den.
web-auth-not_available_pairing = Denne side kræver en parret browser. Den er ikke tilgængelig, når du logger ind med en udbyder.
web-agents_list-available_description = Agenter, du kan chatte med.
web-agents_list-available_empty = Der er ingen agenter tilgængelige for din konto.
web-agent-availability_load_failed = Kunne ikke kontrollere, om din konto kan bruge denne agent.
web-agent-conversation_limit = Alle dine samtaler er åbne i andre faner eller ruder. Luk en af dem, og prøv igen.
web-agent-conversation_ended = Denne samtale er afsluttet. Dens beskeder bliver her; send en besked for at starte en ny samtale.
web-agent-conversation_ends_with_page = Denne samtale slutter, når du forlader eller genindlæser siden eller logger ud.
web-agent-ready_status = Klar
web-agent-conversation_started_over = Denne samtale er startet forfra. Agenten har ikke længere de tidligere beskeder.

# Common
web-common-loading = Indlæser...
web-common-retry = Prøv igen
web-common-cancel = Annuller
web-common-confirm = Bekræft
web-common-save = Gem
web-common-delete = Slet
web-common-edit = Redigér
web-common-close = Luk
web-common-refresh = Opdater
web-common-back = Tilbage
web-common-name = Navn
web-common-status = Status

# Dashboard
web-dashboard-since_last_restart = Siden sidste genstart
web-dashboard-cost_overview = Omkostningsoversigt
web-dashboard-filter_active = Aktiv
web-dashboard-filter_all = Alle
web-dashboard-no_active_channels = Ingen aktive kanaler
web-dashboard-component_health = Komponentsundhed
web-dashboard-load_error = Kunne ikke indlæse dashboard
web-dashboard-session_label = Session
web-dashboard-daily_label = Daglig
web-dashboard-monthly_label = Månedlig
web-dashboard-total_tokens_label = Token i alt
web-dashboard-requests_label = Forespørgsler
web-dashboard-no_channels = Ingen kanaler konfigureret
web-dashboard-active = Aktiv
web-dashboard-inactive = Inaktiv
web-dashboard-no_components = Ingen komponenter rapporterer
web-dashboard-restarts = Genstarter
web-dashboard-tab_overview = Oversigt
web-dashboard-tab_sessions = Sessioner
web-dashboard-tab_channels = Kanaler
web-dashboard-sessions_title = Aktive sessioner
web-dashboard-no_sessions = Ingen aktive sessioner
web-dashboard-no_channels_detail = Ingen kanaldetaljer tilgængelige
web-dashboard-loading_sessions = Indlæser sessioner...
web-dashboard-loading_channels = Indlæser kanaler...
web-dashboard-load_sessions_error = Kunne ikke indlæse sessioner
web-dashboard-load_channels_error = Kunne ikke indlæse kanaler

# Settings
web-settings-title = Indstillinger
web-settings-tab-appearance = Udseende
web-settings-tab-typography = Typografi
web-settings-appearance = Udseende
web-settings-typography = Typografi
web-settings-fontUi = UI-skrifttype
web-settings-fontMono = Kodeskrifttype
web-settings-fontSize = UI-skriftstørrelse
web-settings-fontMonoSize = Kodeskriftstørrelse
web-settings-preview = Forhåndsvisning
web-settings-previewText = Den hurtige brune ræv springer over den dovne hund.
web-settings-language = Sprog

# Theme
web-theme-mode = Tematilstand
web-theme-accent = Accentfarve
web-theme-system = System
web-theme-dark = Mørk
web-theme-light = Lys
web-theme-oled = OLED sort
