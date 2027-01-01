### Dashboard translations. English provides the fallback for missing entries.

web-voice-sample_text = Hej. Det här är ett prov på den valda rösten.
web-sidebar-update_available = Uppdatering tillgänglig
web-upgrade-title = Uppgradera
web-upgrade-current = Nuvarande
web-upgrade-latest = Senaste
web-upgrade-up_to_date = Du har den senaste versionen.
web-upgrade-notes = Versionsinformation
web-upgrade-check_failed = Kunde inte söka efter uppdateringar
web-upgrade-open_release = Visa version
web-upgrade-close = Stäng
web-upgrade-checking = Söker efter uppdateringar…
web-upgrade-do_upgrade = Uppgradera nu
web-upgrade-confirm = Bekräfta uppgradering
web-upgrade-cancel = Avbryt
web-upgrade-confirm_body = Detta laddar ner och ersätter den körande binärfilen. Den föregående versionen säkerhetskopieras. Du måste starta om tjänsten för att tillämpa den (eller aktivera automatisk omstart under en övervakare).
web-upgrade-auto_restart = Starta om automatiskt efter uppgradering
web-upgrade-self_respawn_note = Ingen övervakare här — daemonen startar om sig själv. Om den nya versionen inte startar förblir tjänsten nere (återställ från .bak-säkerhetskopian).
web-upgrade-manual_note = Efter uppgraderingen, starta om tjänsten för att tillämpa den:
web-upgrade-upgrading = Uppgraderar…
web-upgrade-restarting = Startar om tjänsten…
web-upgrade-log = Logg
web-upgrade-done = Uppgradering klar
web-upgrade-now_running = körs nu
web-upgrade-restart_to_apply = Starta om för att tillämpa:
web-upgrade-failed = Uppgraderingen misslyckades
web-upgrade-disabled = Självuppgradering är inaktiverad på denna gateway (ställ in gateway.allow_self_upgrade).
web-upgrade-checks_disabled = Automatiska uppdateringskontroller är inaktiverade (ställ in gateway.check_updates).
web-upgrade-recheck = Kontrollera igen
web-upgrade-restart_waiting = Väntar på att den nya processen kommer tillbaka
web-upgrade-restart_elapsed = Förflutet
web-upgrade-reloading = Läser in instrumentpanelen igen…
web-upgrade-phase-preflight = Förkontroll
web-upgrade-phase-download = Nedladdning
web-upgrade-phase-backup = Säkerhetskopia
web-upgrade-phase-verify = Verifiering
web-upgrade-phase-swap = Byte
web-upgrade-phase-cleanup = Rensning

# Navigation
web-nav-dashboard = Instrumentpanel
web-nav-agent = Agent
web-nav-agents = Agent
web-nav-tools = Verktyg
web-nav-cron = Schemalagda jobb
web-nav-integrations = Integrationer
web-nav-skills = Färdigheter
web-nav-memory = Minne
web-nav-config = Config
web-nav-logs = Loggar
web-nav-doctor = Diagnostik
web-nav-canvas = Canvas
web-nav-acp = ACP

# Dashboard
web-dashboard-uptime = Drifttid
web-dashboard-gateway_port = Gateway-port
web-dashboard-channels = Kanaler
web-dashboard-health = Hälsa

# Agent / Chat
web-agent-send = Skicka
web-agent-start_conversation = Skicka ett meddelande för att starta konversationen
web-agent-type_message = Skriv ett meddelande...
web-agent-connecting = Ansluter...
web-agent-connection_error = Anslutningsfel. Försöker återansluta...
web-agent-tool_call_prefix = [Verktygsanrop]
web-agent-tool_result_prefix = [Verktygsresultat]
web-agent-error_prefix = [Fel]
web-agent-unknown_error = Okänt fel
web-agent-send_error = Kunde inte skicka meddelandet. Försök igen.
web-agent-copy_message = Kopiera meddelande
web-agent-connected_status = Ansluten
web-agent-disconnected_status = Frånkopplad

# Slash commands
web-agent-cmd_unknown = { "Okänt kommando: {cmd}. Skriv /help för att se tillgängliga kommandon." }
web-agent-cmd_help_header = Tillgängliga kommandon:
web-agent-cmd_help_help = visa denna kommandolista
web-agent-cmd_help_clear = rensa konversationen
web-agent-cmd_help_model = visa eller byt aktiv modell
web-agent-cmd_cleared = Konversation rensad.
web-agent-cmd_model_current = { "Nuvarande modell: {model}" }
web-agent-cmd_model_none = Ingen modell är vald för tillfället.
web-agent-cmd_model_available = { "Tillgängliga modeller: {models}" }
web-agent-cmd_model_unknown = { "Okänd modell: {model}. Tillgängliga modeller: {models}" }
web-agent-cmd_model_switching = { "Byter till modell: {model}…" }
web-agent-cmd_model_busy = Ett modellbyte pågår redan. Vänligen vänta tills det är klart.
web-agent-cmd_model_failed = { "Det gick inte att byta till modell: {model}." }
web-agent-cmd_help_escape = Tips: för att skicka ett meddelande som börjar med /, skriv // istället (t.ex. skickar //foo /foo).
web-agent-cmd_hint_title = Kommandon

# Tools
web-tools-title = Tillgängliga verktyg
web-tools-name = Namn
web-tools-search = Sök verktyg...
web-tools-empty = Inga verktyg tillgängliga.
web-tools-agent_tools = Agentverktyg
web-tools-cli_tools = CLI-verktyg
web-tools-parameter_schema = Parameterschema
web-tools-path = Sökväg
web-tools-version = Version
web-tools-category = Kategori
web-tools-load_error = Kunde inte ladda verktyg

# Cron
web-cron-scheduled_tasks = Schemalagda uppgifter
web-cron-add_job = Lägg till jobb
web-cron-add_modal_title = Lägg till Cron-jobb
web-cron-delete = Ta bort
web-cron-name = Namn
web-cron-name_optional = Namn (valfritt)
web-cron-command = Kommando
web-cron-command_required = Kommando
web-cron-schedule_required = Schema
web-cron-next_run = Nästa körning
web-cron-last_status = Senaste status
web-cron-enabled = Aktiverad
web-cron-enabled_status = Aktiverad
web-cron-disabled_status = Inaktiverad
web-cron-empty = Inga schemalagda jobb.
web-cron-confirm_delete = Är du säker på att du vill ta bort detta jobb?
web-cron-load_error = Kunde inte ladda Cron-jobb
web-cron-validation_error = Schema och kommando krävs.
web-cron-add_error = Kunde inte lägga till jobb
web-cron-delete_error = Kunde inte ta bort jobb
web-cron-cancel = Avbryt
web-cron-adding = Lägger till...
web-cron-id = ID
web-cron-actions = Åtgärder
web-cron-loading_run_history = Laddar körhistorik...
web-cron-load_run_history_error = Kunde inte ladda körhistorik
web-cron-no_runs = Inga körningar registrerade ännu.
web-cron-recent_runs = Senaste körningar
web-cron-yes = Ja
web-cron-no = Nej
web-cron-edit = Redigera
web-cron-edit_modal_title = Redigera Cron-jobb
web-cron-edit_error = Kunde inte uppdatera jobb
web-cron-saving = Sparar...
web-cron-save = Spara
web-cron-job_type = Jobbtyp
web-cron-job_type_shell = Shell
web-cron-job_type_agent = Agent
web-cron-prompt_required = Prompt
web-cron-prompt_placeholder = t.ex. Sammanfatta de senaste systemloggarna
web-cron-prompt_required_error = Prompt krävs för agentjobb.
web-cron-command_required_error = Kommando krävs för shell-jobb.
web-cron-model_optional = Modell (valfri)
web-cron-model_placeholder = t.ex. gpt-4o (använder standard om tom)
web-cron-session_target = Sessionsmål
web-cron-session_isolated = Isolerad
web-cron-session_main = Huvud
web-cron-allowed_tools_optional = Tillåtna Verktyg (valfri)
web-cron-uses_memory = Använd Minne
web-cron-uses_memory_help = Aktivera minnesåtkomst för detta cron-jobb (standard: aktiverat)
web-cron-trigger = Kör nu
web-cron-trigger_error = Kunde inte starta jobb
web-cron-dismiss = Stäng

# Integrations
web-integrations-title = Integrationer
web-integrations-empty = Inga integrationer hittades.
web-integrations-load_error = Kunde inte ladda integrationer
web-integrations-status_active = Aktiv
web-integrations-status_available = Tillgänglig

# Config

# Logs
web-logs-title = Realtidsloggar
web-logs-pause = Pausa
web-logs-resume = Återuppta
web-logs-events = händelser

# Doctor
web-doctor-diagnostics_title = Diagnostik
web-doctor-run_diagnostics = Kör diagnostik
web-doctor-running_btn = Kör...
web-doctor-running_desc = Kör diagnostik...
web-doctor-running_hint = Detta kan ta några sekunder.
web-doctor-issues_found = Problem hittade
web-doctor-warnings_summary = Varningar
web-doctor-all_clear = Allt klart
web-doctor-system_diagnostics = Systemdiagnostik
web-doctor-empty_hint = Klicka på "Kör diagnostik" för att kontrollera din ZeroClaw-installation.

# Auth / Pairing
web-auth-logout = Logga ut

# Dashboard sign-in
web-auth-signin-with = { "Logga in med {provider}" }
web-auth-signin-redirecting = Omdirigerar…
web-auth-signin-or_pair = eller parkoppla den här webbläsaren
web-auth-signin-signed_out_note = { "Du är utloggad från ZeroClaw. Du kan fortfarande vara inloggad hos {provider}." }
web-auth-signin-session_ended = Din session har avslutats. Logga in igen för att fortsätta.
web-auth-signin-pairing_status_host = Ange parkopplingskoden från gatewayvärden
web-auth-signin-pairing_status_checking = Kontrollerar parkopplingsstatus…
web-auth-signin-pairing_status_ready = Din parkopplingskod — klicka på Parkoppla för att ansluta
web-auth-signin-pairing_recovery = { "Innan den här webbläsaren kan parkopplas behöver du generera en kod på maskinen som kör gatewayen. Kör: {command}" }
web-auth-sign_out = Logga ut
web-auth-sign_out_failed = Det gick inte att logga ut. Kontrollera anslutningen och försök igen.
web-auth-account-menu = Konto
web-auth-account-signed_in_with = { "Inloggad med {provider}" }
web-auth-account-admin = Administratör
web-auth-account-sign_out_note = { "Loggar bara ut dig från ZeroClaw, inte från {provider}." }
web-auth-reauth-expiring = Din inloggning går ut om mindre än 2 minuter.
web-auth-reauth-sign_in_again = Logga in igen
web-auth-reauth-title = Din inloggning har gått ut
web-auth-reauth-body = { "Logga in igen med {provider} för att fortsätta. Den här sidan och det du skrev finns kvar som de är." }
web-auth-reauth-waiting = Slutför inloggningen i fönstret som öppnades.
web-auth-reauth-check_again = Kontrollera igen
web-auth-reauth-popup_blocked = Webbläsaren blockerade inloggningsfönstret. Tillåt popup-fönster för den här webbplatsen och försök igen, eller fortsätt i den här fliken (osparade ändringar på sidan kan gå förlorade).
web-auth-reauth-continue_here = Fortsätt i den här fliken
web-auth-not_available = Inte tillgängligt för ditt konto
web-auth-not_available_body = Ditt konto har inte åtkomst till den här sidan. Fråga en administratör om du behöver den.
web-auth-not_available_pairing = Den här sidan kräver en parkopplad webbläsare. Den är inte tillgänglig när du loggar in via en leverantör.
web-agents_list-available_description = Agenter du kan chatta med.
web-agents_list-available_empty = Det finns inga agenter tillgängliga för ditt konto.
web-agent-availability_load_failed = Det gick inte att kontrollera om ditt konto kan använda den här agenten.
web-agent-conversation_limit = Alla dina konversationer är öppna i andra flikar eller fönster. Stäng en och försök igen.
web-agent-conversation_ended = Den här konversationen har avslutats. Dess meddelanden finns kvar här; skicka ett meddelande för att starta en ny konversation.
web-agent-conversation_ends_with_page = Den här konversationen avslutas när du lämnar eller läser in sidan igen, eller loggar ut.
web-agent-ready_status = Redo
web-agent-conversation_started_over = Den här konversationen har börjat om. Agenten har inte längre de tidigare meddelandena.

# Common
web-common-loading = Laddar...
web-common-retry = Försök igen
web-common-cancel = Avbryt
web-common-confirm = Bekräfta
web-common-save = Spara
web-common-delete = Ta bort
web-common-edit = Redigera
web-common-close = Stäng
web-common-refresh = Uppdatera
web-common-back = Tillbaka
web-common-name = Namn
web-common-status = Status

# Dashboard
web-dashboard-since_last_restart = Sedan senaste omstart
web-dashboard-cost_overview = Kostnadsöversikt
web-dashboard-filter_active = Aktiva
web-dashboard-filter_all = Alla
web-dashboard-no_active_channels = Inga aktiva kanaler
web-dashboard-component_health = Komponenthälsa
web-dashboard-load_error = Kunde inte ladda instrumentpanelen
web-dashboard-session_label = Session
web-dashboard-daily_label = Daglig
web-dashboard-monthly_label = Månadsvis
web-dashboard-total_tokens_label = Totalt antal token
web-dashboard-requests_label = Förfrågningar
web-dashboard-no_channels = Inga kanaler konfigurerade
web-dashboard-active = Aktiv
web-dashboard-inactive = Inaktiv
web-dashboard-no_components = Inga komponenter rapporterar
web-dashboard-restarts = Omstarter
web-dashboard-tab_overview = Översikt
web-dashboard-tab_sessions = Sessioner
web-dashboard-tab_channels = Kanaler
web-dashboard-sessions_title = Aktiva sessioner
web-dashboard-no_sessions = Inga aktiva sessioner
web-dashboard-no_channels_detail = Inga kanaldetaljer tillgängliga
web-dashboard-loading_sessions = Laddar sessioner...
web-dashboard-loading_channels = Laddar kanaler...
web-dashboard-load_sessions_error = Kunde inte ladda sessioner
web-dashboard-load_channels_error = Kunde inte ladda kanaler

# Settings
web-settings-title = Inställningar
web-settings-tab-appearance = Utseende
web-settings-tab-typography = Typografi
web-settings-appearance = Utseende
web-settings-typography = Typografi
web-settings-fontUi = Gränssnittstypsnitt
web-settings-fontMono = Kodtypsnitt
web-settings-fontSize = Gränssnittstypsnittsstorlek
web-settings-fontMonoSize = Kodtypsnittsstorlek
web-settings-preview = Förhandsgranskning
web-settings-previewText = Flygande bäckasiner söka hwila på mjuka tuvor.
web-settings-language = Språk

# Theme
web-theme-mode = Temaläge
web-theme-accent = Accentfärg
web-theme-system = System
web-theme-dark = Mörkt
web-theme-light = Ljust
web-theme-oled = OLED svart
