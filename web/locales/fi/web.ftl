### Dashboard translations. English provides the fallback for missing entries.

web-agent-avatar_upload = Voit myös lähettää työtilaan pienoiskuvan (PNG, JPEG tai WebP). Ota kuva käyttöön tallentamalla asetukset.
web-agent-avatar_failed = Profiilikuvan lataus epäonnistui. Valitse enintään 8 MiB:n PNG-, JPEG- tai WebP-kuva.
web-voice-sample_text = Hei. Tämä on näyte valitusta äänestä.
web-sidebar-update_available = Päivitys saatavilla
web-upgrade-title = Päivitä
web-upgrade-current = Nykyinen
web-upgrade-latest = Uusin
web-upgrade-up_to_date = Sinulla on uusin versio.
web-upgrade-notes = Julkaisutiedot
web-upgrade-check_failed = Päivitysten tarkistus epäonnistui
web-upgrade-open_release = Näytä julkaisu
web-upgrade-close = Sulje
web-upgrade-checking = Tarkistetaan päivityksiä…
web-upgrade-do_upgrade = Päivitä nyt
web-upgrade-confirm = Vahvista päivitys
web-upgrade-cancel = Peruuta
web-upgrade-confirm_body = Tämä lataa ja korvaa käynnissä olevan binäärin. Edellinen versio varmuuskopioidaan. Sinun on käynnistettävä palvelu uudelleen ottaaksesi sen käyttöön (tai ota käyttöön automaattinen uudelleenkäynnistys valvojan alaisuudessa).
web-upgrade-auto_restart = Käynnistä automaattisesti uudelleen päivityksen jälkeen
web-upgrade-self_respawn_note = Täällä ei ole valvojaa — daemon käynnistää itsensä uudelleen. Jos uusi versio ei käynnisty, palvelu jää pois päältä (palauta .bak-varmuuskopiosta).
web-upgrade-manual_note = Käynnistä palvelu päivityksen jälkeen uudelleen ottaaksesi sen käyttöön:
web-upgrade-upgrading = Päivitetään…
web-upgrade-restarting = Käynnistetään palvelua uudelleen…
web-upgrade-log = Loki
web-upgrade-done = Päivitys valmis
web-upgrade-now_running = käynnissä nyt
web-upgrade-restart_to_apply = Käynnistä uudelleen ottaaksesi käyttöön:
web-upgrade-failed = Päivitys epäonnistui
web-upgrade-disabled = Itsepäivitys on poistettu käytöstä tällä yhdyskäytävällä (aseta gateway.allow_self_upgrade).
web-upgrade-checks_disabled = Automaattinen päivitysten tarkistus on poistettu käytöstä (aseta gateway.check_updates).
web-upgrade-recheck = Tarkista uudelleen
web-upgrade-restart_waiting = Odotetaan, että uusi prosessi palaa verkkoon
web-upgrade-restart_elapsed = Kulunut
web-upgrade-reloading = Ladataan koontinäyttöä uudelleen…
web-upgrade-phase-preflight = Esitarkistus
web-upgrade-phase-download = Lataus
web-upgrade-phase-backup = Varmuuskopio
web-upgrade-phase-verify = Vahvistus
web-upgrade-phase-swap = Vaihto
web-upgrade-phase-cleanup = Siivous

# Navigation
web-nav-dashboard = Hallintapaneeli
web-nav-agent = Agentti
web-nav-agents = Agentti
web-nav-tools = Työkalut
web-nav-cron = Ajastetut tehtävät
web-nav-integrations = Integraatiot
web-nav-skills = Taidot
web-nav-memory = Muisti
web-nav-config = Config
web-nav-logs = Lokit
web-nav-doctor = Diagnostiikka
web-nav-canvas = Canvas
web-nav-acp = ACP

# Dashboard
web-dashboard-uptime = Käyttöaika
web-dashboard-gateway_port = Yhdyskäytäväportti
web-dashboard-channels = Kanavat
web-dashboard-health = Kunto

# Agent / Chat
web-agent-send = Lähetä
web-agent-start_conversation = Lähetä viesti aloittaaksesi keskustelun
web-agent-type_message = Kirjoita viesti...
web-agent-connecting = Yhdistetään...
web-agent-connection_error = Yhteysvirhe. Yritetään yhdistää uudelleen...
web-agent-tool_call_prefix = [Työkalukutsu]
web-agent-tool_result_prefix = [Työkalun tulos]
web-agent-error_prefix = [Virhe]
web-agent-unknown_error = Tuntematon virhe
web-agent-send_error = Viestin lähetys epäonnistui. Yritä uudelleen.
web-agent-copy_message = Kopioi viesti
web-agent-connected_status = Yhdistetty
web-agent-disconnected_status = Yhteys katkaistu

# Slash commands
web-agent-cmd_unknown = { "Tuntematon komento: {cmd}. Kirjoita /help nähdäksesi käytettävissä olevat komennot." }
web-agent-cmd_help_header = Käytettävissä olevat komennot:
web-agent-cmd_help_help = näytä tämä komentoluettelo
web-agent-cmd_help_clear = tyhjennä keskustelu
web-agent-cmd_help_model = näytä tai vaihda aktiivinen malli
web-agent-cmd_cleared = Keskustelu tyhjennetty.
web-agent-cmd_model_current = { "Nykyinen malli: {model}" }
web-agent-cmd_model_none = Mitään mallia ei ole valittuna tällä hetkellä.
web-agent-cmd_model_available = { "Käytettävissä olevat mallit: {models}" }
web-agent-cmd_model_unknown = { "Tuntematon malli: {model}. Käytettävissä olevat mallit: {models}" }
web-agent-cmd_model_switching = { "Vaihdetaan malliin: {model}…" }
web-agent-cmd_model_busy = Mallin vaihto on jo käynnissä. Odota, kunnes se on valmis.
web-agent-cmd_model_failed = { "Malliin vaihto epäonnistui: {model}." }
web-agent-cmd_help_escape = Vinkki: Jos haluat lähettää viestin, joka alkaa merkillä /, kirjoita sen sijaan // (esim. //foo lähettää /foo).
web-agent-cmd_hint_title = Komennot

# Tools
web-tools-title = Käytettävissä olevat työkalut
web-tools-name = Nimi
web-tools-search = Hae työkaluja...
web-tools-empty = Ei käytettävissä olevia työkaluja.
web-tools-agent_tools = Agentin työkalut
web-tools-cli_tools = CLI-työkalut
web-tools-parameter_schema = Parametriskeema
web-tools-path = Polku
web-tools-version = Versio
web-tools-category = Kategoria
web-tools-load_error = Työkalujen lataus epäonnistui

# Cron
web-cron-scheduled_tasks = Ajastetut tehtävät
web-cron-add_job = Lisää tehtävä
web-cron-add_modal_title = Lisää Cron-tehtävä
web-cron-delete = Poista
web-cron-name = Nimi
web-cron-name_optional = Nimi (valinnainen)
web-cron-command = Komento
web-cron-command_required = Komento
web-cron-schedule_required = Aikataulu
web-cron-next_run = Seuraava ajo
web-cron-last_status = Viimeisin tila
web-cron-enabled = Käytössä
web-cron-enabled_status = Käytössä
web-cron-disabled_status = Pois käytöstä
web-cron-empty = Ei ajastettuja tehtäviä.
web-cron-confirm_delete = Haluatko varmasti poistaa tämän tehtävän?
web-cron-load_error = Cron-tehtävien lataus epäonnistui
web-cron-validation_error = Aikataulu ja komento ovat pakollisia.
web-cron-add_error = Tehtävän lisäys epäonnistui
web-cron-delete_error = Tehtävän poisto epäonnistui
web-cron-cancel = Peruuta
web-cron-adding = Lisätään...
web-cron-id = ID
web-cron-actions = Toiminnot
web-cron-loading_run_history = Ladataan ajohistoriaa...
web-cron-load_run_history_error = Ajohistorian lataus epäonnistui
web-cron-no_runs = Ei vielä tallennettuja ajoja.
web-cron-recent_runs = Viimeisimmät ajot
web-cron-yes = Kyllä
web-cron-no = Ei
web-cron-edit = Muokkaa
web-cron-edit_modal_title = Muokkaa Cron-tehtävää
web-cron-edit_error = Tehtävän päivitys epäonnistui
web-cron-saving = Tallennetaan...
web-cron-save = Tallenna
web-cron-job_type = Tehtävätyyppi
web-cron-job_type_shell = Shell
web-cron-job_type_agent = Agentti
web-cron-prompt_required = Kehote
web-cron-prompt_placeholder = esim. Tiivistä uusimmat järjestelmälokit
web-cron-prompt_required_error = Kehote vaaditaan agenttitehtäville.
web-cron-command_required_error = Komento vaaditaan shell-tehtäville.
web-cron-model_optional = Malli (valinnainen)
web-cron-model_placeholder = esim. gpt-4o (käyttää oletusta jos tyhjä)
web-cron-session_target = Istunnon Kohde
web-cron-session_isolated = Eristetty
web-cron-session_main = Pää
web-cron-allowed_tools_optional = Sallitut Työkalut (valinnainen)
web-cron-uses_memory = Käytä Muistia
web-cron-uses_memory_help = Ota käyttöön muistipääsy tälle cron-työlle (oletus: käytössä)
web-cron-trigger = Suorita nyt
web-cron-trigger_error = Tehtävän käynnistys epäonnistui
web-cron-dismiss = Sulje

# Integrations
web-integrations-title = Integraatiot
web-integrations-empty = Integraatioita ei löytynyt.
web-integrations-load_error = Integraatioiden lataus epäonnistui
web-integrations-status_active = Aktiivinen
web-integrations-status_available = Saatavilla

# Config

# Logs
web-logs-title = Reaaliaikaiset lokit
web-logs-pause = Keskeytä
web-logs-resume = Jatka
web-logs-events = tapahtumaa

# Doctor
web-doctor-diagnostics_title = Diagnostiikka
web-doctor-run_diagnostics = Suorita diagnostiikka
web-doctor-running_btn = Suoritetaan...
web-doctor-running_desc = Suoritetaan diagnostiikkaa...
web-doctor-running_hint = Tämä voi kestää muutaman sekunnin.
web-doctor-issues_found = Ongelmia löytyi
web-doctor-warnings_summary = Varoitukset
web-doctor-all_clear = Kaikki kunnossa
web-doctor-system_diagnostics = Järjestelmädiagnostiikka
web-doctor-empty_hint = Napsauta "Suorita diagnostiikka" tarkistaaksesi ZeroClaw-asennuksen.

# Auth / Pairing
web-auth-logout = Kirjaudu ulos

# Dashboard sign-in
web-auth-signin-with = { "Kirjaudu palvelulla {provider}" }
web-auth-signin-redirecting = Uudelleenohjataan…
web-auth-signin-or_pair = tai yhdistä tämä selain
web-auth-signin-signed_out_note = { "Olet kirjautunut ulos ZeroClaw'sta. Saatat olla yhä kirjautuneena palveluun {provider}." }
web-auth-signin-session_ended = Istuntosi on päättynyt. Kirjaudu uudelleen jatkaaksesi.
web-auth-signin-pairing_status_host = Anna yhdistämiskoodi yhdyskäytävän isännältä
web-auth-signin-pairing_status_checking = Tarkistetaan yhdistämisen tilaa…
web-auth-signin-pairing_status_ready = Yhdistämiskoodisi — muodosta yhteys valitsemalla Yhdistä
web-auth-signin-pairing_recovery = { "Ennen kuin tämä selain voi muodostaa parin, luo koodi koneella, jossa yhdyskäytävä on käynnissä. Suorita: {command}" }
web-auth-sign_out = Kirjaudu ulos
web-auth-sign_out_failed = Uloskirjautuminen epäonnistui. Tarkista yhteys ja yritä uudelleen.
web-auth-account-menu = Tili
web-auth-account-signed_in_with = { "Kirjautunut palvelulla {provider}" }
web-auth-account-admin = Ylläpitäjä
web-auth-account-sign_out_note = { "Kirjaa sinut ulos vain ZeroClaw'sta, ei palvelusta {provider}." }
web-auth-reauth-expiring = Kirjautumisesi vanhenee alle 2 minuutissa.
web-auth-reauth-sign_in_again = Kirjaudu uudelleen
web-auth-reauth-title = Kirjautumisesi on vanhentunut
web-auth-reauth-body = { "Kirjaudu uudelleen palvelulla {provider} jatkaaksesi. Tämä sivu ja kirjoittamasi teksti säilyvät ennallaan." }
web-auth-reauth-waiting = Viimeistele kirjautuminen avautuneessa ikkunassa.
web-auth-reauth-check_again = Tarkista uudelleen
web-auth-reauth-popup_blocked = Selaimesi esti kirjautumisikkunan. Salli ponnahdusikkunat tälle sivustolle ja yritä uudelleen, tai jatka tässä välilehdessä (tämän sivun tallentamattomat muutokset voivat kadota).
web-auth-reauth-continue_here = Jatka tässä välilehdessä
web-auth-not_available = Ei käytettävissä tilillesi
web-auth-not_available_body = Tililläsi ei ole pääsyä tälle sivulle. Pyydä sitä tarvittaessa ylläpitäjältä.
web-auth-not_available_pairing = Tämä sivu vaatii yhdistetyn selaimen. Se ei ole käytettävissä, kun kirjaudut palveluntarjoajan kautta.
web-agents_list-available_description = Agentit, joiden kanssa voit keskustella.
web-agents_list-available_empty = Tilillesi ei ole saatavilla agentteja.
web-agent-availability_load_failed = Ei voitu tarkistaa, voiko tilisi käyttää tätä agenttia.
web-agent-conversation_limit = Kaikki keskustelusi ovat auki muissa välilehdissä tai ruuduissa. Sulje yksi ja yritä uudelleen.
web-agent-conversation_ended = Tämä keskustelu on päättynyt. Sen viestit jäävät tähän; aloita uusi keskustelu lähettämällä viesti.
web-agent-conversation_ends_with_page = Tämä keskustelu päättyy, kun poistut sivulta, lataat sen uudelleen tai kirjaudut ulos.
web-agent-ready_status = Valmis
web-agent-conversation_started_over = Tämä keskustelu alkoi alusta. Agentilla ei ole enää aiempia viestejä.

# Common
web-common-loading = Ladataan...
web-common-retry = Yritä uudelleen
web-common-cancel = Peruuta
web-common-confirm = Vahvista
web-common-save = Tallenna
web-common-delete = Poista
web-common-edit = Muokkaa
web-common-close = Sulje
web-common-refresh = Päivitä
web-common-back = Takaisin
web-common-name = Nimi
web-common-status = Tila

# Dashboard
web-dashboard-since_last_restart = Viimeisimmästä uudelleenkäynnistyksestä
web-dashboard-cost_overview = Kustannusyhteenveto
web-dashboard-filter_active = Aktiiviset
web-dashboard-filter_all = Kaikki
web-dashboard-no_active_channels = Ei aktiivisia kanavia
web-dashboard-component_health = Komponenttien kunto
web-dashboard-load_error = Hallintapaneelin lataus epäonnistui
web-dashboard-session_label = Istunto
web-dashboard-daily_label = Päivittäinen
web-dashboard-monthly_label = Kuukausittainen
web-dashboard-total_tokens_label = Tokenit yhteensä
web-dashboard-requests_label = Pyynnöt
web-dashboard-no_channels = Kanavia ei ole määritetty
web-dashboard-active = Aktiivinen
web-dashboard-inactive = Ei aktiivinen
web-dashboard-no_components = Komponentit eivät raportoi
web-dashboard-restarts = Uudelleenkäynnistykset
web-dashboard-tab_overview = Yleiskatsaus
web-dashboard-tab_sessions = Istunnot
web-dashboard-tab_channels = Kanavat
web-dashboard-sessions_title = Aktiiviset istunnot
web-dashboard-no_sessions = Ei aktiivisia istuntoja
web-dashboard-no_channels_detail = Kanavatietoja ei saatavilla
web-dashboard-loading_sessions = Ladataan istuntoja...
web-dashboard-loading_channels = Ladataan kanavia...
web-dashboard-load_sessions_error = Istuntojen lataus epäonnistui
web-dashboard-load_channels_error = Kanavien lataus epäonnistui

# Settings
web-settings-title = Asetukset
web-settings-tab-appearance = Ulkoasu
web-settings-tab-typography = Typografia
web-settings-appearance = Ulkoasu
web-settings-typography = Typografia
web-settings-fontUi = Käyttöliittymän fontti
web-settings-fontMono = Koodin fontti
web-settings-fontSize = Käyttöliittymän fonttikoko
web-settings-fontMonoSize = Koodin fonttikoko
web-settings-preview = Esikatselu
web-settings-previewText = Pistransen piansen pansen pansen pansen.
web-settings-language = Kieli

# Theme
web-theme-mode = Teeman tila
web-theme-accent = Korostusväri
web-theme-system = Järjestelmä
web-theme-dark = Tumma
web-theme-light = Vaalea
web-theme-oled = OLED musta
