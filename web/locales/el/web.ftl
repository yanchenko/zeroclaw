### Dashboard translations. English provides the fallback for missing entries.

web-voice-sample_text = Γεια σας. Αυτό είναι ένα δείγμα της επιλεγμένης φωνής.
web-sidebar-update_available = Διαθέσιμη ενημέρωση
web-upgrade-title = Αναβάθμιση
web-upgrade-current = Τρέχουσα
web-upgrade-latest = Τελευταία
web-upgrade-up_to_date = Έχετε την πιο πρόσφατη έκδοση.
web-upgrade-notes = Σημειώσεις έκδοσης
web-upgrade-check_failed = Αποτυχία ελέγχου ενημερώσεων
web-upgrade-open_release = Προβολή έκδοσης
web-upgrade-close = Κλείσιμο
web-upgrade-checking = Έλεγχος ενημερώσεων…
web-upgrade-do_upgrade = Αναβάθμιση τώρα
web-upgrade-confirm = Επιβεβαίωση αναβάθμισης
web-upgrade-cancel = Ακύρωση
web-upgrade-confirm_body = Αυτό κατεβάζει και αντικαθιστά το εκτελέσιμο που τρέχει. Η προηγούμενη έκδοση δημιουργείται αντίγραφο ασφαλείας. Θα χρειαστεί να επανεκκινήσετε την υπηρεσία για να εφαρμοστεί (ή να ενεργοποιήσετε αυτόματη επανεκκίνηση υπό επόπτη).
web-upgrade-auto_restart = Αυτόματη επανεκκίνηση μετά την αναβάθμιση
web-upgrade-self_respawn_note = Δεν υπάρχει επόπτης εδώ — ο δαίμονας επανεκκινείται μόνος του. Αν η νέα έκδοση δεν ξεκινήσει, η υπηρεσία παραμένει εκτός (επαναφορά από το αντίγραφο .bak).
web-upgrade-manual_note = Μετά την αναβάθμιση, επανεκκινήστε την υπηρεσία για να εφαρμοστεί:
web-upgrade-upgrading = Αναβάθμιση…
web-upgrade-restarting = Επανεκκίνηση υπηρεσίας…
web-upgrade-log = Αρχείο καταγραφής
web-upgrade-done = Η αναβάθμιση ολοκληρώθηκε
web-upgrade-now_running = εκτελείται τώρα
web-upgrade-restart_to_apply = Επανεκκίνηση για εφαρμογή:
web-upgrade-failed = Η αναβάθμιση απέτυχε
web-upgrade-disabled = Η αυτο-αναβάθμιση είναι απενεργοποιημένη σε αυτή την πύλη (ορίστε gateway.allow_self_upgrade).
web-upgrade-checks_disabled = Οι αυτόματοι έλεγχοι ενημερώσεων είναι απενεργοποιημένοι (ορίστε gateway.check_updates).
web-upgrade-recheck = Έλεγχος ξανά
web-upgrade-restart_waiting = Αναμονή για επανασύνδεση της νέας διεργασίας
web-upgrade-restart_elapsed = Παρήλθαν
web-upgrade-reloading = Επαναφόρτωση πίνακα ελέγχου…
web-upgrade-phase-preflight = Προέλεγχος
web-upgrade-phase-download = Λήψη
web-upgrade-phase-backup = Αντίγραφο
web-upgrade-phase-verify = Επαλήθευση
web-upgrade-phase-swap = Αντικατάσταση
web-upgrade-phase-cleanup = Εκκαθάριση

# Navigation
web-nav-dashboard = Πίνακας ελέγχου
web-nav-agent = Πράκτορας
web-nav-agents = Πράκτορας
web-nav-tools = Εργαλεία
web-nav-cron = Προγραμματισμένες εργασίες
web-nav-integrations = Ενσωματώσεις
web-nav-skills = Δεξιότητες
web-nav-memory = Μνήμη
web-nav-config = Config
web-nav-logs = Αρχεία καταγραφής
web-nav-doctor = Διαγνωστικά
web-nav-canvas = Καμβάς
web-nav-acp = ACP

# Dashboard
web-dashboard-uptime = Χρόνος λειτουργίας
web-dashboard-gateway_port = Θύρα πύλης
web-dashboard-channels = Κανάλια
web-dashboard-health = Υγεία

# Agent / Chat
web-agent-send = Αποστολή
web-agent-start_conversation = Στείλτε ένα μήνυμα για να ξεκινήσετε τη συνομιλία
web-agent-type_message = Πληκτρολογήστε ένα μήνυμα...
web-agent-connecting = Σύνδεση...
web-agent-connection_error = Σφάλμα σύνδεσης. Γίνεται προσπάθεια επανασύνδεσης...
web-agent-tool_call_prefix = [Κλήση εργαλείου]
web-agent-tool_result_prefix = [Αποτέλεσμα εργαλείου]
web-agent-error_prefix = [Σφάλμα]
web-agent-unknown_error = Άγνωστο σφάλμα
web-agent-send_error = Αποτυχία αποστολής μηνύματος. Παρακαλώ δοκιμάστε ξανά.
web-agent-copy_message = Αντιγραφή μηνύματος
web-agent-connected_status = Συνδεδεμένο
web-agent-disconnected_status = Αποσυνδεδεμένο

# Slash commands
web-agent-cmd_unknown = { "Άγνωστη εντολή: {cmd}. Πληκτρολογήστε /help για να δείτε τις διαθέσιμες εντολές." }
web-agent-cmd_help_header = Διαθέσιμες εντολές:
web-agent-cmd_help_help = εμφάνιση αυτής της λίστας εντολών
web-agent-cmd_help_clear = εκκαθάριση της συνομιλίας
web-agent-cmd_help_model = εμφάνιση ή αλλαγή του ενεργού μοντέλου
web-agent-cmd_cleared = Η συνομιλία εκκαθαρίστηκε.
web-agent-cmd_model_current = { "Τρέχον μοντέλο: {model}" }
web-agent-cmd_model_none = Κανένα μοντέλο δεν είναι επιλεγμένο αυτή τη στιγμή.
web-agent-cmd_model_available = { "Διαθέσιμα μοντέλα: {models}" }
web-agent-cmd_model_unknown = { "Άγνωστο μοντέλο: {model}. Διαθέσιμα μοντέλα: {models}" }
web-agent-cmd_model_switching = { "Μετάβαση στο μοντέλο: {model}…" }
web-agent-cmd_model_busy = Μια αλλαγή μοντέλου είναι ήδη σε εξέλιξη. Παρακαλώ περιμένετε να ολοκληρωθεί.
web-agent-cmd_model_failed = { "Η μετάβαση στο μοντέλο απέτυχε: {model}." }
web-agent-cmd_help_escape = Συμβουλή: Για να στείλετε μήνυμα που ξεκινά με /, πληκτρολογήστε // αντί αυτού (π.χ. το //foo στέλνει /foo).
web-agent-cmd_hint_title = Εντολές

# Tools
web-tools-title = Διαθέσιμα εργαλεία
web-tools-name = Όνομα
web-tools-search = Αναζήτηση εργαλείων...
web-tools-empty = Δεν υπάρχουν διαθέσιμα εργαλεία.
web-tools-agent_tools = Εργαλεία πράκτορα
web-tools-cli_tools = Εργαλεία CLI
web-tools-parameter_schema = Σχήμα παραμέτρων
web-tools-path = Διαδρομή
web-tools-version = Έκδοση
web-tools-category = Κατηγορία
web-tools-load_error = Αποτυχία φόρτωσης εργαλείων

# Cron
web-cron-scheduled_tasks = Προγραμματισμένες εργασίες
web-cron-add_job = Προσθήκη εργασίας
web-cron-add_modal_title = Προσθήκη εργασίας Cron
web-cron-delete = Διαγραφή
web-cron-name = Όνομα
web-cron-name_optional = Όνομα (προαιρετικό)
web-cron-command = Εντολή
web-cron-command_required = Εντολή
web-cron-schedule_required = Πρόγραμμα
web-cron-next_run = Επόμενη εκτέλεση
web-cron-last_status = Τελευταία κατάσταση
web-cron-enabled = Ενεργοποιημένο
web-cron-enabled_status = Ενεργοποιημένο
web-cron-disabled_status = Απενεργοποιημένο
web-cron-empty = Δεν υπάρχουν προγραμματισμένες εργασίες.
web-cron-confirm_delete = Είστε βέβαιοι ότι θέλετε να διαγράψετε αυτήν την εργασία;
web-cron-load_error = Αποτυχία φόρτωσης εργασιών Cron
web-cron-validation_error = Το πρόγραμμα και η εντολή είναι υποχρεωτικά.
web-cron-add_error = Αποτυχία προσθήκης εργασίας
web-cron-delete_error = Αποτυχία διαγραφής εργασίας
web-cron-cancel = Ακύρωση
web-cron-adding = Προσθήκη...
web-cron-id = ID
web-cron-actions = Ενέργειες
web-cron-loading_run_history = Φόρτωση ιστορικού εκτελέσεων...
web-cron-load_run_history_error = Αποτυχία φόρτωσης ιστορικού εκτελέσεων
web-cron-no_runs = Δεν έχουν καταγραφεί εκτελέσεις ακόμα.
web-cron-recent_runs = Πρόσφατες εκτελέσεις
web-cron-yes = Ναι
web-cron-no = Όχι
web-cron-edit = Επεξεργασία
web-cron-edit_modal_title = Επεξεργασία εργασίας Cron
web-cron-edit_error = Αποτυχία ενημέρωσης εργασίας
web-cron-saving = Αποθήκευση...
web-cron-save = Αποθήκευση
web-cron-job_type = Τύπος Εργασίας
web-cron-job_type_shell = Shell
web-cron-job_type_agent = Πράκτορας
web-cron-prompt_required = Προτροπή
web-cron-prompt_placeholder = π.χ. Συνόψισε τα πιο πρόσφατα αρχεία καταγραφής
web-cron-prompt_required_error = Η προτροπή απαιτείται για εργασίες πράκτορα.
web-cron-command_required_error = Η εντολή απαιτείται για εργασίες shell.
web-cron-model_optional = Μοντέλο (προαιρετικό)
web-cron-model_placeholder = π.χ. gpt-4o (χρήση προεπιλογής αν κενό)
web-cron-session_target = Στόχος Συνεδρίας
web-cron-session_isolated = Απομονωμένη
web-cron-session_main = Κύρια
web-cron-allowed_tools_optional = Επιτρεπόμενα Εργαλεία (προαιρετικά)
web-cron-uses_memory = Χρήση Μνήμης
web-cron-uses_memory_help = Ενεργοποίηση πρόσβασης στη μνήμη για αυτή την εργασία (προεπιλογή: ενεργό)
web-cron-trigger = Εκτέλεση τώρα
web-cron-trigger_error = Αποτυχία ενεργοποίησης εργασίας
web-cron-dismiss = Κλείσιμο

# Integrations
web-integrations-title = Ενσωματώσεις
web-integrations-empty = Δεν βρέθηκαν ενσωματώσεις.
web-integrations-load_error = Αποτυχία φόρτωσης ενσωματώσεων
web-integrations-status_active = Ενεργό
web-integrations-status_available = Διαθέσιμο

# Config

# Logs
web-logs-title = Ζωντανά αρχεία καταγραφής
web-logs-pause = Παύση
web-logs-resume = Συνέχεια
web-logs-events = συμβάντα

# Doctor
web-doctor-diagnostics_title = Διαγνωστικά
web-doctor-run_diagnostics = Εκτέλεση διαγνωστικών
web-doctor-running_btn = Εκτελείται...
web-doctor-running_desc = Εκτέλεση διαγνωστικών...
web-doctor-running_hint = Αυτό μπορεί να διαρκέσει μερικά δευτερόλεπτα.
web-doctor-issues_found = Βρέθηκαν προβλήματα
web-doctor-warnings_summary = Προειδοποιήσεις
web-doctor-all_clear = Όλα εντάξει
web-doctor-system_diagnostics = Διαγνωστικά συστήματος
web-doctor-empty_hint = Κάντε κλικ στο "Εκτέλεση διαγνωστικών" για να ελέγξετε την εγκατάσταση του ZeroClaw.

# Auth / Pairing
web-auth-logout = Αποσύνδεση

# Dashboard sign-in
web-auth-signin-with = { "Σύνδεση με {provider}" }
web-auth-signin-redirecting = Ανακατεύθυνση…
web-auth-signin-or_pair = ή κάντε σύζευξη αυτού του προγράμματος περιήγησης
web-auth-signin-signed_out_note = { "Αποσυνδεθήκατε από το ZeroClaw. Ίσως είστε ακόμα συνδεδεμένοι στο {provider}." }
web-auth-signin-session_ended = Η συνεδρία σας έληξε. Συνδεθείτε ξανά για να συνεχίσετε.
web-auth-signin-pairing_status_host = Εισαγάγετε τον κωδικό σύζευξης από τον κεντρικό υπολογιστή της πύλης
web-auth-signin-pairing_status_checking = Έλεγχος κατάστασης σύζευξης…
web-auth-signin-pairing_status_ready = Ο κωδικός σύζευξής σας — κάντε κλικ στην επιλογή Σύζευξη για σύνδεση
web-auth-signin-pairing_recovery = { "Πριν αυτό το πρόγραμμα περιήγησης μπορέσει να συζευχθεί, δημιουργήστε έναν κωδικό στο μηχάνημα όπου εκτελείται η πύλη. Εκτελέστε: {command}" }
web-auth-sign_out = Αποσύνδεση
web-auth-sign_out_failed = Η αποσύνδεση απέτυχε. Ελέγξτε τη σύνδεσή σας και δοκιμάστε ξανά.
web-auth-account-menu = Λογαριασμός
web-auth-account-signed_in_with = { "Συνδεδεμένοι με {provider}" }
web-auth-account-admin = Διαχειριστής
web-auth-account-sign_out_note = { "Σας αποσυνδέει μόνο από το ZeroClaw, όχι από το {provider}." }
web-auth-reauth-expiring = Η σύνδεσή σας λήγει σε λιγότερο από 2 λεπτά.
web-auth-reauth-sign_in_again = Σύνδεση ξανά
web-auth-reauth-title = Η σύνδεσή σας έληξε
web-auth-reauth-body = { "Συνδεθείτε ξανά με {provider} για να συνεχίσετε. Αυτή η σελίδα και ό,τι πληκτρολογούσατε παραμένουν ως έχουν." }
web-auth-reauth-waiting = Ολοκληρώστε τη σύνδεση στο παράθυρο που άνοιξε.
web-auth-reauth-check_again = Έλεγχος ξανά
web-auth-reauth-popup_blocked = Το πρόγραμμα περιήγησης απέκλεισε το παράθυρο σύνδεσης. Επιτρέψτε τα αναδυόμενα παράθυρα για αυτόν τον ιστότοπο και δοκιμάστε ξανά ή συνεχίστε σε αυτήν την καρτέλα (οι μη αποθηκευμένες αλλαγές σε αυτήν τη σελίδα μπορεί να χαθούν).
web-auth-reauth-continue_here = Συνέχεια σε αυτήν την καρτέλα
web-auth-not_available = Δεν είναι διαθέσιμο για τον λογαριασμό σας
web-auth-not_available_body = Ο λογαριασμός σας δεν έχει πρόσβαση σε αυτήν τη σελίδα. Ζητήστε τη από έναν διαχειριστή αν τη χρειάζεστε.
web-auth-not_available_pairing = Αυτή η σελίδα απαιτεί πρόγραμμα περιήγησης με σύζευξη. Δεν είναι διαθέσιμη όταν συνδέεστε μέσω παρόχου.
web-agents_list-available_description = Πράκτορες με τους οποίους μπορείτε να συνομιλήσετε.
web-agents_list-available_empty = Δεν υπάρχουν διαθέσιμοι πράκτορες για τον λογαριασμό σας.
web-agent-availability_load_failed = Δεν ήταν δυνατός ο έλεγχος αν ο λογαριασμός σας μπορεί να χρησιμοποιήσει αυτόν τον πράκτορα.
web-agent-conversation_limit = Όλες οι συνομιλίες σας είναι ανοιχτές σε άλλες καρτέλες ή τμήματα. Κλείστε μία και δοκιμάστε ξανά.
web-agent-conversation_ended = Αυτή η συνομιλία έληξε. Τα μηνύματά της παραμένουν εδώ· στείλτε ένα μήνυμα για να ξεκινήσετε νέα συνομιλία.
web-agent-conversation_ends_with_page = Αυτή η συνομιλία τελειώνει όταν φύγετε από τη σελίδα, την επαναφορτώσετε ή αποσυνδεθείτε.
web-agent-ready_status = Έτοιμο
web-agent-conversation_started_over = Αυτή η συνομιλία ξεκίνησε από την αρχή. Ο πράκτορας δεν έχει πλέον τα προηγούμενα μηνύματα.

# Common
web-common-loading = Φόρτωση...
web-common-retry = Επανάληψη
web-common-cancel = Ακύρωση
web-common-confirm = Επιβεβαίωση
web-common-save = Αποθήκευση
web-common-delete = Διαγραφή
web-common-edit = Επεξεργασία
web-common-close = Κλείσιμο
web-common-refresh = Ανανέωση
web-common-back = Πίσω
web-common-name = Όνομα
web-common-status = Κατάσταση

# Dashboard
web-dashboard-since_last_restart = Από την τελευταία επανεκκίνηση
web-dashboard-cost_overview = Επισκόπηση κόστους
web-dashboard-filter_active = Ενεργό
web-dashboard-filter_all = Όλα
web-dashboard-no_active_channels = Δεν υπάρχουν ενεργά κανάλια
web-dashboard-component_health = Υγεία στοιχείων
web-dashboard-load_error = Αποτυχία φόρτωσης πίνακα ελέγχου
web-dashboard-session_label = Συνεδρία
web-dashboard-daily_label = Ημερήσιο
web-dashboard-monthly_label = Μηνιαίο
web-dashboard-total_tokens_label = Σύνολο Token
web-dashboard-requests_label = Αιτήματα
web-dashboard-no_channels = Δεν έχουν ρυθμιστεί κανάλια
web-dashboard-active = Ενεργό
web-dashboard-inactive = Ανενεργό
web-dashboard-no_components = Δεν αναφέρονται στοιχεία
web-dashboard-restarts = Επανεκκινήσεις
web-dashboard-tab_overview = Επισκόπηση
web-dashboard-tab_sessions = Συνεδρίες
web-dashboard-tab_channels = Κανάλια
web-dashboard-sessions_title = Ενεργές συνεδρίες
web-dashboard-no_sessions = Δεν υπάρχουν ενεργές συνεδρίες
web-dashboard-no_channels_detail = Δεν υπάρχουν διαθέσιμες λεπτομέρειες καναλιών
web-dashboard-loading_sessions = Φόρτωση συνεδριών...
web-dashboard-loading_channels = Φόρτωση καναλιών...
web-dashboard-load_sessions_error = Αποτυχία φόρτωσης συνεδριών
web-dashboard-load_channels_error = Αποτυχία φόρτωσης καναλιών

# Settings
web-settings-title = Ρυθμίσεις
web-settings-tab-appearance = Εμφάνιση
web-settings-tab-typography = Τυπογραφία
web-settings-appearance = Εμφάνιση
web-settings-typography = Τυπογραφία
web-settings-fontUi = Γραμματοσειρά UI
web-settings-fontMono = Γραμματοσειρά κώδικα
web-settings-fontSize = Μέγεθος γραμματοσειράς UI
web-settings-fontMonoSize = Μέγεθος γραμματοσειράς κώδικα
web-settings-preview = Προεπισκόπηση
web-settings-previewText = Ξεσκεπάζω τη ψυχοφθόρα βδελυγμία.
web-settings-language = Γλώσσα

# Theme
web-theme-mode = Λειτουργία θέματος
web-theme-accent = Χρώμα τονισμού
web-theme-system = Σύστημα
web-theme-dark = Σκοτεινό
web-theme-light = Φωτεινό
web-theme-oled = OLED Μαύρο
