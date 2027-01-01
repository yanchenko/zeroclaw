### Dashboard translations. English provides the fallback for missing entries.

web-voice-sample_text = Halo. Ini adalah contoh suara yang dipilih.
web-sidebar-update_available = Pembaruan tersedia
web-upgrade-title = Tingkatkan
web-upgrade-current = Saat ini
web-upgrade-latest = Terbaru
web-upgrade-up_to_date = Anda menggunakan versi terbaru.
web-upgrade-notes = Catatan rilis
web-upgrade-check_failed = Gagal memeriksa pembaruan
web-upgrade-open_release = Lihat rilis
web-upgrade-close = Tutup
web-upgrade-checking = Memeriksa pembaruan…
web-upgrade-do_upgrade = Tingkatkan sekarang
web-upgrade-confirm = Konfirmasi peningkatan
web-upgrade-cancel = Batal
web-upgrade-confirm_body = Ini mengunduh dan mengganti biner yang sedang berjalan. Versi sebelumnya dicadangkan. Anda perlu memulai ulang layanan untuk menerapkannya (atau aktifkan mulai ulang otomatis di bawah supervisor).
web-upgrade-auto_restart = Mulai ulang otomatis setelah peningkatan
web-upgrade-self_respawn_note = Tidak ada supervisor di sini — daemon memulai ulang dirinya sendiri. Jika versi baru gagal dijalankan, layanan tetap mati (pulihkan dari cadangan .bak).
web-upgrade-manual_note = Setelah peningkatan, mulai ulang layanan untuk menerapkannya:
web-upgrade-upgrading = Meningkatkan…
web-upgrade-restarting = Memulai ulang layanan…
web-upgrade-log = Log
web-upgrade-done = Peningkatan selesai
web-upgrade-now_running = sekarang berjalan
web-upgrade-restart_to_apply = Mulai ulang untuk menerapkan:
web-upgrade-failed = Peningkatan gagal
web-upgrade-disabled = Peningkatan mandiri dinonaktifkan pada gateway ini (atur gateway.allow_self_upgrade).
web-upgrade-checks_disabled = Pemeriksaan pembaruan otomatis dinonaktifkan (atur gateway.check_updates).
web-upgrade-recheck = Periksa lagi
web-upgrade-restart_waiting = Menunggu proses baru kembali online
web-upgrade-restart_elapsed = Berlalu
web-upgrade-reloading = Memuat ulang dasbor…
web-upgrade-phase-preflight = Prapemeriksaan
web-upgrade-phase-download = Unduh
web-upgrade-phase-backup = Cadangan
web-upgrade-phase-verify = Verifikasi
web-upgrade-phase-swap = Tukar
web-upgrade-phase-cleanup = Pembersihan

# Navigation
web-nav-dashboard = Dasbor
web-nav-agent = Agen
web-nav-agents = Agen
web-nav-tools = Alat
web-nav-cron = Tugas Terjadwal
web-nav-integrations = Integrasi
web-nav-skills = Keterampilan
web-nav-memory = Memori
web-nav-config = Config
web-nav-logs = Log
web-nav-doctor = Dokter
web-nav-canvas = Canvas
web-nav-acp = ACP

# Dashboard
web-dashboard-uptime = Waktu Aktif
web-dashboard-gateway_port = Port Gateway
web-dashboard-channels = Saluran
web-dashboard-health = Kesehatan

# Agent / Chat
web-agent-send = Kirim
web-agent-start_conversation = Kirim pesan untuk memulai percakapan
web-agent-type_message = Ketik pesan...
web-agent-connecting = Menghubungkan...
web-agent-connection_error = Kesalahan koneksi. Mencoba menghubungkan ulang...
web-agent-tool_call_prefix = [Panggilan Alat]
web-agent-tool_result_prefix = [Hasil Alat]
web-agent-error_prefix = [Kesalahan]
web-agent-unknown_error = Kesalahan tidak diketahui
web-agent-send_error = Gagal mengirim pesan. Silakan coba lagi.
web-agent-copy_message = Salin pesan
web-agent-connected_status = Terhubung
web-agent-disconnected_status = Terputus

# Slash commands
web-agent-cmd_unknown = { "Perintah tidak dikenal: {cmd}. Ketik /help untuk melihat perintah yang tersedia." }
web-agent-cmd_help_header = Perintah yang tersedia:
web-agent-cmd_help_help = tampilkan daftar perintah ini
web-agent-cmd_help_clear = hapus percakapan
web-agent-cmd_help_model = tampilkan atau ganti model aktif
web-agent-cmd_cleared = Percakapan dihapus.
web-agent-cmd_model_current = { "Model saat ini: {model}" }
web-agent-cmd_model_none = Tidak ada model yang dipilih saat ini.
web-agent-cmd_model_available = { "Model yang tersedia: {models}" }
web-agent-cmd_model_unknown = { "Model tidak dikenal: {model}. Model yang tersedia: {models}" }
web-agent-cmd_model_switching = { "Beralih ke model: {model}…" }
web-agent-cmd_model_busy = Pergantian model sudah berlangsung. Harap tunggu hingga selesai.
web-agent-cmd_model_failed = { "Gagal beralih ke model: {model}." }
web-agent-cmd_help_escape = Tip: untuk mengirim pesan yang dimulai dengan /, ketik // sebagai gantinya (misalnya //foo akan mengirim /foo).
web-agent-cmd_hint_title = Perintah

# Tools
web-tools-title = Alat yang Tersedia
web-tools-name = Nama
web-tools-search = Cari alat...
web-tools-empty = Tidak ada alat yang tersedia.
web-tools-agent_tools = Alat Agen
web-tools-cli_tools = Alat CLI
web-tools-parameter_schema = Skema Parameter
web-tools-path = Jalur
web-tools-version = Versi
web-tools-category = Kategori
web-tools-load_error = Gagal memuat alat

# Cron
web-cron-scheduled_tasks = Tugas Terjadwal
web-cron-add_job = Tambah Tugas
web-cron-add_modal_title = Tambah Tugas Cron
web-cron-delete = Hapus
web-cron-name = Nama
web-cron-name_optional = Nama (opsional)
web-cron-command = Perintah
web-cron-command_required = Perintah
web-cron-schedule_required = Jadwal
web-cron-next_run = Eksekusi Berikutnya
web-cron-last_status = Status Terakhir
web-cron-enabled = Diaktifkan
web-cron-enabled_status = Diaktifkan
web-cron-disabled_status = Dinonaktifkan
web-cron-empty = Tidak ada tugas terjadwal.
web-cron-confirm_delete = Apakah Anda yakin ingin menghapus tugas ini?
web-cron-load_error = Gagal memuat tugas Cron
web-cron-validation_error = Jadwal dan perintah wajib diisi.
web-cron-add_error = Gagal menambah tugas
web-cron-delete_error = Gagal menghapus tugas
web-cron-cancel = Batal
web-cron-adding = Menambahkan...
web-cron-id = ID
web-cron-actions = Tindakan
web-cron-loading_run_history = Memuat riwayat eksekusi...
web-cron-load_run_history_error = Gagal memuat riwayat eksekusi
web-cron-no_runs = Belum ada eksekusi tercatat.
web-cron-recent_runs = Eksekusi Terbaru
web-cron-yes = Ya
web-cron-no = Tidak
web-cron-edit = Edit
web-cron-edit_modal_title = Edit Tugas Cron
web-cron-edit_error = Gagal memperbarui tugas
web-cron-saving = Menyimpan...
web-cron-save = Simpan
web-cron-job_type = Jenis Tugas
web-cron-job_type_shell = Shell
web-cron-job_type_agent = Agen
web-cron-prompt_required = Prompt
web-cron-prompt_placeholder = mis. Rangkum log sistem terbaru
web-cron-prompt_required_error = Prompt diperlukan untuk tugas agen.
web-cron-command_required_error = Perintah diperlukan untuk tugas shell.
web-cron-model_optional = Model (opsional)
web-cron-model_placeholder = mis. gpt-4o (gunakan default jika kosong)
web-cron-session_target = Target Sesi
web-cron-session_isolated = Terisolasi
web-cron-session_main = Utama
web-cron-allowed_tools_optional = Alat yang Diizinkan (opsional)
web-cron-uses_memory = Gunakan Memori
web-cron-uses_memory_help = Aktifkan akses memori untuk pekerjaan terjadwal ini (default: diaktifkan)
web-cron-trigger = Jalankan sekarang
web-cron-trigger_error = Gagal memicu tugas
web-cron-dismiss = Tutup

# Integrations
web-integrations-title = Integrasi
web-integrations-empty = Tidak ada integrasi ditemukan.
web-integrations-load_error = Gagal memuat integrasi
web-integrations-status_active = Aktif
web-integrations-status_available = Tersedia

# Config

# Logs
web-logs-title = Log Langsung
web-logs-pause = Jeda
web-logs-resume = Lanjutkan
web-logs-events = peristiwa

# Doctor
web-doctor-diagnostics_title = Diagnostik
web-doctor-run_diagnostics = Jalankan Diagnostik
web-doctor-running_btn = Menjalankan...
web-doctor-running_desc = Menjalankan diagnostik...
web-doctor-running_hint = Ini mungkin memerlukan beberapa detik.
web-doctor-issues_found = Masalah Ditemukan
web-doctor-warnings_summary = Peringatan
web-doctor-all_clear = Semua Baik
web-doctor-system_diagnostics = Diagnostik Sistem
web-doctor-empty_hint = Klik "Jalankan Diagnostik" untuk memeriksa instalasi ZeroClaw Anda.

# Auth / Pairing
web-auth-logout = Keluar

# Dashboard sign-in
web-auth-signin-with = { "Masuk dengan {provider}" }
web-auth-signin-redirecting = Mengalihkan…
web-auth-signin-or_pair = atau pasangkan browser ini
web-auth-signin-signed_out_note = { "Anda telah keluar dari ZeroClaw. Anda mungkin masih masuk di {provider}." }
web-auth-signin-session_ended = Sesi Anda telah berakhir. Masuk lagi untuk melanjutkan.
web-auth-signin-pairing_status_host = Masukkan kode pemasangan dari host gateway
web-auth-signin-pairing_status_checking = Memeriksa status pemasangan…
web-auth-signin-pairing_status_ready = Kode pemasangan Anda — klik Pasangkan untuk terhubung
web-auth-signin-pairing_recovery = { "Sebelum browser ini dapat dipasangkan, buat kode di mesin yang menjalankan gateway. Jalankan: {command}" }
web-auth-sign_out = Keluar
web-auth-sign_out_failed = Tidak dapat keluar. Periksa koneksi Anda dan coba lagi.
web-auth-account-menu = Akun
web-auth-account-signed_in_with = { "Sudah masuk melalui {provider}" }
web-auth-account-admin = Administrator
web-auth-account-sign_out_note = { "Hanya mengeluarkan Anda dari ZeroClaw, bukan dari {provider}." }
web-auth-reauth-expiring = Sesi masuk Anda berakhir dalam kurang dari 2 menit.
web-auth-reauth-sign_in_again = Masuk lagi
web-auth-reauth-title = Sesi masuk Anda telah kedaluwarsa
web-auth-reauth-body = { "Masuk lagi dengan {provider} untuk melanjutkan. Halaman ini dan apa yang sedang Anda ketik tetap seperti semula." }
web-auth-reauth-waiting = Selesaikan proses masuk di jendela yang terbuka.
web-auth-reauth-check_again = Periksa lagi
web-auth-reauth-popup_blocked = Browser Anda memblokir jendela masuk. Izinkan pop-up untuk situs ini lalu coba lagi, atau lanjutkan di tab ini (perubahan yang belum disimpan di halaman ini mungkin hilang).
web-auth-reauth-continue_here = Lanjutkan di tab ini
web-auth-not_available = Tidak tersedia untuk akun Anda
web-auth-not_available_body = Akun Anda tidak memiliki akses ke halaman ini. Mintalah kepada administrator jika Anda memerlukannya.
web-auth-not_available_pairing = Halaman ini memerlukan browser yang dipasangkan. Halaman ini tidak tersedia saat Anda masuk melalui penyedia.
web-agents_list-available_description = Agen yang dapat Anda ajak mengobrol.
web-agents_list-available_empty = Tidak ada agen yang tersedia untuk akun Anda.
web-agent-availability_load_failed = Tidak dapat memeriksa apakah akun Anda dapat menggunakan agen ini.
web-agent-conversation_limit = Semua percakapan Anda terbuka di tab atau panel lain. Tutup salah satunya, lalu coba lagi.
web-agent-conversation_ended = Percakapan ini telah berakhir. Pesannya tetap di sini; kirim pesan untuk memulai percakapan baru.
web-agent-conversation_ends_with_page = Percakapan ini berakhir saat Anda meninggalkan atau memuat ulang halaman ini, atau keluar.
web-agent-ready_status = Siap
web-agent-conversation_started_over = Percakapan ini dimulai ulang. Agen tidak lagi memiliki pesan sebelumnya.

# Common
web-common-loading = Memuat...
web-common-retry = Coba Lagi
web-common-cancel = Batal
web-common-confirm = Konfirmasi
web-common-save = Simpan
web-common-delete = Hapus
web-common-edit = Edit
web-common-close = Tutup
web-common-refresh = Segarkan
web-common-back = Kembali
web-common-name = Nama
web-common-status = Status

# Dashboard
web-dashboard-since_last_restart = Sejak restart terakhir
web-dashboard-cost_overview = Ringkasan Biaya
web-dashboard-filter_active = Aktif
web-dashboard-filter_all = Semua
web-dashboard-no_active_channels = Tidak ada saluran aktif
web-dashboard-component_health = Kesehatan Komponen
web-dashboard-load_error = Gagal memuat dasbor
web-dashboard-session_label = Sesi
web-dashboard-daily_label = Harian
web-dashboard-monthly_label = Bulanan
web-dashboard-total_tokens_label = Total Token
web-dashboard-requests_label = Permintaan
web-dashboard-no_channels = Tidak ada saluran terkonfigurasi
web-dashboard-active = Aktif
web-dashboard-inactive = Tidak Aktif
web-dashboard-no_components = Tidak ada komponen yang melapor
web-dashboard-restarts = Restart
web-dashboard-tab_overview = Ringkasan
web-dashboard-tab_sessions = Sesi
web-dashboard-tab_channels = Saluran
web-dashboard-sessions_title = Sesi Aktif
web-dashboard-no_sessions = Tidak ada sesi aktif
web-dashboard-no_channels_detail = Tidak ada detail saluran tersedia
web-dashboard-loading_sessions = Memuat sesi...
web-dashboard-loading_channels = Memuat saluran...
web-dashboard-load_sessions_error = Gagal memuat sesi
web-dashboard-load_channels_error = Gagal memuat saluran

# Settings
web-settings-title = Pengaturan
web-settings-tab-appearance = Tampilan
web-settings-tab-typography = Tipografi
web-settings-appearance = Tampilan
web-settings-typography = Tipografi
web-settings-fontUi = Font UI
web-settings-fontMono = Font Kode
web-settings-fontSize = Ukuran Font UI
web-settings-fontMonoSize = Ukuran Font Kode
web-settings-preview = Pratinjau
web-settings-previewText = Rubah cokelat cepat melompati anjing yang malas.
web-settings-language = Bahasa

# Theme
web-theme-mode = Mode Tema
web-theme-accent = Warna Aksen
web-theme-system = Sistem
web-theme-dark = Gelap
web-theme-light = Terang
web-theme-oled = Hitam OLED
