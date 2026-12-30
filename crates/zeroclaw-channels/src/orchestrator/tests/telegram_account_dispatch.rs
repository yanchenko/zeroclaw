//! Actual shared dispatcher tests for the opt-in account channel with a
//! trusted synthetic transport and real SQLite receipt storage.
use super::*;
use crate::telegram_account::{
    AccountChannelOptions, AccountEnrollment, DeferredMediaDescriptor, NativeIdentityEpoch,
    SubmissionOutcome, TelegramAccountChannel, TextUpdate, VerifiedIdentity,
};
use std::sync::Mutex as StdMutex;
use std::time::Instant;

const ALIAS: &str = "private";
const KIND: &str = "telegram_account";
const OWNER: &str = "42";

struct AccountFixture {
    channel: Arc<TelegramAccountChannel>,
    sends: Arc<StdMutex<Vec<String>>>,
    epoch: NativeIdentityEpoch,
}
impl std::ops::Deref for AccountFixture {
    type Target = TelegramAccountChannel;
    fn deref(&self) -> &Self::Target {
        &self.channel
    }
}
impl AccountFixture {
    async fn open(db: &std::path::Path) -> Self {
        Self::open_with_options(db, AccountChannelOptions::default()).await
    }
    async fn open_with_options(db: &std::path::Path, options: AccountChannelOptions) -> Self {
        let (channel, mut outbound) = TelegramAccountChannel::open_with_options(
            ALIAS.into(),
            AccountEnrollment {
                account_generation: 1,
                self_id: 11,
                owner_id: 42,
                owner_chat_id: 42,
            },
            db.to_owned(),
            options,
        )
        .await
        .unwrap();
        let ticket = channel.begin_authorization().await.unwrap();
        let epoch = channel
            .verify_native_identity(
                ticket,
                VerifiedIdentity {
                    self_id: 11,
                    owner_id: 42,
                    owner_chat_id: 42,
                    ordinary_private: true,
                    document_permission: None,
                    voice_note_permission: None,
                },
            )
            .await
            .unwrap();
        channel.set_consent(true, true).await.unwrap();
        let channel = Arc::new(channel);
        let weak = Arc::downgrade(&channel);
        let sends = Arc::new(StdMutex::new(Vec::new()));
        let sink = sends.clone();
        tokio::spawn(async move {
            while let Some(offer) = outbound.recv().await {
                let Some(channel) = weak.upgrade() else {
                    break;
                };
                if let Ok(command) = channel.claim_outbound(offer).await {
                    assert_eq!(command.chat_id, 42);
                    sink.lock().unwrap().push(command.text.clone());
                    command.complete(SubmissionOutcome::Delivered);
                }
            }
        });
        Self {
            channel,
            sends,
            epoch,
        }
    }
    async fn candidate(
        &self,
        key: u64,
        body: &str,
        received: Instant,
    ) -> anyhow::Result<ChannelMessage> {
        self.channel.test_candidate(key, body, received).await
    }
    async fn revoke(&self) {
        self.channel.set_consent(false, true).await.unwrap();
    }
    fn sent_count(&self) -> usize {
        self.sends.lock().unwrap().len()
    }
}
async fn context(
    f: Arc<AccountFixture>,
    observer: Arc<RecordingObserver>,
    hooks: Option<Arc<zeroclaw_runtime::hooks::HookRunner>>,
) -> Arc<ChannelRuntimeContext> {
    context_with_provider(f, observer, hooks, Arc::new(DummyModelProvider)).await
}
async fn context_with_provider(
    f: Arc<AccountFixture>,
    observer: Arc<RecordingObserver>,
    hooks: Option<Arc<zeroclaw_runtime::hooks::HookRunner>>,
    provider: Arc<dyn ModelProvider>,
) -> Arc<ChannelRuntimeContext> {
    let channel: Arc<dyn Channel> = f.channel.clone();
    let mut ctx = test_runtime_ctx_with_observer(
        channel.clone(),
        provider,
        zeroclaw_config::schema::Config::default(),
        zeroclaw_config::schema::AliasedAgentConfig::default(),
        "test-provider",
        hooks,
        observer,
    );
    // Actual exact composite registration in the dispatcher fixture. The
    // private route guard rejects misses/fallbacks; no production factory yet.
    let key = format!("{KIND}.{ALIAS}");
    Arc::get_mut(&mut ctx).unwrap().channels_by_name =
        Arc::new(HashMap::from([(key.clone(), channel.clone())]));
    assert!(Arc::ptr_eq(
        ctx.channels_by_name.get(&key).unwrap(),
        &channel
    ));
    let mut canonical = ChannelMessage::new("canonical-projection", OWNER, OWNER, "", KIND, 100);
    canonical.channel_alias = Some(ALIAS.into());
    let history = runtime_conversation_history_key(&ctx, &canonical);
    f.bind_owner_route(ctx.agent_alias.to_string(), history)
        .await
        .unwrap();
    ctx
}

async fn dispatch(ctx: Arc<ChannelRuntimeContext>, msgs: Vec<ChannelMessage>) {
    let key = format!("{KIND}.{ALIAS}");
    let agent = ctx.agent_alias.to_string();
    let router = AgentRouter::multi(
        HashMap::from([(agent.clone(), ctx)]),
        HashMap::from([(key, agent)]),
        None,
        None,
        None,
    );
    let (tx, rx) = tokio::sync::mpsc::channel(msgs.len().max(1));
    for msg in msgs {
        tx.send(msg).await.unwrap();
    }
    drop(tx);
    run_message_dispatch_loop(rx, router, 1).await;
}

#[tokio::test]
async fn telegram_account_dispatch_single_real_agent_bracket_and_durable_reopen() {
    let dir = crate::telegram_account::private_test_dir();
    let db = dir.path().join("receipts.sqlite");
    let f = Arc::new(AccountFixture::open(&db).await);
    let observer = Arc::new(RecordingObserver::default());
    let ctx = context(f.clone(), observer.clone(), None).await;
    let first = f
        .candidate(7, "synthetic private question", Instant::now())
        .await
        .unwrap();
    let repeat = f
        .candidate(7, "synthetic private question", Instant::now())
        .await
        .unwrap();
    assert_ne!(first.id, repeat.id);
    dispatch(ctx, vec![first, repeat]).await;
    {
        assert_eq!(f.sent_count(), 1);
        assert_eq!(f.test_counts().await.unwrap(), (0, 0, 1));
    }
    {
        let events = observer.events.lock().unwrap();
        let (starts, ends) = lifecycle_bracket_snapshot(&events);
        assert_eq!(starts.len(), 1);
        assert_eq!(ends, starts);
        assert_eq!(starts[0].0.as_deref(), Some(KIND));
        assert_eq!(starts[0].1.as_deref(), Some("test-agent"));
        assert!(starts[0].2.as_ref().is_some_and(|id| !id.is_empty()));
        let start = events
            .iter()
            .position(|e| matches!(e, ObserverEvent::AgentStart { .. }))
            .unwrap();
        let request = events
            .iter()
            .position(|e| matches!(e, ObserverEvent::LlmRequest { .. }))
            .unwrap();
        let end = events
            .iter()
            .position(|e| matches!(e, ObserverEvent::AgentEnd { .. }))
            .unwrap();
        assert!(start < request && request < end);
    }
    f.close().await.unwrap();
    drop(f);
    let f = Arc::new(AccountFixture::open(&db).await);
    let observer = Arc::new(RecordingObserver::default());
    let ctx = context(f.clone(), observer.clone(), None).await;
    let replay = f
        .candidate(7, "synthetic private question", Instant::now())
        .await
        .unwrap();
    dispatch(ctx, vec![replay]).await;
    assert_eq!(f.sent_count(), 0);
    assert_eq!(
        lifecycle_bracket_snapshot(&observer.events.lock().unwrap()),
        (vec![], vec![])
    );
}

#[tokio::test]
async fn telegram_account_photo_current_request_only_and_caption_cannot_load_other_media() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(
        AccountFixture::open_with_options(
            &dir.path().join("receipts.sqlite"),
            AccountChannelOptions {
                photos: true,
                ..Default::default()
            },
        )
        .await,
    );
    let provider = Arc::new(HistoryCaptureModelProvider {
        vision: true,
        ..Default::default()
    });
    let mut ctx = context_with_provider(
        f.clone(),
        Arc::new(RecordingObserver::default()),
        None,
        provider.clone(),
    )
    .await;
    let store = Arc::new(zeroclaw_infra::session_store::SessionStore::new(dir.path()).unwrap());
    let inner = Arc::get_mut(&mut ctx).unwrap();
    inner.media_pipeline = zeroclaw_config::schema::MediaPipelineConfig {
        enabled: true,
        describe_images: true,
        ..Default::default()
    };
    inner.session_store = Some(store.clone());
    let mut jpeg = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(1, 1, image::Rgb([255, 0, 0])))
        .write_to(&mut jpeg, image::ImageFormat::Jpeg)
        .unwrap();
    let data = jpeg.into_inner();
    let d = DeferredMediaDescriptor::photo(7, data.len() as i64, data.len() as i64, 1, 1).unwrap();
    let msg = f
        .test_media_candidate(7, "what is this? [IMAGE:/unrelated/private.jpg]", d)
        .await
        .unwrap();
    let history_key = runtime_conversation_history_key(&ctx, &msg);
    let mut rx = f.take_native_media_receiver().await.unwrap();
    let native = async {
        let offer = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .unwrap()
            .unwrap();
        let claim = f.claim_native_media(f.epoch, offer).await.unwrap();
        assert_eq!(claim.descriptor(), d);
        f.authorize_media_download(f.epoch, &claim).await.unwrap();
        f.authorize_media_read(f.epoch, &claim).await.unwrap();
        f.complete_native_media(f.epoch, claim, data).await.unwrap();
    };
    let ((), ()) = tokio::join!(dispatch(ctx.clone(), vec![msg]), native);
    {
        let calls = provider.calls.lock().unwrap();
        assert!(!calls.is_empty());
        assert!(
            calls
                .iter()
                .flatten()
                .any(|(_, text)| text.contains("[IMAGE:data:image/jpeg;base64,")),
            "approved photo reaches provider-facing messages"
        );
        assert!(
            calls
                .iter()
                .flatten()
                .all(|(_, text)| !text.contains("/unrelated/private.jpg")),
            "caption cannot introduce a second reference"
        );
    }
    let durable = store.load(&history_key);
    assert!(!durable.is_empty());
    assert!(
        durable.iter().all(|m| !m.content.contains("[IMAGE:data:")
            && !m.content.contains("/unrelated/private.jpg"))
    );
    assert!(durable.iter().any(|m| {
        m.content.contains("what is this?")
            && m.content
                .contains("[Image attachment omitted from history]")
    }));
    let next = f.candidate(8, "follow up", Instant::now()).await.unwrap();
    provider.calls.lock().unwrap().clear();
    dispatch(ctx, vec![next]).await;
    assert!(
        provider
            .calls
            .lock()
            .unwrap()
            .iter()
            .flatten()
            .all(|(_, text)| !text.contains("[IMAGE:data:"))
    );
    f.close().await.unwrap();
}

#[tokio::test]
async fn telegram_account_audio_file_uses_only_the_bound_transcription_provider() {
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };
    use zeroclaw_config::schema::LocalWhisperTranscriptionProviderConfig;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/transcribe"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"text":"verified audio transcript"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let mut data = b"ID3\x04\0\0\0\0\0\0".to_vec();
    data.extend_from_slice(include_bytes!("../../../../../tests/fixtures/hello.mp3"));
    for enabled in [false, true] {
        let dir = crate::telegram_account::private_test_dir();
        let f = Arc::new(
            AccountFixture::open_with_options(
                &dir.path().join("receipts.sqlite"),
                AccountChannelOptions {
                    audio_files: true,
                    ..Default::default()
                },
            )
            .await,
        );
        let provider = Arc::new(HistoryCaptureModelProvider::default());
        let mut ctx = context_with_provider(
            f.clone(),
            Arc::new(RecordingObserver::default()),
            None,
            provider.clone(),
        )
        .await;
        let inner = Arc::get_mut(&mut ctx).unwrap();
        inner.media_pipeline = zeroclaw_config::schema::MediaPipelineConfig {
            enabled: true,
            transcribe_audio: true,
            ..Default::default()
        };
        if enabled {
            let mut config = inner.prompt_config.as_ref().clone();
            config.providers.transcription.local_whisper.insert(
                "audio".into(),
                LocalWhisperTranscriptionProviderConfig {
                    uri: format!("{}/v1/transcribe", server.uri()),
                    ..Default::default()
                },
            );
            inner.prompt_config = Arc::new(config);
            inner.agent_transcription_provider = "local_whisper.audio".into();
        }
        let d = DeferredMediaDescriptor::audio_file(
            7,
            data.len() as i64,
            data.len() as i64,
            2,
            "audio/mpeg",
        )
        .unwrap();
        let msg = f.test_media_candidate(7, "[Audio file]", d).await.unwrap();
        let mut rx = f.take_native_media_receiver().await.unwrap();
        if enabled {
            let native = async {
                let offer = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                    .await
                    .unwrap()
                    .unwrap();
                let claim = f.claim_native_media(f.epoch, offer).await.unwrap();
                assert_eq!(claim.descriptor(), d);
                f.authorize_media_download(f.epoch, &claim).await.unwrap();
                f.authorize_media_read(f.epoch, &claim).await.unwrap();
                f.complete_native_media(f.epoch, claim, data.clone())
                    .await
                    .unwrap();
            };
            let ((), ()) = tokio::join!(dispatch(ctx, vec![msg]), native);
            let calls = provider.calls.lock().unwrap();
            assert!(
                calls
                    .iter()
                    .flatten()
                    .any(|(_, t)| t.contains("verified audio transcript"))
            );
        } else {
            dispatch(ctx, vec![msg]).await;
            assert!(rx.try_recv().is_err());
            assert!(provider.calls.lock().unwrap().is_empty());
            assert_eq!(f.sent_count(), 0);
        }
        f.close().await.unwrap();
    }
    server.verify().await;
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    // The exact authorized bytes and fixed file name reach the real shared
    // HTTP transcriber. The mock is not a claim about its speech accuracy.
    assert!(
        requests[0]
            .body
            .windows(data.len())
            .any(|b| b == data.as_slice())
    );
    assert!(
        requests[0]
            .body
            .windows(b"audio.mp3".len())
            .any(|b| b == b"audio.mp3")
    );
}

#[tokio::test]
async fn telegram_account_photo_without_vision_does_not_download() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(
        AccountFixture::open_with_options(
            &dir.path().join("receipts.sqlite"),
            AccountChannelOptions {
                photos: true,
                ..Default::default()
            },
        )
        .await,
    );
    let provider = Arc::new(HistoryCaptureModelProvider::default());
    let mut ctx = context_with_provider(
        f.clone(),
        Arc::new(RecordingObserver::default()),
        None,
        provider.clone(),
    )
    .await;
    Arc::get_mut(&mut ctx).unwrap().media_pipeline = zeroclaw_config::schema::MediaPipelineConfig {
        enabled: true,
        describe_images: true,
        ..Default::default()
    };
    let d = DeferredMediaDescriptor::photo(7, 128, 128, 1, 1).unwrap();
    let msg = f.test_media_candidate(7, "photo", d).await.unwrap();
    let mut rx = f.take_native_media_receiver().await.unwrap();
    dispatch(ctx, vec![msg]).await;
    assert!(rx.try_recv().is_err());
    assert!(provider.calls.lock().unwrap().is_empty());
    f.close().await.unwrap();
}

#[cfg(feature = "channel-telegram-account")]
#[test]
fn telegram_account_document_requires_selected_native_reader_and_exact_path() {
    run_channel_dispatch_test(|| async {
        for (native_tools, reader, deny_path, revoke) in [
            (true, true, false, false),
            (false, true, false, false),
            (true, false, false, false),
            (true, true, true, false),
            (true, true, false, true),
        ] {
            let dir = crate::telegram_account::private_test_dir();
            let workspace = dir.path().join("workspace");
            std::fs::create_dir(&workspace).unwrap();
            let f = Arc::new(
                AccountFixture::open_with_options(
                    &dir.path().join("receipts.sqlite"),
                    AccountChannelOptions {
                        documents: true,
                        ..Default::default()
                    },
                )
                .await,
            );
            let provider = Arc::new(HistoryCaptureModelProvider {
                native_tools,
                ..Default::default()
            });
            let mut ctx = context_with_provider(
                f.clone(),
                Arc::new(RecordingObserver::default()),
                None,
                provider.clone(),
            )
            .await;
            let store =
                Arc::new(zeroclaw_infra::session_store::SessionStore::new(dir.path()).unwrap());
            let inner = Arc::get_mut(&mut ctx).unwrap();
            inner.session_store = Some(store.clone());
            let security = Arc::new(SecurityPolicy {
                workspace_dir: workspace.clone(),
                autonomy: AutonomyLevel::Full,
                file_read_allowed_patterns: if deny_path {
                    vec!["**/unrelated.txt".into()]
                } else {
                    vec![]
                },
                ..Default::default()
            });
            let profile = zeroclaw_config::schema::RiskProfileConfig {
                level: AutonomyLevel::Full,
                ..Default::default()
            };
            inner.security = security.clone();
            inner.workspace_dir = Arc::new(workspace.clone());
            inner.approval_manager = Arc::new(ApprovalManager::for_non_interactive(&profile));
            let raw: Vec<Box<dyn Tool>> = if reader {
                vec![Box::new(zeroclaw_runtime::tools::FileReadTool::new(
                    security.clone(),
                ))]
            } else {
                vec![]
            };
            let assembled = assemble_channel_agent_tools(
                inner.prompt_config.as_ref(),
                inner.agent_alias.as_str(),
                "test-provider",
                inner.model.as_str(),
                &security,
                channel_all_tools_result(raw),
                &[],
                Arc::new(platform::NativeRuntime::new()),
            )
            .await;
            inner.tools_registry = Arc::new(assembled.tools);
            let data = b"private document fixture bytes".to_vec();
            let name = zeroclaw_tools::embedded_resource::content_hash_name(&data, "txt");
            let reference = format!("uploads/{name}");
            let descriptor = DeferredMediaDescriptor::document(
                7,
                data.len() as i64,
                data.len() as i64,
                "text/plain",
            )
            .unwrap();
            let msg = f
                .test_media_candidate(7, "read this file", descriptor)
                .await
                .unwrap();
            let history_key = runtime_conversation_history_key(&ctx, &msg);
            let mut rx = f.take_native_media_receiver().await.unwrap();
            if native_tools && reader {
                let native = async {
                    let offer = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                        .await
                        .unwrap()
                        .unwrap();
                    let claim = f.claim_native_media(f.epoch, offer).await.unwrap();
                    f.authorize_media_download(f.epoch, &claim).await.unwrap();
                    if revoke {
                        f.revoke().await;
                        assert!(f.authorize_media_read(f.epoch, &claim).await.is_err());
                    } else {
                        f.authorize_media_read(f.epoch, &claim).await.unwrap();
                        f.complete_native_media(f.epoch, claim, data.clone())
                            .await
                            .unwrap();
                    }
                };
                tokio::join!(dispatch(ctx.clone(), vec![msg]), native);
            } else {
                dispatch(ctx.clone(), vec![msg]).await;
                assert!(rx.try_recv().is_err());
            }
            let allowed = native_tools && reader && !deny_path && !revoke;
            assert_eq!(workspace.join(&reference).exists(), allowed);
            let calls = provider.calls.lock().unwrap();
            if allowed {
                assert_eq!(std::fs::read(workspace.join(&reference)).unwrap(), data);
                assert!(
                    calls
                        .iter()
                        .flatten()
                        .any(|(_, text)| text.contains(&reference))
                );
                assert!(
                    calls
                        .iter()
                        .flatten()
                        .all(|(_, text)| !text.contains("private document fixture bytes"))
                );
            } else {
                assert!(calls.is_empty());
            }
            drop(calls);
            assert!(store.load(&history_key).iter().all(|row| {
                !row.content.contains("private document fixture bytes")
                    && !row.content.contains(&reference)
            }));
            f.close().await.unwrap();
        }
    });
}

#[test]
fn private_photo_trim_redaction_does_not_depend_on_exact_composed_suffix() {
    let composed = "context [IMAGE:data:image/jpeg;base64,privatebytes]";
    // The loop can append elicitation instructions after the composed row,
    // and a final generated row can prevent exact target restoration.
    let history = vec![
        ChatMessage::system("system"),
        ChatMessage::user(format!("{composed}\nmore context")),
        ChatMessage::user("generated row"),
    ];
    let cleaned = redact_private_photo_history(&history, Some("safe original"), Some(composed));
    assert!(
        cleaned
            .iter()
            .all(|row| !row.content.contains("privatebytes"))
    );
}
struct Rewrite {
    change_route: bool,
    change_id: bool,
    change_platform_identity: bool,
}
#[async_trait::async_trait]
impl zeroclaw_runtime::hooks::HookHandler for Rewrite {
    fn name(&self) -> &str {
        "synthetic-owner-receipt-rewrite"
    }
    async fn on_message_received(
        &self,
        mut msg: ChannelMessage,
    ) -> zeroclaw_runtime::hooks::HookResult<ChannelMessage> {
        if self.change_id {
            msg.id = "hook-body-id".into();
        }
        msg.content = "synthetic amended question".into();
        if self.change_platform_identity {
            msg.platform_sender_id = Some("43".into());
        }
        if self.change_route {
            msg.sender = "43".into();
            msg.reply_target = "43".into();
        }
        zeroclaw_runtime::hooks::HookResult::Continue(msg)
    }
}
#[tokio::test]
async fn telegram_account_dispatch_original_receipt_and_canonical_route() {
    // Only a body rewrite is permitted by the reserved private-account guard.
    // Route, ID, and platform identity mutation are rejected before model work.
    for (change_route, change_id, change_platform_identity) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        let dir = crate::telegram_account::private_test_dir();
        let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
        let observer = Arc::new(RecordingObserver::default());
        let mut hooks = zeroclaw_runtime::hooks::HookRunner::new();
        hooks.register(Box::new(Rewrite {
            change_route,
            change_id,
            change_platform_identity,
        }));
        let ctx = context(f.clone(), observer.clone(), Some(Arc::new(hooks))).await;
        let msg = f
            .candidate(7, "synthetic original question", Instant::now())
            .await
            .unwrap();
        dispatch(ctx, vec![msg]).await;
        let allowed = !change_route && !change_id && !change_platform_identity;
        assert_eq!(f.sent_count(), usize::from(allowed));
        let (_, active, returned) = f.test_counts().await.unwrap();
        assert_eq!(returned, usize::from(allowed));
        assert_eq!(active, 0);
        let (starts, ends) = lifecycle_bracket_snapshot(&observer.events.lock().unwrap());
        assert_eq!(starts.len(), usize::from(allowed));
        assert_eq!(starts, ends);
    }
}

#[tokio::test]
async fn telegram_account_dispatch_tamper_revocation_and_expired_no_runtime_effect() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let observer = Arc::new(RecordingObserver::default());
    let ctx = context(f.clone(), observer.clone(), None).await;
    let old = f
        .candidate(8, "synthetic stale question", Instant::now())
        .await
        .unwrap();
    f.revoke().await;
    assert!(
        f.candidate(9, "synthetic no grant", Instant::now())
            .await
            .is_err()
    );
    f.set_consent(true, true).await.unwrap();
    let mut tampered = f
        .candidate(7, "synthetic question", Instant::now())
        .await
        .unwrap();
    tampered.sender = "43".into();
    let expired = f
        .candidate(10, "synthetic expiring question", Instant::now())
        .await
        .unwrap();
    f.test_expire(expired.id.clone()).await.unwrap();
    dispatch(ctx, vec![tampered, old, expired]).await;
    assert_eq!(f.sent_count(), 0);
    assert_eq!(
        lifecycle_bracket_snapshot(&observer.events.lock().unwrap()),
        (vec![], vec![])
    );
}

/// The two receipts enter through the actual Channel methods and the real
/// IngressReceipt projection. This is a focused outbound-correlation test,
/// not a second dispatcher or native delivery protocol.
#[tokio::test]
async fn telegram_account_dispatch_reply_requires_exact_bound_receipt_not_any_active() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let observer = Arc::new(RecordingObserver::default());
    let _ctx = context(f.clone(), observer, None).await;
    let (agent, history) = f.test_route().await.unwrap();
    let a = f.candidate(20, "first", Instant::now()).await.unwrap();
    assert!(f.admit_inbound(&a).await.unwrap());
    let a_receipt = IngressReceipt::new(f.channel.clone(), &a);
    f.inbound_runtime_bound(&a_receipt.message, &agent, &history)
        .await
        .unwrap();
    f.inbound_returned(&a_receipt.message).await.unwrap();
    let b = f.candidate(21, "second", Instant::now()).await.unwrap();
    assert!(f.admit_inbound(&b).await.unwrap());
    let b_receipt = IngressReceipt::new(f.channel.clone(), &b);
    f.inbound_runtime_bound(&b_receipt.message, &agent, &history)
        .await
        .unwrap();
    assert!(
        f.send_final(&SendMessage::reply_to(&a, "stale A"))
            .await
            .is_err()
    );
    assert!(
        f.send_final(&SendMessage::new("unassociated", OWNER))
            .await
            .is_err()
    );
    let mut wrong = SendMessage::reply_to(&b, "wrong owner");
    wrong.recipient = "43".into();
    assert!(f.send_final(&wrong).await.is_err());
    assert!(
        f.send(&SendMessage::reply_to(&b, "generic progress"))
            .await
            .is_err()
    );
    let mut references = SendMessage::reply_to(&b, "unexpected reference chain");
    references.references.push(a.id.clone());
    assert!(f.send_final(&references).await.is_err());
    let mut error_notice = SendMessage::reply_to(&b, "terminal error, not final response");
    error_notice.error_notice = true;
    assert!(f.send_final(&error_notice).await.is_err());
    f.send_final(&SendMessage::reply_to(&b, "exact B"))
        .await
        .unwrap();
    assert!(
        f.send_final(&SendMessage::reply_to(&b, "duplicate B"))
            .await
            .is_err()
    );
    f.inbound_returned(&b_receipt.message).await.unwrap();
    assert_eq!(f.sends.lock().unwrap().as_slice(), &["exact B".to_string()]);
}

#[tokio::test]
async fn telegram_account_dispatch_missing_exact_registry_denies_before_claim() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let observer = Arc::new(RecordingObserver::default());
    let mut ctx = context(f.clone(), observer.clone(), None).await;
    let channel: Arc<dyn Channel> = f.channel.clone();
    // A bare entry must not authorize a qualified account, even though legacy
    // lookup falls back to bare entries for other channel types.
    Arc::get_mut(&mut ctx).unwrap().channels_by_name =
        Arc::new(HashMap::from([(KIND.into(), channel)]));
    let a = f
        .candidate(60, "synthetic question", Instant::now())
        .await
        .unwrap();
    dispatch(ctx, vec![a]).await;
    assert_eq!(
        lifecycle_bracket_snapshot(&observer.events.lock().unwrap()),
        (vec![], vec![])
    );
    let ctx = context(f.clone(), observer.clone(), None).await;
    let same_key = f
        .candidate(60, "synthetic question", Instant::now())
        .await
        .unwrap();
    dispatch(ctx, vec![same_key]).await;
    assert_eq!(f.sent_count(), 1);
    let (starts, ends) = lifecycle_bracket_snapshot(&observer.events.lock().unwrap());
    assert_eq!(starts.len(), 1);
    assert_eq!(starts, ends);
}

#[tokio::test]
async fn telegram_account_dispatch_malformed_namespace_and_control_denied() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let observer = Arc::new(RecordingObserver::default());
    let ctx = context(f.clone(), observer.clone(), None).await;
    let mut colon = f
        .candidate(61, "synthetic question", Instant::now())
        .await
        .unwrap();
    colon.channel = "telegram_account:other".into();
    let mut alias = f
        .candidate(62, "synthetic question", Instant::now())
        .await
        .unwrap();
    alias.channel_alias = None;
    let stop = f.candidate(63, "/stop", Instant::now()).await.unwrap();
    let approve = f
        .candidate(64, "approve synthetic-run#0", Instant::now())
        .await
        .unwrap();
    dispatch(ctx, vec![colon, alias, stop, approve]).await;
    assert_eq!(
        lifecycle_bracket_snapshot(&observer.events.lock().unwrap()),
        (vec![], vec![])
    );
    assert_eq!(f.sent_count(), 0);
    // No prior durable claim for the rejected stop event.
    let ctx = context(f.clone(), observer.clone(), None).await;
    let fresh = f
        .candidate(63, "ordinary synthetic question", Instant::now())
        .await
        .unwrap();
    dispatch(ctx, vec![fresh]).await;
    assert_eq!(f.sent_count(), 1);
}

struct RevokeInsideHook(Arc<AccountFixture>);
#[async_trait::async_trait]
impl zeroclaw_runtime::hooks::HookHandler for RevokeInsideHook {
    fn name(&self) -> &str {
        "synthetic-revoke-after-hook-admission"
    }
    async fn on_message_received(
        &self,
        msg: ChannelMessage,
    ) -> zeroclaw_runtime::hooks::HookResult<ChannelMessage> {
        self.0.revoke().await;
        zeroclaw_runtime::hooks::HookResult::Continue(msg)
    }
}
#[tokio::test]
async fn telegram_account_dispatch_revocation_after_admitted_hook_blocks_agent_bind() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let observer = Arc::new(RecordingObserver::default());
    let mut hooks = zeroclaw_runtime::hooks::HookRunner::new();
    hooks.register(Box::new(RevokeInsideHook(f.clone())));
    let ctx = context(f.clone(), observer.clone(), Some(Arc::new(hooks))).await;
    let msg = f
        .candidate(65, "ordinary synthetic question", Instant::now())
        .await
        .unwrap();
    dispatch(ctx, vec![msg]).await;
    assert_eq!(
        lifecycle_bracket_snapshot(&observer.events.lock().unwrap()),
        (vec![], vec![])
    );
    assert_eq!(f.sent_count(), 0);
    // The admitted-unknown row survives even after the grant is renewed.
    f.set_consent(true, true).await.unwrap();
    let ctx = context(f.clone(), observer.clone(), None).await;
    let replay = f
        .candidate(65, "ordinary synthetic question", Instant::now())
        .await
        .unwrap();
    dispatch(ctx, vec![replay]).await;
    assert_eq!(f.sent_count(), 0);
}

#[tokio::test]
async fn telegram_account_dispatch_typed_update_actual_listener_and_stale_capture() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let observer = Arc::new(RecordingObserver::default());
    let ctx = context(f.clone(), observer.clone(), None).await;
    let cancel = CancellationToken::new();
    f.channel.set_cancel_token(cancel.clone());
    let (tx, mut rx) = tokio::sync::mpsc::channel(2);
    let worker = f.channel.clone();
    let listener = tokio::spawn(async move { worker.listen(tx).await });
    let old = f.capture_receive_authority().await.unwrap();
    f.revoke().await;
    f.set_consent(true, true).await.unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let update = || TextUpdate {
        chat_id: 42,
        sender_id: 42,
        message_id: 90,
        sent_at_secs: now,
        ordinary_private_human: true,
        safe_unforwarded_non_ephemeral: true,
        body: "typed synthetic question".into(),
    };
    assert!(f.submit_text(old, update(), Instant::now()).await.is_err());
    let fresh = f.capture_receive_authority().await.unwrap();
    let mut wrong = update();
    wrong.sender_id = 43;
    assert!(f.submit_text(fresh, wrong, Instant::now()).await.is_err());
    f.submit_text(fresh, update(), Instant::now())
        .await
        .unwrap();
    let msg = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    dispatch(ctx, vec![msg]).await;
    assert_eq!(f.sent_count(), 1);
    let (starts, ends) = lifecycle_bracket_snapshot(&observer.events.lock().unwrap());
    assert_eq!(starts.len(), 1);
    assert_eq!(starts, ends);
    cancel.cancel();
    listener.await.unwrap().unwrap();
    assert!(f.capture_receive_authority().await.is_err());
}

#[tokio::test]
async fn telegram_account_dispatch_second_instance_same_alias_does_not_own_first_capture() {
    let dir = crate::telegram_account::private_test_dir();
    let a = Arc::new(AccountFixture::open(&dir.path().join("a.sqlite")).await);
    let b = Arc::new(AccountFixture::open(&dir.path().join("b.sqlite")).await);
    let observer = Arc::new(RecordingObserver::default());
    let ctx_a = context(a.clone(), observer.clone(), None).await;
    let ctx_b = context(b.clone(), observer.clone(), None).await;
    let msg = a
        .candidate(91, "private synthetic A", Instant::now())
        .await
        .unwrap();
    dispatch(ctx_b, vec![msg.clone()]).await;
    assert_eq!(a.sent_count(), 0);
    assert_eq!(b.sent_count(), 0);
    assert_eq!(
        lifecycle_bracket_snapshot(&observer.events.lock().unwrap()),
        (vec![], vec![])
    );
    dispatch(ctx_a, vec![msg]).await;
    assert_eq!(a.sent_count(), 1);
    assert_eq!(b.sent_count(), 0);
}

struct CountHook(Arc<std::sync::atomic::AtomicUsize>);
#[async_trait::async_trait]
impl zeroclaw_runtime::hooks::HookHandler for CountHook {
    fn name(&self) -> &str {
        "synthetic-before-hook-count"
    }
    async fn on_message_received(
        &self,
        msg: ChannelMessage,
    ) -> zeroclaw_runtime::hooks::HookResult<ChannelMessage> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        zeroclaw_runtime::hooks::HookResult::Continue(msg)
    }
}
#[tokio::test]
async fn telegram_account_dispatch_revoke_after_durable_admission_before_hook_no_effect() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let observer = Arc::new(RecordingObserver::default());
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut hooks = zeroclaw_runtime::hooks::HookRunner::new();
    hooks.register(Box::new(CountHook(calls.clone())));
    let ctx = context(f.clone(), observer.clone(), Some(Arc::new(hooks))).await;
    let msg = f
        .candidate(92, "private synthetic question", Instant::now())
        .await
        .unwrap();
    f.test_revoke_before_authority_check().await.unwrap();
    dispatch(ctx, vec![msg]).await;
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(
        lifecycle_bracket_snapshot(&observer.events.lock().unwrap()),
        (vec![], vec![])
    );
    f.set_consent(true, true).await.unwrap();
    let ctx = context(f.clone(), observer.clone(), None).await;
    let replay = f
        .candidate(92, "private synthetic question", Instant::now())
        .await
        .unwrap();
    dispatch(ctx, vec![replay]).await;
    assert_eq!(f.sent_count(), 0);
}

#[tokio::test]
async fn telegram_account_native_registration_uses_exact_real_dispatcher_route() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let observer = Arc::new(RecordingObserver::default());
    let channel: Arc<dyn Channel> = f.channel.clone();
    let registration = NativeAccountRegistration::new(f.channel.clone(), "test-agent".into())
        .await
        .unwrap();
    let config = zeroclaw_config::schema::Config::default();
    assert!(
        registration
            .validate(&config, &["wrong-agent".into()])
            .is_err()
    );
    registration
        .validate(&config, &["test-agent".into()])
        .unwrap();
    // The ordinary owner map deliberately collapses duplicate keys, so a
    // conflicting declaration could be hidden by the later selected agent.
    let mut conflicting = config.clone();
    let route = format!("{KIND}.{ALIAS}");
    for agent in ["aaa-conflict", "test-agent"] {
        let mut cfg = zeroclaw_config::schema::AliasedAgentConfig::default();
        cfg.channels = vec![route.clone().into()];
        conflicting.agents.insert(agent.into(), cfg);
    }
    assert!(
        registration
            .validate(&conflicting, &["aaa-conflict".into(), "test-agent".into()])
            .is_err()
    );

    assert!(
        NativeAccountRegistration::new(f.channel.clone(), "test-agent".into())
            .await
            .is_err()
    );

    let mut prepared = Vec::new();
    registration.append(&mut prepared).unwrap();
    assert!(registration.append(&mut prepared).is_err());
    let channels = Arc::new(configured_channel_map(&prepared));
    let key = format!("{KIND}.{ALIAS}");
    assert!(Arc::ptr_eq(channels.get(&key).unwrap(), &channel));
    assert!(!channels.contains_key(KIND));

    let mut ctx = test_runtime_ctx_with_observer(
        channel,
        Arc::new(DummyModelProvider),
        config,
        zeroclaw_config::schema::AliasedAgentConfig::default(),
        "test-provider",
        None,
        observer,
    );
    Arc::get_mut(&mut ctx).unwrap().channels_by_name = channels;
    let contexts = HashMap::from([("test-agent".into(), ctx)]);
    let mut owners = HashMap::from([(KIND.into(), "fallback-agent".into())]);
    registration.bind(&contexts, &mut owners).await.unwrap();
    assert_eq!(owners, HashMap::from([(key, "test-agent".into())]));
    let msg = f
        .candidate(81, "synthetic registered owner message", Instant::now())
        .await
        .unwrap();
    let router = AgentRouter::multi(contexts, owners, None, None, None);
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    tx.send(msg).await.unwrap();
    drop(tx);
    run_message_dispatch_loop(rx, router, 1).await;
    assert_eq!(f.sent_count(), 1);
    drop(registration);
    assert!(f.capture_receive_authority().await.is_err());
    f.close().await.unwrap();
}

#[cfg(feature = "channel-speech-to-speech")]
#[tokio::test]
async fn telegram_account_native_registration_owns_exact_speech_broker_handle() {
    let dir = crate::telegram_account::private_test_dir();
    let f = Arc::new(AccountFixture::open(&dir.path().join("receipts.sqlite")).await);
    let account: Arc<dyn Channel> = f.channel.clone();
    let mut registration = NativeAccountRegistration::new(f.channel.clone(), "test-agent".into())
        .await
        .unwrap();
    let broker = registration.register_owned_voice("call").unwrap();
    let voice: Arc<dyn Channel> = broker.clone();
    assert!(registration.register_owned_voice("another").is_err());
    let mut config = zeroclaw_config::schema::Config::default();
    config.channels.speech_to_speech.insert(
        "call".into(),
        zeroclaw_config::schema::SpeechToSpeechConfig {
            enabled: true,
            ..Default::default()
        },
    );
    let mut owner = zeroclaw_config::schema::AliasedAgentConfig::default();
    owner.channels = vec![format!("{KIND}.{ALIAS}").into()];
    config.agents.insert("test-agent".into(), owner.clone());
    assert!(
        registration
            .validate(&config, &["test-agent".into()])
            .is_err()
    );
    owner.channels.push("speech_to_speech.call".into());
    config.agents.insert("test-agent".into(), owner.clone());
    registration
        .validate(&config, &["test-agent".into()])
        .unwrap();
    config.agents.insert("other".into(), owner);
    assert!(
        registration
            .validate(&config, &["test-agent".into(), "other".into()])
            .is_err()
    );
    config.agents.remove("other");

    let cfg_arc = zeroclaw_config::live::LiveConfig::new(config.clone()).handle();
    let authority = zeroclaw_runtime::LiveConfigAuthority::new(config.clone());
    let mut prepared = collect_configured_channels_with_authority(
        &cfg_arc,
        &authority,
        #[cfg(feature = "channel-mattermost")]
        None,
        "native account voice test",
        &[],
        None,
        None,
        None,
        registration.voice_alias(),
    );
    assert!(
        !prepared
            .iter()
            .any(|channel| channel.channel.name() == "speech_to_speech")
    );
    registration.append(&mut prepared).unwrap();
    let channels = Arc::new(configured_channel_map(&prepared));
    assert!(Arc::ptr_eq(
        channels.get("speech_to_speech.call").unwrap(),
        &voice
    ));
    assert!(!channels.contains_key("speech_to_speech"));
    assert!(!broker.registered_media_ready()); // listener not yet supervised.

    let mut ctx = test_runtime_ctx_with_observer(
        account,
        Arc::new(DummyModelProvider),
        config,
        zeroclaw_config::schema::AliasedAgentConfig::default(),
        "test-provider",
        None,
        Arc::new(RecordingObserver::default()),
    );
    Arc::get_mut(&mut ctx).unwrap().channels_by_name = channels;
    let contexts = HashMap::from([("test-agent".into(), ctx)]);
    let mut owners = HashMap::from([("speech_to_speech".into(), "fallback".into())]);
    registration.bind(&contexts, &mut owners).await.unwrap();
    assert_eq!(
        owners.get("speech_to_speech.call").map(String::as_str),
        Some("test-agent")
    );
    assert!(!owners.contains_key("speech_to_speech"));
    drop(registration);
    f.close().await.unwrap();
}
