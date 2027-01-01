### Dashboard translations. English provides the fallback for missing entries.

web-voice-sample_text = Вітаю. Це зразок вибраного голосу.
web-sidebar-update_available = Доступне оновлення
web-upgrade-title = Оновити
web-upgrade-current = Поточна
web-upgrade-latest = Найновіша
web-upgrade-up_to_date = У вас найновіша версія.
web-upgrade-notes = Примітки до випуску
web-upgrade-check_failed = Не вдалося перевірити оновлення
web-upgrade-open_release = Переглянути випуск
web-upgrade-close = Закрити
web-upgrade-checking = Перевірка оновлень…
web-upgrade-do_upgrade = Оновити зараз
web-upgrade-confirm = Підтвердити оновлення
web-upgrade-cancel = Скасувати
web-upgrade-confirm_body = Це завантажить і замінить запущений бінарний файл. Попередню версію буде збережено в резервній копії. Щоб застосувати, потрібно перезапустити службу (або ввімкнути автоперезапуск під супервізором).
web-upgrade-auto_restart = Автоматично перезапустити після оновлення
web-upgrade-self_respawn_note = Тут немає супервізора — демон перезапускає себе сам. Якщо нова версія не запуститься, служба залишиться вимкненою (відновіть із резервної копії .bak).
web-upgrade-manual_note = Після оновлення перезапустіть службу, щоб застосувати:
web-upgrade-upgrading = Оновлення…
web-upgrade-restarting = Перезапуск служби…
web-upgrade-log = Журнал
web-upgrade-done = Оновлення завершено
web-upgrade-now_running = зараз працює
web-upgrade-restart_to_apply = Перезапустіть, щоб застосувати:
web-upgrade-failed = Не вдалося оновити
web-upgrade-disabled = Самооновлення вимкнено на цьому шлюзі (встановіть gateway.allow_self_upgrade).
web-upgrade-checks_disabled = Автоматичні перевірки оновлень вимкнено (встановіть gateway.check_updates).
web-upgrade-recheck = Перевірити знову
web-upgrade-restart_waiting = Очікування повторного запуску нового процесу
web-upgrade-restart_elapsed = Минуло
web-upgrade-reloading = Перезавантаження інформаційної панелі…
web-upgrade-phase-preflight = Попередня перевірка
web-upgrade-phase-download = Завантаження
web-upgrade-phase-backup = Резервна копія
web-upgrade-phase-verify = Перевірка
web-upgrade-phase-swap = Заміна
web-upgrade-phase-cleanup = Очищення

# Navigation
web-nav-dashboard = Панель керування
web-nav-agent = Агент
web-nav-agents = Агент
web-nav-tools = Інструменти
web-nav-cron = Заплановані завдання
web-nav-integrations = Інтеграції
web-nav-skills = Навички
web-nav-memory = Пам'ять
web-nav-config = Config
web-nav-logs = Журнали
web-nav-doctor = Діагностика
web-nav-canvas = Полотно
web-nav-acp = ACP

# Dashboard
web-dashboard-uptime = Час роботи
web-dashboard-gateway_port = Порт шлюзу
web-dashboard-channels = Канали
web-dashboard-health = Стан

# Agent / Chat
web-agent-send = Надіслати
web-agent-start_conversation = Надішліть повідомлення, щоб розпочати розмову
web-agent-type_message = Введіть повідомлення...
web-agent-connecting = Підключення...
web-agent-connection_error = Помилка з'єднання. Спроба перепідключення...
web-agent-tool_call_prefix = [Виклик інструменту]
web-agent-tool_result_prefix = [Результат інструменту]
web-agent-error_prefix = [Помилка]
web-agent-unknown_error = Невідома помилка
web-agent-send_error = Не вдалося надіслати повідомлення. Будь ласка, спробуйте знову.
web-agent-copy_message = Скопіювати повідомлення
web-agent-connected_status = Підключено
web-agent-disconnected_status = Відключено

# Slash commands
web-agent-cmd_unknown = { "Невідома команда: {cmd}. Введіть /help, щоб побачити доступні команди." }
web-agent-cmd_help_header = Доступні команди:
web-agent-cmd_help_help = показати цей список команд
web-agent-cmd_help_clear = очистити розмову
web-agent-cmd_help_model = показати або змінити активну модель
web-agent-cmd_cleared = Розмову очищено.
web-agent-cmd_model_current = { "Поточна модель: {model}" }
web-agent-cmd_model_none = Зараз модель не вибрана.
web-agent-cmd_model_available = { "Доступні моделі: {models}" }
web-agent-cmd_model_unknown = { "Невідома модель: {model}. Доступні моделі: {models}" }
web-agent-cmd_model_switching = { "Перехід до моделі: {model}…" }
web-agent-cmd_model_busy = Зміна моделі вже виконується. Зачекайте, доки вона завершиться.
web-agent-cmd_model_failed = { "Не вдалося перейти до моделі: {model}." }
web-agent-cmd_help_escape = Підказка: щоб надіслати повідомлення, яке починається з /, введіть замість цього // (наприклад, //foo надішле /foo).
web-agent-cmd_hint_title = Команди

# Tools
web-tools-title = Доступні інструменти
web-tools-name = Назва
web-tools-search = Пошук інструментів...
web-tools-empty = Немає доступних інструментів.
web-tools-agent_tools = Інструменти агента
web-tools-cli_tools = Інструменти CLI
web-tools-parameter_schema = Схема параметрів
web-tools-path = Шлях
web-tools-version = Версія
web-tools-category = Категорія
web-tools-load_error = Не вдалося завантажити інструменти

# Cron
web-cron-scheduled_tasks = Заплановані завдання
web-cron-add_job = Додати завдання
web-cron-add_modal_title = Додати завдання Cron
web-cron-delete = Видалити
web-cron-name = Назва
web-cron-name_optional = Назва (необов'язково)
web-cron-command = Команда
web-cron-command_required = Команда
web-cron-schedule_required = Розклад
web-cron-next_run = Наступний запуск
web-cron-last_status = Останній статус
web-cron-enabled = Увімкнено
web-cron-enabled_status = Увімкнено
web-cron-disabled_status = Вимкнено
web-cron-empty = Немає запланованих завдань.
web-cron-confirm_delete = Ви впевнені, що хочете видалити це завдання?
web-cron-load_error = Не вдалося завантажити завдання Cron
web-cron-validation_error = Розклад і команда є обов'язковими.
web-cron-add_error = Не вдалося додати завдання
web-cron-delete_error = Не вдалося видалити завдання
web-cron-cancel = Скасувати
web-cron-adding = Додавання...
web-cron-id = ID
web-cron-actions = Дії
web-cron-loading_run_history = Завантаження історії запусків...
web-cron-load_run_history_error = Не вдалося завантажити історію запусків
web-cron-no_runs = Записів про запуски ще немає.
web-cron-recent_runs = Останні запуски
web-cron-yes = Так
web-cron-no = Ні
web-cron-edit = Редагувати
web-cron-edit_modal_title = Редагувати завдання Cron
web-cron-edit_error = Не вдалося оновити завдання
web-cron-saving = Збереження...
web-cron-save = Зберегти
web-cron-job_type = Тип завдання
web-cron-job_type_shell = Shell
web-cron-job_type_agent = Агент
web-cron-prompt_required = Промпт
web-cron-prompt_placeholder = напр. Підсумуй останні системні журнали
web-cron-prompt_required_error = Промпт обов'язковий для завдань агента.
web-cron-command_required_error = Команда обов'язкова для shell-завдань.
web-cron-model_optional = Модель (необов'язково)
web-cron-model_placeholder = напр. gpt-4o (за замовчуванням якщо порожньо)
web-cron-session_target = Ціль сесії
web-cron-session_isolated = Ізольована
web-cron-session_main = Основна
web-cron-allowed_tools_optional = Дозволені інструменти (необов'язково)
web-cron-uses_memory = Використовувати Пам'ять
web-cron-uses_memory_help = Увімкнути доступ до пам'яті для цієї планової задачі (за замовчуванням: увімкнено)
web-cron-trigger = Запустити зараз
web-cron-trigger_error = Не вдалося запустити завдання
web-cron-dismiss = Закрити

# Integrations
web-integrations-title = Інтеграції
web-integrations-empty = Інтеграцій не знайдено.
web-integrations-load_error = Не вдалося завантажити інтеграції
web-integrations-status_active = Активно
web-integrations-status_available = Доступно

# Config

# Logs
web-logs-title = Журнал у реальному часі
web-logs-pause = Пауза
web-logs-resume = Продовжити
web-logs-events = подій

# Doctor
web-doctor-diagnostics_title = Діагностика
web-doctor-run_diagnostics = Запустити діагностику
web-doctor-running_btn = Виконується...
web-doctor-running_desc = Виконується діагностика...
web-doctor-running_hint = Це може зайняти кілька секунд.
web-doctor-issues_found = Виявлені проблеми
web-doctor-warnings_summary = Попередження
web-doctor-all_clear = Все гаразд
web-doctor-system_diagnostics = Діагностика системи
web-doctor-empty_hint = Натисніть «Запустити діагностику», щоб перевірити встановлення ZeroClaw.

# Auth / Pairing
web-auth-logout = Вийти

# Dashboard sign-in
web-auth-signin-with = { "Увійти через {provider}" }
web-auth-signin-redirecting = Перенаправлення…
web-auth-signin-or_pair = або з'єднайте цей браузер
web-auth-signin-signed_out_note = { "Ви вийшли з ZeroClaw. Можливо, ви досі ввійшли в {provider}." }
web-auth-signin-session_ended = Ваш сеанс завершено. Увійдіть знову, щоб продовжити.
web-auth-signin-pairing_status_host = Введіть код сполучення з хоста шлюзу
web-auth-signin-pairing_status_checking = Перевірка стану сполучення…
web-auth-signin-pairing_status_ready = Ваш код сполучення — натисніть «Сполучити», щоб підключитися
web-auth-signin-pairing_recovery = { "Перш ніж цей браузер зможе виконати сполучення, створіть код на машині, де запущено шлюз. Виконайте: {command}" }
web-auth-sign_out = Вийти
web-auth-sign_out_failed = Не вдалося вийти. Перевірте з'єднання й спробуйте знову.
web-auth-account-menu = Обліковий запис
web-auth-account-signed_in_with = { "Вхід виконано через {provider}" }
web-auth-account-admin = Адміністратор
web-auth-account-sign_out_note = { "Виходить лише з ZeroClaw, а не з {provider}." }
web-auth-reauth-expiring = Термін дії входу спливає менш ніж за 2 хвилини.
web-auth-reauth-sign_in_again = Увійти знову
web-auth-reauth-title = Термін дії входу сплив
web-auth-reauth-body = { "Увійдіть знову через {provider}, щоб продовжити. Ця сторінка й те, що ви вводили, залишаться без змін." }
web-auth-reauth-waiting = Завершіть вхід у вікні, що відкрилося.
web-auth-reauth-check_again = Перевірити знову
web-auth-reauth-popup_blocked = Браузер заблокував вікно входу. Дозвольте спливні вікна для цього сайту й спробуйте знову або продовжте в цій вкладці (незбережені зміни на цій сторінці можуть бути втрачені).
web-auth-reauth-continue_here = Продовжити в цій вкладці
web-auth-not_available = Недоступно для вашого облікового запису
web-auth-not_available_body = Ваш обліковий запис не має доступу до цієї сторінки. Якщо він потрібен, зверніться до адміністратора.
web-auth-not_available_pairing = Для цієї сторінки потрібен з'єднаний браузер. Вона недоступна, коли ви входите через постачальника.
web-agents_list-available_description = Агенти, з якими ви можете спілкуватися.
web-agents_list-available_empty = Для вашого облікового запису немає доступних агентів.
web-agent-availability_load_failed = Не вдалося перевірити, чи може ваш обліковий запис використовувати цього агента.
web-agent-conversation_limit = Усі ваші розмови відкрито в інших вкладках або панелях. Закрийте одну й спробуйте ще раз.
web-agent-conversation_ended = Цю розмову завершено. Її повідомлення залишаються тут; надішліть повідомлення, щоб почати нову розмову.
web-agent-conversation_ends_with_page = Ця розмова завершується, коли ви залишаєте або перезавантажуєте цю сторінку чи виходите з системи.
web-agent-ready_status = Готово
web-agent-conversation_started_over = Ця розмова почалася заново. Агент більше не має попередніх повідомлень.

# Common
web-common-loading = Завантаження...
web-common-retry = Повторити
web-common-cancel = Скасувати
web-common-confirm = Підтвердити
web-common-save = Зберегти
web-common-delete = Видалити
web-common-edit = Редагувати
web-common-close = Закрити
web-common-refresh = Оновити
web-common-back = Назад
web-common-name = Назва
web-common-status = Статус

# Dashboard
web-dashboard-since_last_restart = З останнього перезапуску
web-dashboard-cost_overview = Огляд витрат
web-dashboard-filter_active = Активні
web-dashboard-filter_all = Усі
web-dashboard-no_active_channels = Немає активних каналів
web-dashboard-component_health = Стан компонентів
web-dashboard-load_error = Не вдалося завантажити панель керування
web-dashboard-session_label = Сесія
web-dashboard-daily_label = Щоденна
web-dashboard-monthly_label = Щомісячна
web-dashboard-total_tokens_label = Загалом токенів
web-dashboard-requests_label = Запити
web-dashboard-no_channels = Канали не налаштовані
web-dashboard-active = Активно
web-dashboard-inactive = Неактивно
web-dashboard-no_components = Немає звітів від компонентів
web-dashboard-restarts = Перезапуски
web-dashboard-tab_overview = Огляд
web-dashboard-tab_sessions = Сесії
web-dashboard-tab_channels = Канали
web-dashboard-sessions_title = Активні сесії
web-dashboard-no_sessions = Немає активних сесій
web-dashboard-no_channels_detail = Немає даних про канали
web-dashboard-loading_sessions = Завантаження сесій...
web-dashboard-loading_channels = Завантаження каналів...
web-dashboard-load_sessions_error = Не вдалося завантажити сесії
web-dashboard-load_channels_error = Не вдалося завантажити канали

# Settings
web-settings-title = Налаштування
web-settings-tab-appearance = Зовнішній вигляд
web-settings-tab-typography = Типографіка
web-settings-appearance = Зовнішній вигляд
web-settings-typography = Типографіка
web-settings-fontUi = Шрифт інтерфейсу
web-settings-fontMono = Шрифт коду
web-settings-fontSize = Розмір шрифту інтерфейсу
web-settings-fontMonoSize = Розмір шрифту коду
web-settings-preview = Попередній перегляд
web-settings-previewText = Чуєш їх, доцю, — Loss ґедзь, щей фах, шик, бар.
web-settings-language = Мова

# Theme
web-theme-mode = Режим теми
web-theme-accent = Колір акценту
web-theme-system = Системна
web-theme-dark = Темна
web-theme-light = Світла
web-theme-oled = OLED чорна
