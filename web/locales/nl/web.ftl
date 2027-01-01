### Dashboard translations. English provides the fallback for missing entries.

web-voice-sample_text = Hallo. Dit is een voorbeeld van de geselecteerde stem.
web-sidebar-update_available = Update beschikbaar
web-upgrade-title = Upgraden
web-upgrade-current = Huidige
web-upgrade-latest = Nieuwste
web-upgrade-up_to_date = Je hebt de nieuwste versie.
web-upgrade-notes = Releaseopmerkingen
web-upgrade-check_failed = Kon niet op updates controleren
web-upgrade-open_release = Release bekijken
web-upgrade-close = Sluiten
web-upgrade-checking = Op updates controleren…
web-upgrade-do_upgrade = Nu upgraden
web-upgrade-confirm = Upgrade bevestigen
web-upgrade-cancel = Annuleren
web-upgrade-confirm_body = Dit downloadt en vervangt het draaiende binary-bestand. De vorige versie wordt geback-upt. Je moet de service opnieuw starten om het toe te passen (of automatische herstart onder een supervisor inschakelen).
web-upgrade-auto_restart = Automatisch opnieuw starten na upgrade
web-upgrade-self_respawn_note = Geen supervisor hier — de daemon herstart zichzelf. Als de nieuwe versie niet start, blijft de service uit (herstel vanuit de .bak-back-up).
web-upgrade-manual_note = Start na de upgrade de service opnieuw om het toe te passen:
web-upgrade-upgrading = Upgraden…
web-upgrade-restarting = Service opnieuw starten…
web-upgrade-log = Logboek
web-upgrade-done = Upgrade voltooid
web-upgrade-now_running = draait nu
web-upgrade-restart_to_apply = Opnieuw starten om toe te passen:
web-upgrade-failed = Upgrade mislukt
web-upgrade-disabled = Zelf-upgrade is uitgeschakeld op deze gateway (stel gateway.allow_self_upgrade in).
web-upgrade-checks_disabled = Automatische update-controles zijn uitgeschakeld (stel gateway.check_updates in).
web-upgrade-recheck = Opnieuw controleren
web-upgrade-restart_waiting = Wachten tot het nieuwe proces weer online is
web-upgrade-restart_elapsed = Verstreken
web-upgrade-reloading = Dashboard wordt opnieuw geladen…
web-upgrade-phase-preflight = Voorcontrole
web-upgrade-phase-download = Downloaden
web-upgrade-phase-backup = Back-up
web-upgrade-phase-verify = Verificatie
web-upgrade-phase-swap = Vervangen
web-upgrade-phase-cleanup = Opschonen

# Navigation
web-nav-dashboard = Dashboard
web-nav-agent = Agent
web-nav-agents = Agent
web-nav-tools = Gereedschappen
web-nav-cron = Geplande taken
web-nav-integrations = Integraties
web-nav-skills = Vaardigheden
web-nav-memory = Geheugen
web-nav-config = Config
web-nav-logs = Logboeken
web-nav-doctor = Diagnose
web-nav-canvas = Canvas
web-nav-acp = ACP

# Dashboard
web-dashboard-uptime = Uptime
web-dashboard-gateway_port = Gatewaypoort
web-dashboard-channels = Kanalen
web-dashboard-health = Gezondheid

# Agent / Chat
web-agent-send = Verzenden
web-agent-start_conversation = Stuur een bericht om het gesprek te starten
web-agent-type_message = Typ een bericht...
web-agent-connecting = Verbinden...
web-agent-connection_error = Verbindingsfout. Probeert opnieuw te verbinden...
web-agent-tool_call_prefix = [Gereedschapsaanroep]
web-agent-tool_result_prefix = [Gereedschapsresultaat]
web-agent-error_prefix = [Fout]
web-agent-unknown_error = Onbekende fout
web-agent-send_error = Bericht verzenden mislukt. Probeer het opnieuw.
web-agent-copy_message = Bericht kopiëren
web-agent-connected_status = Verbonden
web-agent-disconnected_status = Niet verbonden

# Slash commands
web-agent-cmd_unknown = { "Onbekend commando: {cmd}. Typ /help om beschikbare commando's te zien." }
web-agent-cmd_help_header = Beschikbare commando's:
web-agent-cmd_help_help = toon deze lijst met commando's
web-agent-cmd_help_clear = wis het gesprek
web-agent-cmd_help_model = toon of wijzig het actieve model
web-agent-cmd_cleared = Gesprek gewist.
web-agent-cmd_model_current = { "Huidig model: {model}" }
web-agent-cmd_model_none = Er is momenteel geen model geselecteerd.
web-agent-cmd_model_available = { "Beschikbare modellen: {models}" }
web-agent-cmd_model_unknown = { "Onbekend model: {model}. Beschikbare modellen: {models}" }
web-agent-cmd_model_switching = { "Overschakelen naar model: {model}…" }
web-agent-cmd_model_busy = Een modelwissel is al bezig. Wacht tot deze is voltooid.
web-agent-cmd_model_failed = { "Kon niet overschakelen naar model: {model}." }
web-agent-cmd_help_escape = Tip: om een bericht te verzenden dat begint met /, typ in plaats daarvan // (bijv. //foo verzendt /foo).
web-agent-cmd_hint_title = Commando's

# Tools
web-tools-title = Beschikbare gereedschappen
web-tools-name = Naam
web-tools-search = Gereedschappen zoeken...
web-tools-empty = Geen gereedschappen beschikbaar.
web-tools-agent_tools = Agentgereedschappen
web-tools-cli_tools = CLI-gereedschappen
web-tools-parameter_schema = Parameterschema
web-tools-path = Pad
web-tools-version = Versie
web-tools-category = Categorie
web-tools-load_error = Kan gereedschappen niet laden

# Cron
web-cron-scheduled_tasks = Geplande taken
web-cron-add_job = Taak toevoegen
web-cron-add_modal_title = Cron-taak toevoegen
web-cron-delete = Verwijderen
web-cron-name = Naam
web-cron-name_optional = Naam (optioneel)
web-cron-command = Opdracht
web-cron-command_required = Opdracht
web-cron-schedule_required = Planning
web-cron-next_run = Volgende uitvoering
web-cron-last_status = Laatste status
web-cron-enabled = Ingeschakeld
web-cron-enabled_status = Ingeschakeld
web-cron-disabled_status = Uitgeschakeld
web-cron-empty = Geen geplande taken.
web-cron-confirm_delete = Weet u zeker dat u deze taak wilt verwijderen?
web-cron-load_error = Kan Cron-taken niet laden
web-cron-validation_error = Planning en opdracht zijn verplicht.
web-cron-add_error = Kan taak niet toevoegen
web-cron-delete_error = Kan taak niet verwijderen
web-cron-cancel = Annuleren
web-cron-adding = Toevoegen...
web-cron-id = ID
web-cron-actions = Acties
web-cron-loading_run_history = Uitvoeringsgeschiedenis laden...
web-cron-load_run_history_error = Kan uitvoeringsgeschiedenis niet laden
web-cron-no_runs = Nog geen uitvoeringen geregistreerd.
web-cron-recent_runs = Recente uitvoeringen
web-cron-yes = Ja
web-cron-no = Nee
web-cron-edit = Bewerken
web-cron-edit_modal_title = Cron-taak bewerken
web-cron-edit_error = Kan taak niet bijwerken
web-cron-saving = Opslaan...
web-cron-save = Opslaan
web-cron-job_type = Taaktype
web-cron-job_type_shell = Shell
web-cron-job_type_agent = Agent
web-cron-prompt_required = Prompt
web-cron-prompt_placeholder = bijv. Vat de nieuwste systeemlogboeken samen
web-cron-prompt_required_error = Prompt is vereist voor agent-taken.
web-cron-command_required_error = Commando is vereist voor shell-taken.
web-cron-model_optional = Model (optioneel)
web-cron-model_placeholder = bijv. gpt-4o (gebruikt standaard als leeg)
web-cron-session_target = Sessiedoel
web-cron-session_isolated = Geïsoleerd
web-cron-session_main = Hoofd
web-cron-allowed_tools_optional = Toegestane Hulpmiddelen (optioneel)
web-cron-uses_memory = Gebruik Geheugen
web-cron-uses_memory_help = Schakel geheugentoegang in voor deze cron-taak (standaard: ingeschakeld)
web-cron-trigger = Nu uitvoeren
web-cron-trigger_error = Taak uitvoeren mislukt
web-cron-dismiss = Sluiten

# Integrations
web-integrations-title = Integraties
web-integrations-empty = Geen integraties gevonden.
web-integrations-load_error = Kan integraties niet laden
web-integrations-status_active = Actief
web-integrations-status_available = Beschikbaar

# Config

# Logs
web-logs-title = Live logboeken
web-logs-pause = Pauzeren
web-logs-resume = Hervatten
web-logs-events = gebeurtenissen

# Doctor
web-doctor-diagnostics_title = Diagnostiek
web-doctor-run_diagnostics = Diagnostiek uitvoeren
web-doctor-running_btn = Uitvoeren...
web-doctor-running_desc = Diagnostiek uitvoeren...
web-doctor-running_hint = Dit kan enkele seconden duren.
web-doctor-issues_found = Problemen gevonden
web-doctor-warnings_summary = Waarschuwingen
web-doctor-all_clear = Alles in orde
web-doctor-system_diagnostics = Systeemdiagnostiek
web-doctor-empty_hint = Klik op "Diagnostiek uitvoeren" om uw ZeroClaw-installatie te controleren.

# Auth / Pairing
web-auth-logout = Uitloggen

# Dashboard sign-in
web-auth-signin-with = { "Aanmelden met {provider}" }
web-auth-signin-redirecting = Doorsturen…
web-auth-signin-or_pair = of koppel deze browser
web-auth-signin-signed_out_note = { "U bent afgemeld bij ZeroClaw. Mogelijk bent u nog aangemeld bij {provider}." }
web-auth-signin-session_ended = Uw sessie is beëindigd. Meld u opnieuw aan om door te gaan.
web-auth-signin-pairing_status_host = Voer de koppelingscode van de gateway-host in
web-auth-signin-pairing_status_checking = Koppelstatus controleren…
web-auth-signin-pairing_status_ready = Je koppelingscode — klik op Koppelen om te verbinden
web-auth-signin-pairing_recovery = { "Voordat deze browser kan worden gekoppeld, genereer je een code op de machine waarop de gateway draait. Voer uit: {command}" }
web-auth-sign_out = Afmelden
web-auth-sign_out_failed = Afmelden is mislukt. Controleer uw verbinding en probeer het opnieuw.
web-auth-account-menu = Account
web-auth-account-signed_in_with = { "Aangemeld met {provider}" }
web-auth-account-admin = Beheerder
web-auth-account-sign_out_note = { "Meldt u alleen af bij ZeroClaw, niet bij {provider}." }
web-auth-reauth-expiring = Uw aanmelding verloopt over minder dan 2 minuten.
web-auth-reauth-sign_in_again = Opnieuw aanmelden
web-auth-reauth-title = Uw aanmelding is verlopen
web-auth-reauth-body = { "Meld u opnieuw aan met {provider} om door te gaan. Deze pagina en wat u aan het typen was, blijven zoals ze zijn." }
web-auth-reauth-waiting = Rond het aanmelden af in het venster dat is geopend.
web-auth-reauth-check_again = Opnieuw controleren
web-auth-reauth-popup_blocked = Uw browser heeft het aanmeldvenster geblokkeerd. Sta pop-ups toe voor deze site en probeer het opnieuw, of ga verder in dit tabblad (niet-opgeslagen wijzigingen op deze pagina kunnen verloren gaan).
web-auth-reauth-continue_here = Doorgaan in dit tabblad
web-auth-not_available = Niet beschikbaar voor uw account
web-auth-not_available_body = Uw account heeft geen toegang tot deze pagina. Vraag het een beheerder als u deze nodig hebt.
web-auth-not_available_pairing = Voor deze pagina is een gekoppelde browser nodig. Deze is niet beschikbaar wanneer u zich aanmeldt via een provider.
web-agents_list-available_description = Agents waarmee u kunt chatten.
web-agents_list-available_empty = Er zijn geen agents beschikbaar voor uw account.
web-agent-availability_load_failed = Kan niet controleren of uw account deze agent kan gebruiken.
web-agent-conversation_limit = Al uw gesprekken zijn geopend in andere tabbladen of deelvensters. Sluit er een en probeer het opnieuw.
web-agent-conversation_ended = Dit gesprek is beëindigd. De berichten blijven hier staan; stuur een bericht om een nieuw gesprek te beginnen.
web-agent-conversation_ends_with_page = Dit gesprek eindigt wanneer u deze pagina verlaat of opnieuw laadt, of zich afmeldt.
web-agent-ready_status = Gereed
web-agent-conversation_started_over = Dit gesprek is opnieuw begonnen. De agent heeft de eerdere berichten niet meer.

# Common
web-common-loading = Laden...
web-common-retry = Opnieuw proberen
web-common-cancel = Annuleren
web-common-confirm = Bevestigen
web-common-save = Opslaan
web-common-delete = Verwijderen
web-common-edit = Bewerken
web-common-close = Sluiten
web-common-refresh = Vernieuwen
web-common-back = Terug
web-common-name = Naam
web-common-status = Status

# Dashboard
web-dashboard-since_last_restart = Sinds laatste herstart
web-dashboard-cost_overview = Kostenoverzicht
web-dashboard-filter_active = Actief
web-dashboard-filter_all = Alle
web-dashboard-no_active_channels = Geen actieve kanalen
web-dashboard-component_health = Componentgezondheid
web-dashboard-load_error = Kan dashboard niet laden
web-dashboard-session_label = Sessie
web-dashboard-daily_label = Dagelijks
web-dashboard-monthly_label = Maandelijks
web-dashboard-total_tokens_label = Totale Token
web-dashboard-requests_label = Verzoeken
web-dashboard-no_channels = Geen kanalen geconfigureerd
web-dashboard-active = Actief
web-dashboard-inactive = Inactief
web-dashboard-no_components = Geen componenten rapporteren
web-dashboard-restarts = Herstarts
web-dashboard-tab_overview = Overzicht
web-dashboard-tab_sessions = Sessies
web-dashboard-tab_channels = Kanalen
web-dashboard-sessions_title = Actieve sessies
web-dashboard-no_sessions = Geen actieve sessies
web-dashboard-no_channels_detail = Geen kanaaldetails beschikbaar
web-dashboard-loading_sessions = Sessies laden...
web-dashboard-loading_channels = Kanalen laden...
web-dashboard-load_sessions_error = Kan sessies niet laden
web-dashboard-load_channels_error = Kan kanalen niet laden

# Settings
web-settings-title = Instellingen
web-settings-tab-appearance = Uiterlijk
web-settings-tab-typography = Typografie
web-settings-appearance = Uiterlijk
web-settings-typography = Typografie
web-settings-fontUi = UI-lettertype
web-settings-fontMono = Codelettertype
web-settings-fontSize = UI-lettergrootte
web-settings-fontMonoSize = Codelettergrootte
web-settings-preview = Voorbeeld
web-settings-previewText = De snelle bruine vos springt over de luie hond.
web-settings-language = Taal

# Theme
web-theme-mode = Themamodus
web-theme-accent = Accentkleur
web-theme-system = Systeem
web-theme-dark = Donker
web-theme-light = Licht
web-theme-oled = OLED Zwart
