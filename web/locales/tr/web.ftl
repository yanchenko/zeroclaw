### Dashboard translations. English provides the fallback for missing entries.

web-voice-sample_text = Merhaba. Bu, seçilen sesin bir örneğidir.
web-sidebar-update_available = Güncelleme mevcut
web-upgrade-title = Yükselt
web-upgrade-current = Geçerli
web-upgrade-latest = En son
web-upgrade-up_to_date = En son sürümü kullanıyorsunuz.
web-upgrade-notes = Sürüm notları
web-upgrade-check_failed = Güncellemeler denetlenemedi
web-upgrade-open_release = Sürümü görüntüle
web-upgrade-close = Kapat
web-upgrade-checking = Güncellemeler denetleniyor…
web-upgrade-do_upgrade = Şimdi yükselt
web-upgrade-confirm = Yükseltmeyi onayla
web-upgrade-cancel = İptal
web-upgrade-confirm_body = Bu, çalışan ikili dosyayı indirip değiştirir. Önceki sürüm yedeklenir. Uygulamak için hizmeti yeniden başlatmanız gerekir (veya bir yönetici altında otomatik yeniden başlatmayı etkinleştirin).
web-upgrade-auto_restart = Yükseltmeden sonra otomatik yeniden başlat
web-upgrade-self_respawn_note = Burada yönetici yok — arka plan hizmeti kendini yeniden başlatır. Yeni sürüm başlamazsa hizmet kapalı kalır (.bak yedeğinden geri yükleyin).
web-upgrade-manual_note = Yükseltmeden sonra uygulamak için hizmeti yeniden başlatın:
web-upgrade-upgrading = Yükseltiliyor…
web-upgrade-restarting = Hizmet yeniden başlatılıyor…
web-upgrade-log = Günlük
web-upgrade-done = Yükseltme tamamlandı
web-upgrade-now_running = şimdi çalışıyor
web-upgrade-restart_to_apply = Uygulamak için yeniden başlat:
web-upgrade-failed = Yükseltme başarısız
web-upgrade-disabled = Bu ağ geçidinde kendi kendine yükseltme devre dışı (gateway.allow_self_upgrade ayarlayın).
web-upgrade-checks_disabled = Otomatik güncelleme kontrolleri devre dışı (gateway.check_updates ayarlayın).
web-upgrade-recheck = Tekrar denetle
web-upgrade-restart_waiting = Yeni sürecin yeniden çevrimiçi olması bekleniyor
web-upgrade-restart_elapsed = Geçen süre
web-upgrade-reloading = Pano yeniden yükleniyor…
web-upgrade-phase-preflight = Ön kontrol
web-upgrade-phase-download = İndirme
web-upgrade-phase-backup = Yedek
web-upgrade-phase-verify = Doğrulama
web-upgrade-phase-swap = Değiştirme
web-upgrade-phase-cleanup = Temizleme

# Navigation
web-nav-dashboard = Kontrol Paneli
web-nav-agent = Ajan
web-nav-agents = Ajan
web-nav-tools = Araçlar
web-nav-cron = Zamanlanmış Görevler
web-nav-integrations = Entegrasyonlar
web-nav-skills = Beceri
web-nav-memory = Hafıza
web-nav-config = Config
web-nav-logs = Kayıtlar
web-nav-doctor = Doktor
web-nav-canvas = Tuval
web-nav-acp = ACP

# Dashboard
web-dashboard-uptime = Çalışma Süresi
web-dashboard-gateway_port = Ağ Geçidi Portu
web-dashboard-channels = Kanallar
web-dashboard-health = Sağlık
web-dashboard-since_last_restart = Son Yeniden Başlatmadan Beri
web-dashboard-cost_overview = Maliyet Genel Bakışı
web-dashboard-filter_active = Aktif
web-dashboard-filter_all = Tümü
web-dashboard-no_active_channels = Aktif kanal yok
web-dashboard-component_health = Bileşen Sağlığı
web-dashboard-load_error = Kontrol paneli yüklenemedi
web-dashboard-session_label = Oturum
web-dashboard-daily_label = Günlük
web-dashboard-monthly_label = Aylık
web-dashboard-total_tokens_label = Toplam Token
web-dashboard-requests_label = İstekler
web-dashboard-no_channels = Kanal yapılandırılmamış
web-dashboard-active = Aktif
web-dashboard-inactive = Aktif Değil
web-dashboard-no_components = Bileşen raporlamıyor
web-dashboard-restarts = Yeniden Başlatmalar
web-dashboard-tab_overview = Genel Bakış
web-dashboard-tab_sessions = Oturumlar
web-dashboard-tab_channels = Kanallar
web-dashboard-sessions_title = Aktif Oturumlar
web-dashboard-no_sessions = Aktif oturum yok
web-dashboard-no_channels_detail = Kanal ayrıntısı yok
web-dashboard-loading_sessions = Oturumlar yükleniyor...
web-dashboard-loading_channels = Kanallar yükleniyor...
web-dashboard-load_sessions_error = Oturumlar yüklenemedi
web-dashboard-load_channels_error = Kanallar yüklenemedi

# Agent / Chat
web-agent-send = Gönder
web-agent-start_conversation = Sohbeti başlatmak için mesaj gönderin
web-agent-type_message = Bir mesaj yazın...
web-agent-connecting = Bağlanıyor...
web-agent-connection_error = Bağlantı hatası. Yeniden bağlanmaya çalışılıyor...
web-agent-tool_call_prefix = [Araç Çağrısı]
web-agent-tool_result_prefix = [Araç Sonucu]
web-agent-error_prefix = [Hata]
web-agent-unknown_error = Bilinmeyen hata
web-agent-send_error = Mesaj gönderilemedi. Lütfen tekrar deneyin.
web-agent-copy_message = Mesajı kopyala
web-agent-connected_status = Bağlandı
web-agent-disconnected_status = Bağlantı kesildi

# Slash commands
web-agent-cmd_unknown = { "Bilinmeyen komut: {cmd}. Kullanılabilir komutları görmek için /help yazın." }
web-agent-cmd_help_header = Kullanılabilir komutlar:
web-agent-cmd_help_help = bu komut listesini göster
web-agent-cmd_help_clear = sohbeti temizle
web-agent-cmd_help_model = aktif modeli göster veya değiştir
web-agent-cmd_cleared = Sohbet temizlendi.
web-agent-cmd_model_current = { "Mevcut model: {model}" }
web-agent-cmd_model_none = Şu anda seçili bir model yok.
web-agent-cmd_model_available = { "Kullanılabilir modeller: {models}" }
web-agent-cmd_model_unknown = { "Bilinmeyen model: {model}. Kullanılabilir modeller: {models}" }
web-agent-cmd_model_switching = { "Modele geçiliyor: {model}…" }
web-agent-cmd_model_busy = Bir model değişikliği zaten devam ediyor. Lütfen bitmesini bekleyin.
web-agent-cmd_model_failed = { "Modele geçiş başarısız: {model}." }
web-agent-cmd_help_escape = İpucu: / ile başlayan bir mesaj göndermek için bunun yerine // yazın (örn. //foo, /foo gönderir).
web-agent-cmd_hint_title = Komutlar

# Tools
web-tools-title = Mevcut Araçlar
web-tools-name = Ad
web-tools-search = Araç ara...
web-tools-empty = Araç bulunamadı.
web-tools-agent_tools = Ajan Araçları
web-tools-cli_tools = CLI Araçları
web-tools-parameter_schema = Parametre Şeması
web-tools-path = Yol
web-tools-version = Sürüm
web-tools-category = Kategori
web-tools-load_error = Araçlar yüklenemedi

# Cron
web-cron-scheduled_tasks = Zamanlanmış Görevler
web-cron-add_job = Görev Ekle
web-cron-add_modal_title = Cron Görevi Ekle
web-cron-delete = Sil
web-cron-name = Ad
web-cron-name_optional = Ad (isteğe bağlı)
web-cron-command = Komut
web-cron-command_required = Komut
web-cron-schedule_required = Zamanlama
web-cron-next_run = Sonraki Çalıştırma
web-cron-last_status = Son Durum
web-cron-enabled = Etkin
web-cron-enabled_status = Etkin
web-cron-disabled_status = Devre Dışı
web-cron-empty = Zamanlanmış görev bulunamadı.
web-cron-confirm_delete = Bu görevi silmek istediğinizden emin misiniz?
web-cron-load_error = Cron görevleri yüklenemedi
web-cron-validation_error = Zamanlama ve komut gereklidir.
web-cron-add_error = Görev eklenemedi
web-cron-delete_error = Görev silinemedi
web-cron-cancel = İptal
web-cron-adding = Ekleniyor...
web-cron-id = ID
web-cron-actions = İşlemler
web-cron-loading_run_history = Çalıştırma geçmişi yükleniyor...
web-cron-load_run_history_error = Çalıştırma geçmişi yüklenemedi
web-cron-no_runs = Henüz çalıştırma kaydı yok.
web-cron-recent_runs = Son Çalıştırmalar
web-cron-yes = Evet
web-cron-no = Hayır
web-cron-edit = Düzenle
web-cron-edit_modal_title = Cron Görevini Düzenle
web-cron-edit_error = Görev güncellenemedi
web-cron-saving = Kaydediliyor...
web-cron-save = Kaydet
web-cron-job_type = Görev Türü
web-cron-job_type_shell = Shell
web-cron-job_type_agent = Ajan
web-cron-prompt_required = İstem
web-cron-prompt_placeholder = ör. En son sistem günlüklerini özetle
web-cron-prompt_required_error = Ajan görevleri için istem gereklidir.
web-cron-command_required_error = Shell görevleri için komut gereklidir.
web-cron-model_optional = Model (isteğe bağlı)
web-cron-model_placeholder = ör. gpt-4o (boş bırakılırsa varsayılan kullanılır)
web-cron-session_target = Oturum Hedefi
web-cron-session_isolated = İzole
web-cron-session_main = Ana
web-cron-allowed_tools_optional = İzin Verilen Araçlar (isteğe bağlı)
web-cron-uses_memory = Bellek Kullan
web-cron-uses_memory_help = Bu zamanlanmış görev için bellek erişimini etkinleştir (varsayılan: etkin)
web-cron-trigger = Şimdi çalıştır
web-cron-trigger_error = Görev tetiklenemedi
web-cron-dismiss = Kapat

# Integrations
web-integrations-title = Entegrasyonlar
web-integrations-empty = Entegrasyon bulunamadı.
web-integrations-load_error = Entegrasyonlar yüklenemedi
web-integrations-status_active = Aktif
web-integrations-status_available = Mevcut

# Config

# Logs
web-logs-title = Canlı Kayıtlar
web-logs-pause = Duraklat
web-logs-resume = Devam Et
web-logs-events = olay

# Doctor
web-doctor-diagnostics_title = Tanılar
web-doctor-run_diagnostics = Tanı Çalıştır
web-doctor-running_btn = Çalıştırılıyor...
web-doctor-running_desc = Tanı çalıştırılıyor...
web-doctor-running_hint = Bu birkaç saniye sürebilir.
web-doctor-issues_found = Sorunlar Bulundu
web-doctor-warnings_summary = Uyarılar
web-doctor-all_clear = Her Şey Yolunda
web-doctor-system_diagnostics = Sistem Tanıları
web-doctor-empty_hint = ZeroClaw kurulumunuzu kontrol etmek için "Tanı Çalıştır" düğmesine tıklayın.

# Auth / Pairing
web-auth-logout = Çıkış Yap

# Dashboard sign-in
web-auth-signin-with = { "{provider} ile oturum aç" }
web-auth-signin-redirecting = Yönlendiriliyor…
web-auth-signin-or_pair = veya bu tarayıcıyı eşleştirin
web-auth-signin-signed_out_note = { "ZeroClaw oturumunuz kapatıldı. {provider} üzerinde hâlâ oturumunuz açık olabilir." }
web-auth-signin-session_ended = Oturumunuz sona erdi. Devam etmek için yeniden oturum açın.
web-auth-signin-pairing_status_host = Ağ geçidi ana bilgisayarındaki eşleştirme kodunu girin
web-auth-signin-pairing_status_checking = Eşleştirme durumu denetleniyor…
web-auth-signin-pairing_status_ready = Eşleştirme kodunuz — bağlanmak için Eşleştir düğmesine tıklayın
web-auth-signin-pairing_recovery = { "Bu tarayıcı eşleşmeden önce, ağ geçidini çalıştıran makinede bir kod oluşturun. Çalıştırın: {command}" }
web-auth-sign_out = Oturumu kapat
web-auth-sign_out_failed = Oturum kapatılamadı. Bağlantınızı kontrol edip tekrar deneyin.
web-auth-account-menu = Hesap
web-auth-account-signed_in_with = { "{provider} ile oturum açıldı" }
web-auth-account-admin = Yönetici
web-auth-account-sign_out_note = { "Yalnızca ZeroClaw oturumunuzu kapatır, {provider} oturumunuzu kapatmaz." }
web-auth-reauth-expiring = Oturumunuzun süresi 2 dakikadan kısa bir süre içinde dolacak.
web-auth-reauth-sign_in_again = Yeniden oturum aç
web-auth-reauth-title = Oturumunuzun süresi doldu
web-auth-reauth-body = { "Devam etmek için {provider} ile yeniden oturum açın. Bu sayfa ve yazdıklarınız olduğu gibi kalır." }
web-auth-reauth-waiting = Açılan pencerede oturum açmayı tamamlayın.
web-auth-reauth-check_again = Yeniden kontrol et
web-auth-reauth-popup_blocked = Tarayıcınız oturum açma penceresini engelledi. Bu site için açılır pencerelere izin verip tekrar deneyin veya bu sekmede devam edin (bu sayfadaki kaydedilmemiş değişiklikler kaybolabilir).
web-auth-reauth-continue_here = Bu sekmede devam et
web-auth-not_available = Hesabınız için kullanılamıyor
web-auth-not_available_body = Hesabınızın bu sayfaya erişimi yok. Gerekirse bir yöneticiye başvurun.
web-auth-not_available_pairing = Bu sayfa eşleştirilmiş bir tarayıcı gerektirir. Bir sağlayıcıyla oturum açtığınızda kullanılamaz.
web-agents_list-available_description = Sohbet edebileceğiniz ajanlar.
web-agents_list-available_empty = Hesabınız için kullanılabilir ajan yok.
web-agent-availability_load_failed = Hesabınızın bu ajanı kullanıp kullanamayacağı kontrol edilemedi.
web-agent-conversation_limit = Tüm konuşmalarınız başka sekmelerde veya bölmelerde açık. Birini kapatıp tekrar deneyin.
web-agent-conversation_ended = Bu konuşma sona erdi. Mesajları burada kalır; yeni bir konuşma başlatmak için bir mesaj gönderin.
web-agent-conversation_ends_with_page = Bu sayfadan ayrıldığınızda, sayfayı yeniden yüklediğinizde veya oturumu kapattığınızda bu konuşma sona erer.
web-agent-ready_status = Hazır
web-agent-conversation_started_over = Bu konuşma yeniden başladı. Ajan artık önceki mesajlara sahip değil.
web-pairing-title = Cihaz Eşleştirme
web-pairing-pair_new_device = Yeni Cihaz Eşleştir
web-pairing-pairing_code = Eşleştirme Kodu
web-pairing-code_hint = Bu kodu yeni cihazda girin
web-pairing-paired_devices = Eşleştirilmiş Cihazlar
web-pairing-no_devices = Eşleştirilmiş cihaz yok.
web-pairing-name = Ad
web-pairing-type = Tür
web-pairing-paired = Eşleştirilme
web-pairing-last_seen = Son Görülme
web-pairing-actions = İşlemler
web-pairing-load_error = Cihazlar yüklenemedi
web-pairing-generate_error = Eşleştirme kodu oluşturulamadı
web-pairing-revoke_error = Cihaz iptal edilemedi

# Common
web-common-loading = Yükleniyor...
web-common-retry = Tekrar Dene
web-common-cancel = İptal
web-common-confirm = Onayla
web-common-save = Kaydet
web-common-delete = Sil
web-common-edit = Düzenle
web-common-close = Kapat
web-common-refresh = Yenile
web-common-back = Geri
web-common-name = Ad
web-common-status = Durum

# Settings
web-settings-title = Ayarlar
web-settings-tab-appearance = Görünüm
web-settings-tab-typography = Tipografi
web-settings-appearance = Görünüm
web-settings-typography = Tipografi
web-settings-fontUi = Arayüz Yazı Tipi
web-settings-fontMono = Kod Yazı Tipi
web-settings-fontSize = Arayüz Boyutu
web-settings-fontMonoSize = Kod Boyutu
web-settings-preview = Önizleme
web-settings-previewText = Tembel köpek üzerinde hızlı kahverengi tilki zıplar.
web-settings-language = Dil

# Theme
web-theme-mode = Tema Modu
web-theme-accent = Vurgu Rengi
web-theme-system = Sistem
web-theme-dark = Koyu
web-theme-light = Açık
web-theme-oled = OLED Siyah
