### Dashboard translations. English provides the fallback for missing entries.

web-voice-sample_text = Dzień dobry. To jest próbka wybranego głosu.
web-sidebar-update_available = Dostępna aktualizacja
web-upgrade-title = Aktualizuj
web-upgrade-current = Bieżąca
web-upgrade-latest = Najnowsza
web-upgrade-up_to_date = Masz najnowszą wersję.
web-upgrade-notes = Informacje o wydaniu
web-upgrade-check_failed = Nie udało się sprawdzić aktualizacji
web-upgrade-open_release = Zobacz wydanie
web-upgrade-close = Zamknij
web-upgrade-checking = Sprawdzanie aktualizacji…
web-upgrade-do_upgrade = Aktualizuj teraz
web-upgrade-confirm = Potwierdź aktualizację
web-upgrade-cancel = Anuluj
web-upgrade-confirm_body = Spowoduje to pobranie i zastąpienie działającego pliku binarnego. Poprzednia wersja zostanie zarchiwizowana. Aby ją zastosować, trzeba zrestartować usługę (lub włączyć automatyczny restart pod nadzorcą).
web-upgrade-auto_restart = Automatyczny restart po aktualizacji
web-upgrade-self_respawn_note = Brak nadzorcy — demon restartuje się sam. Jeśli nowa wersja się nie uruchomi, usługa pozostanie wyłączona (przywróć z kopii .bak).
web-upgrade-manual_note = Po aktualizacji zrestartuj usługę, aby ją zastosować:
web-upgrade-upgrading = Aktualizowanie…
web-upgrade-restarting = Restartowanie usługi…
web-upgrade-log = Dziennik
web-upgrade-done = Aktualizacja zakończona
web-upgrade-now_running = teraz działa
web-upgrade-restart_to_apply = Zrestartuj, aby zastosować:
web-upgrade-failed = Aktualizacja nie powiodła się
web-upgrade-disabled = Samodzielna aktualizacja jest wyłączona na tej bramie (ustaw gateway.allow_self_upgrade).
web-upgrade-checks_disabled = Automatyczne sprawdzanie aktualizacji jest wyłączone (ustaw gateway.check_updates).
web-upgrade-recheck = Sprawdź ponownie
web-upgrade-restart_waiting = Oczekiwanie na ponowne uruchomienie nowego procesu
web-upgrade-restart_elapsed = Upłynęło
web-upgrade-reloading = Ponowne ładowanie pulpitu…
web-upgrade-phase-preflight = Kontrola wstępna
web-upgrade-phase-download = Pobieranie
web-upgrade-phase-backup = Kopia zapasowa
web-upgrade-phase-verify = Weryfikacja
web-upgrade-phase-swap = Wymiana
web-upgrade-phase-cleanup = Czyszczenie

# Navigation
web-nav-dashboard = Panel
web-nav-agent = Agent
web-nav-agents = Agent
web-nav-tools = Narzędzia
web-nav-cron = Zaplanowane zadania
web-nav-integrations = Integracje
web-nav-skills = Umiejętności
web-nav-memory = Pamięć
web-nav-config = Config
web-nav-logs = Logi
web-nav-doctor = Diagnostyka
web-nav-canvas = Płótno
web-nav-acp = ACP

# Dashboard
web-dashboard-uptime = Czas działania
web-dashboard-gateway_port = Port bramy
web-dashboard-channels = Kanały
web-dashboard-health = Kondycja

# Agent / Chat
web-agent-send = Wyślij
web-agent-start_conversation = Wyślij wiadomość, aby rozpocząć rozmowę
web-agent-type_message = Wpisz wiadomość...
web-agent-connecting = Łączenie...
web-agent-connection_error = Błąd połączenia. Próba ponownego połączenia...
web-agent-tool_call_prefix = [Wywołanie narzędzia]
web-agent-tool_result_prefix = [Wynik narzędzia]
web-agent-error_prefix = [Błąd]
web-agent-unknown_error = Nieznany błąd
web-agent-send_error = Nie udało się wysłać wiadomości. Spróbuj ponownie.
web-agent-copy_message = Kopiuj wiadomość
web-agent-connected_status = Połączono
web-agent-disconnected_status = Rozłączono

# Slash commands
web-agent-cmd_unknown = { "Nieznane polecenie: {cmd}. Wpisz /help, aby zobaczyć dostępne polecenia." }
web-agent-cmd_help_header = Dostępne polecenia:
web-agent-cmd_help_help = pokaż tę listę poleceń
web-agent-cmd_help_clear = wyczyść rozmowę
web-agent-cmd_help_model = pokaż lub zmień aktywny model
web-agent-cmd_cleared = Rozmowa wyczyszczona.
web-agent-cmd_model_current = { "Bieżący model: {model}" }
web-agent-cmd_model_none = Obecnie nie wybrano żadnego modelu.
web-agent-cmd_model_available = { "Dostępne modele: {models}" }
web-agent-cmd_model_unknown = { "Nieznany model: {model}. Dostępne modele: {models}" }
web-agent-cmd_model_switching = { "Przełączanie na model: {model}…" }
web-agent-cmd_model_busy = Zmiana modelu jest już w toku. Poczekaj, aż się zakończy.
web-agent-cmd_model_failed = { "Nie udało się przełączyć na model: {model}." }
web-agent-cmd_help_escape = Wskazówka: aby wysłać wiadomość zaczynającą się od /, wpisz zamiast tego // (np. //foo wyśle /foo).
web-agent-cmd_hint_title = Polecenia

# Tools
web-tools-title = Dostępne narzędzia
web-tools-name = Nazwa
web-tools-search = Szukaj narzędzi...
web-tools-empty = Brak dostępnych narzędzi.
web-tools-agent_tools = Narzędzia agenta
web-tools-cli_tools = Narzędzia CLI
web-tools-parameter_schema = Schemat parametrów
web-tools-path = Ścieżka
web-tools-version = Wersja
web-tools-category = Kategoria
web-tools-load_error = Nie udało się załadować narzędzi

# Cron
web-cron-scheduled_tasks = Zaplanowane zadania
web-cron-add_job = Dodaj zadanie
web-cron-add_modal_title = Dodaj zadanie Cron
web-cron-delete = Usuń
web-cron-name = Nazwa
web-cron-name_optional = Nazwa (opcjonalnie)
web-cron-command = Polecenie
web-cron-command_required = Polecenie
web-cron-schedule_required = Harmonogram
web-cron-next_run = Następne uruchomienie
web-cron-last_status = Ostatni status
web-cron-enabled = Włączone
web-cron-enabled_status = Włączone
web-cron-disabled_status = Wyłączone
web-cron-empty = Brak zaplanowanych zadań.
web-cron-confirm_delete = Czy na pewno chcesz usunąć to zadanie?
web-cron-load_error = Nie udało się załadować zadań Cron
web-cron-validation_error = Harmonogram i polecenie są wymagane.
web-cron-add_error = Nie udało się dodać zadania
web-cron-delete_error = Nie udało się usunąć zadania
web-cron-cancel = Anuluj
web-cron-adding = Dodawanie...
web-cron-id = ID
web-cron-actions = Akcje
web-cron-loading_run_history = Ładowanie historii uruchomień...
web-cron-load_run_history_error = Nie udało się załadować historii uruchomień
web-cron-no_runs = Brak zarejestrowanych uruchomień.
web-cron-recent_runs = Ostatnie uruchomienia
web-cron-yes = Tak
web-cron-no = Nie
web-cron-edit = Edytuj
web-cron-edit_modal_title = Edytuj zadanie Cron
web-cron-edit_error = Nie udało się zaktualizować zadania
web-cron-saving = Zapisywanie...
web-cron-save = Zapisz
web-cron-job_type = Typ Zadania
web-cron-job_type_shell = Shell
web-cron-job_type_agent = Agent
web-cron-prompt_required = Prompt
web-cron-prompt_placeholder = np. Podsumuj najnowsze logi systemowe
web-cron-prompt_required_error = Prompt jest wymagany dla zadań agenta.
web-cron-command_required_error = Polecenie jest wymagane dla zadań shell.
web-cron-model_optional = Model (opcjonalny)
web-cron-model_placeholder = np. gpt-4o (domyślny jeśli pusty)
web-cron-session_target = Cel Sesji
web-cron-session_isolated = Izolowana
web-cron-session_main = Główna
web-cron-allowed_tools_optional = Dozwolone Narzędzia (opcjonalne)
web-cron-uses_memory = Użyj Pamięci
web-cron-uses_memory_help = Włącz dostęp do pamięci dla tego zadania cron (domyślnie: włączone)
web-cron-trigger = Uruchom teraz
web-cron-trigger_error = Nie udało się uruchomić zadania
web-cron-dismiss = Zamknij

# Integrations
web-integrations-title = Integracje
web-integrations-empty = Nie znaleziono integracji.
web-integrations-load_error = Nie udało się załadować integracji
web-integrations-status_active = Aktywna
web-integrations-status_available = Dostępna

# Config

# Logs
web-logs-title = Logi na żywo
web-logs-pause = Wstrzymaj
web-logs-resume = Wznów
web-logs-events = zdarzenia

# Doctor
web-doctor-diagnostics_title = Diagnostyka
web-doctor-run_diagnostics = Uruchom diagnostykę
web-doctor-running_btn = Uruchamianie...
web-doctor-running_desc = Uruchamianie diagnostyki...
web-doctor-running_hint = To może potrwać kilka sekund.
web-doctor-issues_found = Znalezione problemy
web-doctor-warnings_summary = Ostrzeżenia
web-doctor-all_clear = Wszystko w porządku
web-doctor-system_diagnostics = Diagnostyka systemu
web-doctor-empty_hint = Kliknij "Uruchom diagnostykę", aby sprawdzić instalację ZeroClaw.

# Auth / Pairing
web-auth-logout = Wyloguj

# Dashboard sign-in
web-auth-signin-with = { "Zaloguj się przez {provider}" }
web-auth-signin-redirecting = Przekierowywanie…
web-auth-signin-or_pair = lub sparuj tę przeglądarkę
web-auth-signin-signed_out_note = { "Wylogowano z ZeroClaw. Możesz nadal być zalogowany w {provider}." }
web-auth-signin-session_ended = Twoja sesja się zakończyła. Zaloguj się ponownie, aby kontynuować.
web-auth-signin-pairing_status_host = Wprowadź kod parowania z hosta bramy
web-auth-signin-pairing_status_checking = Sprawdzanie stanu parowania…
web-auth-signin-pairing_status_ready = Twój kod parowania — kliknij Sparuj, aby połączyć
web-auth-signin-pairing_recovery = { "Zanim ta przeglądarka będzie mogła zostać sparowana, wygeneruj kod na komputerze, na którym działa brama. Uruchom: {command}" }
web-auth-sign_out = Wyloguj się
web-auth-sign_out_failed = Nie udało się wylogować. Sprawdź połączenie i spróbuj ponownie.
web-auth-account-menu = Konto
web-auth-account-signed_in_with = { "Zalogowano przez {provider}" }
web-auth-account-admin = Administrator
web-auth-account-sign_out_note = { "Wylogowuje tylko z ZeroClaw, nie z {provider}." }
web-auth-reauth-expiring = Twoje logowanie wygaśnie za mniej niż 2 minuty.
web-auth-reauth-sign_in_again = Zaloguj się ponownie
web-auth-reauth-title = Twoje logowanie wygasło
web-auth-reauth-body = { "Zaloguj się ponownie przez {provider}, aby kontynuować. Ta strona i to, co wpisywałeś, pozostaną bez zmian." }
web-auth-reauth-waiting = Dokończ logowanie w otwartym oknie.
web-auth-reauth-check_again = Sprawdź ponownie
web-auth-reauth-popup_blocked = Przeglądarka zablokowała okno logowania. Zezwól na wyskakujące okna dla tej witryny i spróbuj ponownie lub kontynuuj w tej karcie (niezapisane zmiany na tej stronie mogą zostać utracone).
web-auth-reauth-continue_here = Kontynuuj w tej karcie
web-auth-not_available = Niedostępne dla Twojego konta
web-auth-not_available_body = Twoje konto nie ma dostępu do tej strony. Jeśli jej potrzebujesz, poproś administratora.
web-auth-not_available_pairing = Ta strona wymaga sparowanej przeglądarki. Nie jest dostępna po zalogowaniu przez dostawcę.
web-agents_list-available_description = Agenci, z którymi możesz rozmawiać.
web-agents_list-available_empty = Dla Twojego konta nie ma dostępnych agentów.
web-agent-availability_load_failed = Nie udało się sprawdzić, czy Twoje konto może korzystać z tego agenta.
web-agent-conversation_limit = Wszystkie twoje rozmowy są otwarte w innych kartach lub panelach. Zamknij jedną i spróbuj ponownie.
web-agent-conversation_ended = Ta rozmowa się zakończyła. Jej wiadomości zostają tutaj; wyślij wiadomość, aby rozpocząć nową rozmowę.
web-agent-conversation_ends_with_page = Ta rozmowa kończy się, gdy opuścisz lub przeładujesz tę stronę albo się wylogujesz.
web-agent-ready_status = Gotowe
web-agent-conversation_started_over = Ta rozmowa zaczęła się od nowa. Agent nie ma już wcześniejszych wiadomości.

# Common
web-common-loading = Ładowanie...
web-common-retry = Ponów
web-common-cancel = Anuluj
web-common-confirm = Potwierdź
web-common-save = Zapisz
web-common-delete = Usuń
web-common-edit = Edytuj
web-common-close = Zamknij
web-common-refresh = Odśwież
web-common-back = Wstecz
web-common-name = Nazwa
web-common-status = Status

# Dashboard
web-dashboard-since_last_restart = Od ostatniego restartu
web-dashboard-cost_overview = Przegląd kosztów
web-dashboard-filter_active = Aktywne
web-dashboard-filter_all = Wszystkie
web-dashboard-no_active_channels = Brak aktywnych kanałów
web-dashboard-component_health = Kondycja komponentów
web-dashboard-load_error = Nie udało się załadować panelu
web-dashboard-session_label = Sesja
web-dashboard-daily_label = Dzienny
web-dashboard-monthly_label = Miesięczny
web-dashboard-total_tokens_label = Łączna liczba Token
web-dashboard-requests_label = Żądania
web-dashboard-no_channels = Nie skonfigurowano kanałów
web-dashboard-active = Aktywny
web-dashboard-inactive = Nieaktywny
web-dashboard-no_components = Brak raportujących komponentów
web-dashboard-restarts = Restarty
web-dashboard-tab_overview = Przegląd
web-dashboard-tab_sessions = Sesje
web-dashboard-tab_channels = Kanały
web-dashboard-sessions_title = Aktywne sesje
web-dashboard-no_sessions = Brak aktywnych sesji
web-dashboard-no_channels_detail = Brak szczegółów kanału
web-dashboard-loading_sessions = Ładowanie sesji...
web-dashboard-loading_channels = Ładowanie kanałów...
web-dashboard-load_sessions_error = Nie udało się załadować sesji
web-dashboard-load_channels_error = Nie udało się załadować kanałów

# Settings
web-settings-title = Ustawienia
web-settings-tab-appearance = Wygląd
web-settings-tab-typography = Typografia
web-settings-appearance = Wygląd
web-settings-typography = Typografia
web-settings-fontUi = Czcionka UI
web-settings-fontMono = Czcionka kodu
web-settings-fontSize = Rozmiar czcionki UI
web-settings-fontMonoSize = Rozmiar czcionki kodu
web-settings-preview = Podgląd
web-settings-previewText = Pchnąć w tę łódź jeża lub ośm skrzyń fig.
web-settings-language = Język

# Theme
web-theme-mode = Tryb motywu
web-theme-accent = Kolor akcentu
web-theme-system = Systemowy
web-theme-dark = Ciemny
web-theme-light = Jasny
web-theme-oled = OLED Czarny
