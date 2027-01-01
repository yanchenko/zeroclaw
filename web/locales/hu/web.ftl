### Dashboard translations. English provides the fallback for missing entries.

web-voice-sample_text = Üdvözlöm. Ez a kiválasztott hang mintája.
web-sidebar-update_available = Frissítés érhető el
web-upgrade-title = Frissítés
web-upgrade-current = Jelenlegi
web-upgrade-latest = Legújabb
web-upgrade-up_to_date = A legújabb verziót használja.
web-upgrade-notes = Kiadási megjegyzések
web-upgrade-check_failed = A frissítések ellenőrzése sikertelen
web-upgrade-open_release = Kiadás megtekintése
web-upgrade-close = Bezárás
web-upgrade-checking = Frissítések keresése…
web-upgrade-do_upgrade = Frissítés most
web-upgrade-confirm = Frissítés megerősítése
web-upgrade-cancel = Mégse
web-upgrade-confirm_body = Ez letölti és lecseréli a futó binárist. A korábbi verzió biztonsági mentésre kerül. Az alkalmazáshoz újra kell indítania a szolgáltatást (vagy engedélyezze az automatikus újraindítást felügyelő alatt).
web-upgrade-auto_restart = Automatikus újraindítás a frissítés után
web-upgrade-self_respawn_note = Itt nincs felügyelő — a démon önmagát indítja újra. Ha az új verzió nem indul el, a szolgáltatás leállva marad (állítsa vissza a .bak mentésből).
web-upgrade-manual_note = A frissítés után indítsa újra a szolgáltatást az alkalmazáshoz:
web-upgrade-upgrading = Frissítés…
web-upgrade-restarting = Szolgáltatás újraindítása…
web-upgrade-log = Napló
web-upgrade-done = Frissítés kész
web-upgrade-now_running = most fut
web-upgrade-restart_to_apply = Indítsa újra az alkalmazáshoz:
web-upgrade-failed = A frissítés sikertelen
web-upgrade-disabled = Az önfrissítés le van tiltva ezen az átjárón (állítsa be a gateway.allow_self_upgrade értéket).
web-upgrade-checks_disabled = Az automatikus frissítés-ellenőrzések le vannak tiltva (állítsa be a gateway.check_updates értéket).
web-upgrade-recheck = Ellenőrzés újra
web-upgrade-restart_waiting = Várakozás az új folyamat újraindulására
web-upgrade-restart_elapsed = Eltelt
web-upgrade-reloading = Műszerfal újratöltése…
web-upgrade-phase-preflight = Előellenőrzés
web-upgrade-phase-download = Letöltés
web-upgrade-phase-backup = Mentés
web-upgrade-phase-verify = Ellenőrzés
web-upgrade-phase-swap = Csere
web-upgrade-phase-cleanup = Takarítás

# Navigation
web-nav-dashboard = Vezérlőpult
web-nav-agent = Ügynök
web-nav-agents = Ügynök
web-nav-tools = Eszközök
web-nav-cron = Ütemezett feladatok
web-nav-integrations = Integrációk
web-nav-skills = Készségek
web-nav-memory = Memória
web-nav-config = Config
web-nav-logs = Naplók
web-nav-doctor = Diagnosztika
web-nav-canvas = Canvas
web-nav-acp = ACP

# Dashboard
web-dashboard-uptime = Üzemidő
web-dashboard-gateway_port = Átjáró port
web-dashboard-channels = Csatornák
web-dashboard-health = Állapot

# Agent / Chat
web-agent-send = Küldés
web-agent-start_conversation = Küldjön üzenetet a beszélgetés indításához
web-agent-type_message = Írjon üzenetet...
web-agent-connecting = Csatlakozás...
web-agent-connection_error = Csatlakozási hiba. Újracsatlakozás...
web-agent-tool_call_prefix = [Eszközhívás]
web-agent-tool_result_prefix = [Eszköz eredmény]
web-agent-error_prefix = [Hiba]
web-agent-unknown_error = Ismeretlen hiba
web-agent-send_error = Az üzenet küldése sikertelen. Kérjük, próbálja újra.
web-agent-copy_message = Üzenet másolása
web-agent-connected_status = Csatlakoztatva
web-agent-disconnected_status = Leválasztva

# Slash commands
web-agent-cmd_unknown = { "Ismeretlen parancs: {cmd}. Írja be a /help parancsot az elérhető parancsok megtekintéséhez." }
web-agent-cmd_help_header = Elérhető parancsok:
web-agent-cmd_help_help = parancsok listájának megjelenítése
web-agent-cmd_help_clear = beszélgetés törlése
web-agent-cmd_help_model = aktív modell megjelenítése vagy váltása
web-agent-cmd_cleared = Beszélgetés törölve.
web-agent-cmd_model_current = { "Jelenlegi modell: {model}" }
web-agent-cmd_model_none = Jelenleg nincs kiválasztott modell.
web-agent-cmd_model_available = { "Elérhető modellek: {models}" }
web-agent-cmd_model_unknown = { "Ismeretlen modell: {model}. Elérhető modellek: {models}" }
web-agent-cmd_model_switching = { "Váltás a modellre: {model}…" }
web-agent-cmd_model_busy = Modellváltás már folyamatban van. Kérjük, várjon, amíg befejeződik.
web-agent-cmd_model_failed = { "Nem sikerült váltani a modellre: {model}." }
web-agent-cmd_help_escape = Tipp: Ha / karakterrel kezdődő üzenetet szeretne küldeni, írjon helyette //-t (pl. a //foo a /foo-t küldi el).
web-agent-cmd_hint_title = Parancsok

# Tools
web-tools-title = Elérhető eszközök
web-tools-name = Név
web-tools-search = Eszközök keresése...
web-tools-empty = Nincsenek elérhető eszközök.
web-tools-agent_tools = Ügynök eszközök
web-tools-cli_tools = CLI eszközök
web-tools-parameter_schema = Paraméter séma
web-tools-path = Útvonal
web-tools-version = Verzió
web-tools-category = Kategória
web-tools-load_error = Eszközök betöltése sikertelen

# Cron
web-cron-scheduled_tasks = Ütemezett feladatok
web-cron-add_job = Feladat hozzáadása
web-cron-add_modal_title = Cron feladat hozzáadása
web-cron-delete = Törlés
web-cron-name = Név
web-cron-name_optional = Név (opcionális)
web-cron-command = Parancs
web-cron-command_required = Parancs
web-cron-schedule_required = Ütemezés
web-cron-next_run = Következő futás
web-cron-last_status = Utolsó státusz
web-cron-enabled = Engedélyezve
web-cron-enabled_status = Engedélyezve
web-cron-disabled_status = Letiltva
web-cron-empty = Nincsenek ütemezett feladatok.
web-cron-confirm_delete = Biztosan törölni szeretné ezt a feladatot?
web-cron-load_error = Cron feladatok betöltése sikertelen
web-cron-validation_error = Az ütemezés és a parancs kötelező.
web-cron-add_error = Feladat hozzáadása sikertelen
web-cron-delete_error = Feladat törlése sikertelen
web-cron-cancel = Mégse
web-cron-adding = Hozzáadás...
web-cron-id = ID
web-cron-actions = Műveletek
web-cron-loading_run_history = Futási előzmények betöltése...
web-cron-load_run_history_error = Futási előzmények betöltése sikertelen
web-cron-no_runs = Még nincsenek rögzített futások.
web-cron-recent_runs = Legutóbbi futások
web-cron-yes = Igen
web-cron-no = Nem
web-cron-edit = Szerkesztés
web-cron-edit_modal_title = Cron feladat szerkesztése
web-cron-edit_error = Feladat frissítése sikertelen
web-cron-saving = Mentés...
web-cron-save = Mentés
web-cron-job_type = Feladattípus
web-cron-job_type_shell = Shell
web-cron-job_type_agent = Ügynök
web-cron-prompt_required = Prompt
web-cron-prompt_placeholder = pl. Foglald össze a legújabb rendszernaplókat
web-cron-prompt_required_error = Prompt szükséges az ügynök feladatokhoz.
web-cron-command_required_error = Parancs szükséges a shell feladatokhoz.
web-cron-model_optional = Modell (opcionális)
web-cron-model_placeholder = pl. gpt-4o (alapértelmezettet használ ha üres)
web-cron-session_target = Munkamenet Cél
web-cron-session_isolated = Elkülönített
web-cron-session_main = Fő
web-cron-allowed_tools_optional = Engedélyezett Eszközök (opcionális)
web-cron-uses_memory = Memória Használata
web-cron-uses_memory_help = Emlékhozzáférés engedélyezése ehhez az időzített feladathoz (alapértelmezett: engedélyezve)
web-cron-trigger = Futtatás most
web-cron-trigger_error = A feladat indítása sikertelen
web-cron-dismiss = Bezárás

# Integrations
web-integrations-title = Integrációk
web-integrations-empty = Nem található integráció.
web-integrations-load_error = Integrációk betöltése sikertelen
web-integrations-status_active = Aktív
web-integrations-status_available = Elérhető

# Config

# Logs
web-logs-title = Élő naplók
web-logs-pause = Szünet
web-logs-resume = Folytatás
web-logs-events = események

# Doctor
web-doctor-diagnostics_title = Diagnosztika
web-doctor-run_diagnostics = Diagnosztika futtatása
web-doctor-running_btn = Futtatás...
web-doctor-running_desc = Diagnosztika futtatása...
web-doctor-running_hint = Ez néhány másodpercig tarthat.
web-doctor-issues_found = Talált problémák
web-doctor-warnings_summary = Figyelmeztetések
web-doctor-all_clear = Minden rendben
web-doctor-system_diagnostics = Rendszer diagnosztika
web-doctor-empty_hint = Kattintson a "Diagnosztika futtatása" gombra a ZeroClaw telepítés ellenőrzéséhez.

# Auth / Pairing
web-auth-logout = Kijelentkezés

# Dashboard sign-in
web-auth-signin-with = { "Bejelentkezés ezzel: {provider}" }
web-auth-signin-redirecting = Átirányítás…
web-auth-signin-or_pair = vagy párosítsa ezt a böngészőt
web-auth-signin-signed_out_note = { "Kijelentkezett a ZeroClaw-ból. Lehet, hogy a(z) {provider} szolgáltatásban még be van jelentkezve." }
web-auth-signin-session_ended = A munkamenete véget ért. A folytatáshoz jelentkezzen be újra.
web-auth-signin-pairing_status_host = Írja be az átjárót futtató gép párosítási kódját
web-auth-signin-pairing_status_checking = A párosítás állapotának ellenőrzése…
web-auth-signin-pairing_status_ready = A párosítási kódja — kattintson a Párosítás gombra a kapcsolódáshoz
web-auth-signin-pairing_recovery = { "Mielőtt ez a böngésző párosítható lenne, hozzon létre egy kódot az átjárót futtató gépen. Futtassa: {command}" }
web-auth-sign_out = Kijelentkezés
web-auth-sign_out_failed = A kijelentkezés nem sikerült. Ellenőrizze a kapcsolatot, és próbálja újra.
web-auth-account-menu = Fiók
web-auth-account-signed_in_with = { "Bejelentkezve ezzel: {provider}" }
web-auth-account-admin = Rendszergazda
web-auth-account-sign_out_note = { "Csak a ZeroClaw-ból jelentkezteti ki, a(z) {provider} szolgáltatásból nem." }
web-auth-reauth-expiring = A bejelentkezése kevesebb mint 2 perc múlva lejár.
web-auth-reauth-sign_in_again = Bejelentkezés újra
web-auth-reauth-title = A bejelentkezése lejárt
web-auth-reauth-body = { "A folytatáshoz jelentkezzen be újra ezzel: {provider}. Ez az oldal és amit gépelt, változatlan marad." }
web-auth-reauth-waiting = Fejezze be a bejelentkezést a megnyílt ablakban.
web-auth-reauth-check_again = Ellenőrzés újra
web-auth-reauth-popup_blocked = A böngésző letiltotta a bejelentkezési ablakot. Engedélyezze a felugró ablakokat ezen a webhelyen, és próbálja újra, vagy folytassa ezen a lapon (az oldalon lévő nem mentett módosítások elveszhetnek).
web-auth-reauth-continue_here = Folytatás ezen a lapon
web-auth-not_available = A fiókja számára nem érhető el
web-auth-not_available_body = A fiókja nem fér hozzá ehhez az oldalhoz. Ha szüksége van rá, forduljon egy rendszergazdához.
web-auth-not_available_pairing = Ehhez az oldalhoz párosított böngésző szükséges. Szolgáltatón keresztüli bejelentkezéskor nem érhető el.
web-agents_list-available_description = Ügynökök, akikkel csevegni tud.
web-agents_list-available_empty = A fiókja számára nem érhető el ügynök.
web-agent-availability_load_failed = Nem sikerült ellenőrizni, hogy a fiókja használhatja-e ezt az ügynököt.
web-agent-conversation_limit = Az összes beszélgetése más lapokon vagy paneleken van megnyitva. Zárjon be egyet, majd próbálja újra.
web-agent-conversation_ended = Ez a beszélgetés véget ért. Az üzenetei itt maradnak; új beszélgetés indításához küldjön egy üzenetet.
web-agent-conversation_ends_with_page = Ez a beszélgetés véget ér, ha elhagyja vagy újratölti ezt az oldalt, vagy kijelentkezik.
web-agent-ready_status = Kész
web-agent-conversation_started_over = Ez a beszélgetés újrakezdődött. Az ügynök már nem ismeri a korábbi üzeneteket.

# Common
web-common-loading = Betöltés...
web-common-retry = Újrapróbálkozás
web-common-cancel = Mégse
web-common-confirm = Megerősítés
web-common-save = Mentés
web-common-delete = Törlés
web-common-edit = Szerkesztés
web-common-close = Bezárás
web-common-refresh = Frissítés
web-common-back = Vissza
web-common-name = Név
web-common-status = Státusz

# Dashboard
web-dashboard-since_last_restart = Az utolsó újraindítás óta
web-dashboard-cost_overview = Költségáttekintés
web-dashboard-filter_active = Aktív
web-dashboard-filter_all = Összes
web-dashboard-no_active_channels = Nincsenek aktív csatornák
web-dashboard-component_health = Komponens állapot
web-dashboard-load_error = Vezérlőpult betöltése sikertelen
web-dashboard-session_label = Munkamenet
web-dashboard-daily_label = Napi
web-dashboard-monthly_label = Havi
web-dashboard-total_tokens_label = Összes token
web-dashboard-requests_label = Kérések
web-dashboard-no_channels = Nincsenek konfigurált csatornák
web-dashboard-active = Aktív
web-dashboard-inactive = Inaktív
web-dashboard-no_components = Nincs jelentő komponens
web-dashboard-restarts = Újraindítások
web-dashboard-tab_overview = Áttekintés
web-dashboard-tab_sessions = Munkamenetek
web-dashboard-tab_channels = Csatornák
web-dashboard-sessions_title = Aktív munkamenetek
web-dashboard-no_sessions = Nincsenek aktív munkamenetek
web-dashboard-no_channels_detail = Nincs elérhető csatorna részlet
web-dashboard-loading_sessions = Munkamenetek betöltése...
web-dashboard-loading_channels = Csatornák betöltése...
web-dashboard-load_sessions_error = Munkamenetek betöltése sikertelen
web-dashboard-load_channels_error = Csatornák betöltése sikertelen

# Settings
web-settings-title = Beállítások
web-settings-tab-appearance = Megjelenés
web-settings-tab-typography = Tipográfia
web-settings-appearance = Megjelenés
web-settings-typography = Tipográfia
web-settings-fontUi = Felhasználói felület betűtípus
web-settings-fontMono = Kód betűtípus
web-settings-fontSize = Felhasználói felület betűméret
web-settings-fontMonoSize = Kód betűméret
web-settings-preview = Előnézet
web-settings-previewText = Árvíztűrő tükörfúrógép.
web-settings-language = Nyelv

# Theme
web-theme-mode = Téma mód
web-theme-accent = Kiemelő szín
web-theme-system = Rendszer
web-theme-dark = Sötét
web-theme-light = Világos
web-theme-oled = OLED fekete
