### Dashboard translations. English provides the fallback for missing entries.

web-voice-sample_text = Hei. Dette er en prøve på den valgte stemmen.
web-sidebar-update_available = Oppdatering tilgjengelig
web-upgrade-title = Oppgrader
web-upgrade-current = Nåværende
web-upgrade-latest = Nyeste
web-upgrade-up_to_date = Du har den nyeste versjonen.
web-upgrade-notes = Versjonsmerknader
web-upgrade-check_failed = Kunne ikke se etter oppdateringer
web-upgrade-open_release = Vis utgivelse
web-upgrade-close = Lukk
web-upgrade-checking = Ser etter oppdateringer…
web-upgrade-do_upgrade = Oppgrader nå
web-upgrade-confirm = Bekreft oppgradering
web-upgrade-cancel = Avbryt
web-upgrade-confirm_body = Dette laster ned og erstatter den kjørende binærfilen. Forrige versjon sikkerhetskopieres. Du må starte tjenesten på nytt for å ta den i bruk (eller aktivere automatisk omstart under en supervisor).
web-upgrade-auto_restart = Start automatisk på nytt etter oppgradering
web-upgrade-self_respawn_note = Ingen supervisor her — daemonen starter seg selv på nytt. Hvis den nye versjonen ikke starter, forblir tjenesten nede (gjenopprett fra .bak-sikkerhetskopien).
web-upgrade-manual_note = Etter oppgraderingen, start tjenesten på nytt for å ta den i bruk:
web-upgrade-upgrading = Oppgraderer…
web-upgrade-restarting = Starter tjenesten på nytt…
web-upgrade-log = Logg
web-upgrade-done = Oppgradering fullført
web-upgrade-now_running = kjører nå
web-upgrade-restart_to_apply = Start på nytt for å ta i bruk:
web-upgrade-failed = Oppgradering mislyktes
web-upgrade-disabled = Selvoppgradering er deaktivert på denne gatewayen (sett gateway.allow_self_upgrade).
web-upgrade-checks_disabled = Automatiske oppdateringssjekker er deaktivert (sett gateway.check_updates).
web-upgrade-recheck = Sjekk igjen
web-upgrade-restart_waiting = Venter på at den nye prosessen kommer tilbake
web-upgrade-restart_elapsed = Forløpt
web-upgrade-reloading = Laster inn dashbordet på nytt…
web-upgrade-phase-preflight = Forhåndssjekk
web-upgrade-phase-download = Nedlasting
web-upgrade-phase-backup = Sikkerhetskopi
web-upgrade-phase-verify = Verifisering
web-upgrade-phase-swap = Bytte
web-upgrade-phase-cleanup = Opprydding

# Navigation
web-nav-dashboard = Dashbord
web-nav-agent = Agent
web-nav-agents = Agent
web-nav-tools = Verktøy
web-nav-cron = Planlagte jobber
web-nav-integrations = Integrasjoner
web-nav-skills = Ferdigheter
web-nav-memory = Minne
web-nav-config = Config
web-nav-logs = Logger
web-nav-doctor = Diagnose
web-nav-canvas = Lerret
web-nav-acp = ACP

# Dashboard
web-dashboard-uptime = Oppetid
web-dashboard-gateway_port = Gateway-port
web-dashboard-channels = Kanaler
web-dashboard-health = Helse

# Agent / Chat
web-agent-send = Send
web-agent-start_conversation = Send en melding for å starte samtalen
web-agent-type_message = Skriv en melding...
web-agent-connecting = Kobler til...
web-agent-connection_error = Tilkoblingsfeil. Forsøker å koble til igjen...
web-agent-tool_call_prefix = [Verktøykall]
web-agent-tool_result_prefix = [Verktøyresultat]
web-agent-error_prefix = [Feil]
web-agent-unknown_error = Ukjent feil
web-agent-send_error = Kunne ikke sende meldingen. Vennligst prøv igjen.
web-agent-copy_message = Kopier melding
web-agent-connected_status = Tilkoblet
web-agent-disconnected_status = Frakoblet

# Slash commands
web-agent-cmd_unknown = { "Ukjent kommando: {cmd}. Skriv /help for å se tilgjengelige kommandoer." }
web-agent-cmd_help_header = Tilgjengelige kommandoer:
web-agent-cmd_help_help = vis denne listen over kommandoer
web-agent-cmd_help_clear = tøm samtalen
web-agent-cmd_help_model = vis eller bytt aktiv modell
web-agent-cmd_cleared = Samtale tømt.
web-agent-cmd_model_current = { "Gjeldende modell: {model}" }
web-agent-cmd_model_none = Ingen modell er valgt for øyeblikket.
web-agent-cmd_model_available = { "Tilgjengelige modeller: {models}" }
web-agent-cmd_model_unknown = { "Ukjent modell: {model}. Tilgjengelige modeller: {models}" }
web-agent-cmd_model_switching = { "Bytter til modell: {model}…" }
web-agent-cmd_model_busy = Et modellbytte pågår allerede. Vennligst vent til det er ferdig.
web-agent-cmd_model_failed = { "Kunne ikke bytte til modell: {model}." }
web-agent-cmd_help_escape = Tips: For å sende en melding som starter med /, skriv // i stedet (f.eks. sender //foo /foo).
web-agent-cmd_hint_title = Kommandoer

# Tools
web-tools-title = Tilgjengelige verktøy
web-tools-name = Navn
web-tools-search = Søk etter verktøy...
web-tools-empty = Ingen verktøy tilgjengelig.
web-tools-agent_tools = Agentverktøy
web-tools-cli_tools = CLI-verktøy
web-tools-parameter_schema = Parameterskjema
web-tools-path = Sti
web-tools-version = Versjon
web-tools-category = Kategori
web-tools-load_error = Kunne ikke laste verktøy

# Cron
web-cron-scheduled_tasks = Planlagte oppgaver
web-cron-add_job = Legg til jobb
web-cron-add_modal_title = Legg til Cron-jobb
web-cron-delete = Slett
web-cron-name = Navn
web-cron-name_optional = Navn (valgfritt)
web-cron-command = Kommando
web-cron-command_required = Kommando
web-cron-schedule_required = Tidsplan
web-cron-next_run = Neste kjøring
web-cron-last_status = Siste status
web-cron-enabled = Aktivert
web-cron-enabled_status = Aktivert
web-cron-disabled_status = Deaktivert
web-cron-empty = Ingen planlagte jobber.
web-cron-confirm_delete = Er du sikker på at du vil slette denne jobben?
web-cron-load_error = Kunne ikke laste Cron-jobber
web-cron-validation_error = Tidsplan og kommando er påkrevd.
web-cron-add_error = Kunne ikke legge til jobb
web-cron-delete_error = Kunne ikke slette jobb
web-cron-cancel = Avbryt
web-cron-adding = Legger til...
web-cron-id = ID
web-cron-actions = Handlinger
web-cron-loading_run_history = Laster kjørehistorikk...
web-cron-load_run_history_error = Kunne ikke laste kjørehistorikk
web-cron-no_runs = Ingen kjøringer registrert ennå.
web-cron-recent_runs = Siste kjøringer
web-cron-yes = Ja
web-cron-no = Nei
web-cron-edit = Rediger
web-cron-edit_modal_title = Rediger Cron-jobb
web-cron-edit_error = Kunne ikke oppdatere jobb
web-cron-saving = Lagrer...
web-cron-save = Lagre
web-cron-job_type = Jobbtype
web-cron-job_type_shell = Shell
web-cron-job_type_agent = Agent
web-cron-prompt_required = Ledetekst
web-cron-prompt_placeholder = f.eks. Oppsummer de nyeste systemloggene
web-cron-prompt_required_error = Ledetekst er påkrevd for agent-jobber.
web-cron-command_required_error = Kommando er påkrevd for shell-jobber.
web-cron-model_optional = Modell (valgfri)
web-cron-model_placeholder = f.eks. gpt-4o (bruker standard hvis tom)
web-cron-session_target = Sesjonsmål
web-cron-session_isolated = Isolert
web-cron-session_main = Hoved
web-cron-allowed_tools_optional = Tillatte Verktøy (valgfri)
web-cron-uses_memory = Bruk Minne
web-cron-uses_memory_help = Aktiver minne tilgang for denne cron-jobben (standard: aktivert)
web-cron-trigger = Kjør nå
web-cron-trigger_error = Kunne ikke utløse jobb
web-cron-dismiss = Lukk

# Integrations
web-integrations-title = Integrasjoner
web-integrations-empty = Ingen integrasjoner funnet.
web-integrations-load_error = Kunne ikke laste integrasjoner
web-integrations-status_active = Aktiv
web-integrations-status_available = Tilgjengelig

# Config

# Logs
web-logs-title = Sanntidslogger
web-logs-pause = Pause
web-logs-resume = Fortsett
web-logs-events = hendelser

# Doctor
web-doctor-diagnostics_title = Diagnostikk
web-doctor-run_diagnostics = Kjør diagnostikk
web-doctor-running_btn = Kjører...
web-doctor-running_desc = Kjører diagnostikk...
web-doctor-running_hint = Dette kan ta noen sekunder.
web-doctor-issues_found = Problemer funnet
web-doctor-warnings_summary = Advarsler
web-doctor-all_clear = Alt i orden
web-doctor-system_diagnostics = Systemdiagnostikk
web-doctor-empty_hint = Klikk "Kjør diagnostikk" for å sjekke ZeroClaw-installasjonen din.

# Auth / Pairing
web-auth-logout = Logg ut

# Dashboard sign-in
web-auth-signin-with = { "Logg inn med {provider}" }
web-auth-signin-redirecting = Videresender…
web-auth-signin-or_pair = eller par denne nettleseren
web-auth-signin-signed_out_note = { "Du er logget ut av ZeroClaw. Du kan fortsatt være logget inn hos {provider}." }
web-auth-signin-session_ended = Økten din er avsluttet. Logg inn på nytt for å fortsette.
web-auth-signin-pairing_status_host = Skriv inn paringskoden fra gateway-verten
web-auth-signin-pairing_status_checking = Kontrollerer paringsstatus…
web-auth-signin-pairing_status_ready = Paringskoden din — klikk på Par for å koble til
web-auth-signin-pairing_recovery = { "Før denne nettleseren kan pares, må du generere en kode på maskinen som kjører gatewayen. Kjør: {command}" }
web-auth-sign_out = Logg ut
web-auth-sign_out_failed = Kunne ikke logge ut. Sjekk tilkoblingen og prøv igjen.
web-auth-account-menu = Konto
web-auth-account-signed_in_with = { "Logget inn med {provider}" }
web-auth-account-admin = Administrator
web-auth-account-sign_out_note = { "Logger deg bare ut av ZeroClaw, ikke av {provider}." }
web-auth-reauth-expiring = Innloggingen din utløper om mindre enn 2 minutter.
web-auth-reauth-sign_in_again = Logg inn på nytt
web-auth-reauth-title = Innloggingen din er utløpt
web-auth-reauth-body = { "Logg inn på nytt med {provider} for å fortsette. Denne siden og det du skrev, blir værende som de er." }
web-auth-reauth-waiting = Fullfør innloggingen i vinduet som ble åpnet.
web-auth-reauth-check_again = Sjekk igjen
web-auth-reauth-popup_blocked = Nettleseren blokkerte innloggingsvinduet. Tillat popup-vinduer for dette nettstedet og prøv igjen, eller fortsett i denne fanen (ulagrede endringer på denne siden kan gå tapt).
web-auth-reauth-continue_here = Fortsett i denne fanen
web-auth-not_available = Ikke tilgjengelig for kontoen din
web-auth-not_available_body = Kontoen din har ikke tilgang til denne siden. Spør en administrator hvis du trenger den.
web-auth-not_available_pairing = Denne siden krever en paret nettleser. Den er ikke tilgjengelig når du logger inn med en leverandør.
web-agents_list-available_description = Agenter du kan chatte med.
web-agents_list-available_empty = Ingen agenter er tilgjengelige for kontoen din.
web-agent-availability_load_failed = Kunne ikke kontrollere om kontoen din kan bruke denne agenten.
web-agent-conversation_limit = Alle samtalene dine er åpne i andre faner eller ruter. Lukk én, og prøv igjen.
web-agent-conversation_ended = Denne samtalen er avsluttet. Meldingene blir værende her; send en melding for å starte en ny samtale.
web-agent-conversation_ends_with_page = Denne samtalen avsluttes når du forlater eller laster inn siden på nytt, eller logger ut.
web-agent-ready_status = Klar
web-agent-conversation_started_over = Denne samtalen har startet på nytt. Agenten har ikke lenger de tidligere meldingene.

# Common
web-common-loading = Laster...
web-common-retry = Prøv igjen
web-common-cancel = Avbryt
web-common-confirm = Bekreft
web-common-save = Lagre
web-common-delete = Slett
web-common-edit = Rediger
web-common-close = Lukk
web-common-refresh = Oppdater
web-common-back = Tilbake
web-common-name = Navn
web-common-status = Status

# Dashboard
web-dashboard-since_last_restart = Siden siste omstart
web-dashboard-cost_overview = Kostnadsoversikt
web-dashboard-filter_active = Aktive
web-dashboard-filter_all = Alle
web-dashboard-no_active_channels = Ingen aktive kanaler
web-dashboard-component_health = Komponenthelse
web-dashboard-load_error = Kunne ikke laste dashbordet
web-dashboard-session_label = Sesjon
web-dashboard-daily_label = Daglig
web-dashboard-monthly_label = Månedlig
web-dashboard-total_tokens_label = Totale Token
web-dashboard-requests_label = Forespørsler
web-dashboard-no_channels = Ingen kanaler konfigurert
web-dashboard-active = Aktiv
web-dashboard-inactive = Inaktiv
web-dashboard-no_components = Ingen komponenter rapporterer
web-dashboard-restarts = Omstarter
web-dashboard-tab_overview = Oversikt
web-dashboard-tab_sessions = Sesjoner
web-dashboard-tab_channels = Kanaler
web-dashboard-sessions_title = Aktive sesjoner
web-dashboard-no_sessions = Ingen aktive sesjoner
web-dashboard-no_channels_detail = Ingen kanaldetaljer tilgjengelig
web-dashboard-loading_sessions = Laster sesjoner...
web-dashboard-loading_channels = Laster kanaler...
web-dashboard-load_sessions_error = Kunne ikke laste sesjoner
web-dashboard-load_channels_error = Kunne ikke laste kanaler

# Settings
web-settings-title = Innstillinger
web-settings-tab-appearance = Utseende
web-settings-tab-typography = Typografi
web-settings-appearance = Utseende
web-settings-typography = Typografi
web-settings-fontUi = UI-skrifttype
web-settings-fontMono = Kodeskrifttype
web-settings-fontSize = UI-skriftstørrelse
web-settings-fontMonoSize = Kodeskriftstørrelse
web-settings-preview = Forhåndsvisning
web-settings-previewText = Den raske brune reven hopper over den late hunden.
web-settings-language = Språk

# Theme
web-theme-mode = Temamodus
web-theme-accent = Aksentfarge
web-theme-system = System
web-theme-dark = Mørk
web-theme-light = Lys
web-theme-oled = OLED Svart
