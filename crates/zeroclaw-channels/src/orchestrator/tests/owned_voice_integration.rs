//! Provider-neutral owned listener, dispatcher and cancellation contract.
use super::*;
use crate::speech_to_speech::{SpeechToSpeechChannel, media::admitted_call_media};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// The first delegated text turn is parked before it can offer a tool. A
/// second call must still use the same registered dispatcher after it ends.
#[derive(Default)]
pub(super) struct RevokedConsultProvider {
    pub(super) calls: AtomicUsize,
    pub(super) entered: tokio::sync::Notify,
    pub(super) release: tokio::sync::Notify,
    pub(super) dropped: tokio::sync::Notify,
    pub(super) released_reply: Option<&'static str>,
    pub(super) park_replacement: bool,
    pub(super) replacement_entered: tokio::sync::Notify,
    pub(super) replacement_release: tokio::sync::Notify,
}

struct ParkedConsult<'a>(&'a tokio::sync::Notify);

impl Drop for ParkedConsult<'_> {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

#[async_trait::async_trait]
impl ModelProvider for RevokedConsultProvider {
    async fn chat_with_system(
        &self,
        _: Option<&str>,
        _: &str,
        _: &str,
        _: Option<f64>,
    ) -> anyhow::Result<String> {
        Ok("REPLY".into())
    }

    async fn chat_with_history(
        &self,
        messages: &[ChatMessage],
        model: &str,
        temperature: Option<f64>,
    ) -> anyhow::Result<String> {
        if let Some(verdict) =
            answer_reply_intent_precheck(self, messages, model, temperature).await
        {
            return verdict;
        }
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            let _parked = ParkedConsult(&self.dropped);
            self.entered.notify_one();
            self.release.notified().await;
            return Ok(self
                .released_reply
                .map_or_else(tool_call_payload, str::to_owned));
        }
        if self.park_replacement {
            self.replacement_entered.notify_one();
            self.replacement_release.notified().await;
        }
        Ok("replacement-call-result".into())
    }
}

impl zeroclaw_api::attribution::Attributable for RevokedConsultProvider {
    fn role(&self) -> zeroclaw_api::attribution::Role {
        zeroclaw_api::attribution::Role::Provider(zeroclaw_api::attribution::ProviderKind::Model(
            zeroclaw_api::attribution::ModelProviderKind::Custom,
        ))
    }

    fn alias(&self) -> &str {
        "RevokedConsultProvider"
    }
}

// Exercise the neutral driver contract with the actual owned listener,
// registry, shared dispatcher and settled Channel::send_final path. The
// transport fixture proves local write ordering; it is not a provider or
// a production registration.
#[derive(Default)]
struct NeutralProviderWrites {
    replies: std::sync::Mutex<Vec<(String, String)>>,
    capture: std::sync::Mutex<Vec<[i16; 320]>>,
    reply_started: tokio::sync::Notify,
}
struct NeutralProviderControl {
    generation: CancellationToken,
    writes: Arc<NeutralProviderWrites>,
    hold_reply: bool,
}
#[async_trait::async_trait]
impl crate::speech_to_speech::owned_provider::OwnedVoiceControl for NeutralProviderControl {
    async fn send_pcm(
        &self,
        frame: [i16; 320],
        deadline: std::time::Instant,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.generation.is_cancelled() && std::time::Instant::now() < deadline,
            "fixture capture expired"
        );
        self.writes.capture.lock().unwrap().push(frame);
        Ok(())
    }
    async fn send_reply(
        &self,
        delegation_id: &str,
        reply: &str,
        deadline: std::time::Instant,
        cancellation: Option<CancellationToken>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.generation.is_cancelled()
                && !cancellation
                    .as_ref()
                    .is_some_and(CancellationToken::is_cancelled)
                && std::time::Instant::now() < deadline,
            "fixture reply expired"
        );
        self.writes.reply_started.notify_one();
        if self.hold_reply {
            self.generation.cancelled().await;
            anyhow::bail!("fixture reply revoked");
        }
        self.writes
            .replies
            .lock()
            .unwrap()
            .push((delegation_id.to_owned(), reply.to_owned()));
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum NeutralScenario {
    Replay,
    CallerHangupDuringReply,
    ProviderExpiryDuringConsult,
}

async fn neutral_provider_real_dispatch(scenario: NeutralScenario) {
    let cancel_before_write = matches!(scenario, NeutralScenario::CallerHangupDuringReply);
    let provider_failure = matches!(scenario, NeutralScenario::ProviderExpiryDuringConsult);
    use crate::speech_to_speech::owned_provider::{
        OwnedVoiceEvent, OwnedVoiceSession, OwnedVoiceTerminal,
    };
    let call =
        Arc::new(SpeechToSpeechChannel::new_owned("neutral_fixture", "fixture-owner").unwrap());
    let model = Arc::new(HistoryCaptureModelProvider::default());
    let parked = Arc::new(RevokedConsultProvider::default());
    let agent_provider: Arc<dyn ModelProvider> = if provider_failure {
        parked.clone()
    } else {
        model.clone()
    };
    let channel: Arc<dyn Channel> = call.clone();
    let mut ctx = test_runtime_ctx_with_config_agent_and_provider_ref(
        channel.clone(),
        agent_provider,
        zeroclaw_config::schema::Config::default(),
        zeroclaw_config::schema::AliasedAgentConfig::default(),
        "test-provider",
        None,
    );
    let registry = configured_channel_map(&[ConfiguredChannel {
        display_name: "Owned speech fixture",
        alias: Some("neutral_fixture".into()),
        channel: channel.clone(),
    }]);
    let key = "speech_to_speech.neutral_fixture".to_owned();
    assert!(Arc::ptr_eq(registry.get(&key).unwrap(), &channel));
    let inner = Arc::get_mut(&mut ctx).unwrap();
    inner.agent_alias = Arc::new("fixture-owner".into());
    inner.channels_by_name = Arc::new(registry);
    let router = AgentRouter::multi(
        HashMap::from([("fixture-owner".into(), ctx)]),
        HashMap::from([(key, "fixture-owner".into())]),
        None,
        None,
        None,
    );
    let owner = CancellationToken::new();
    let (endpoint, media) = admitted_call_media("neutral_fixture", &owner).unwrap();
    let (from_call, mut pending) = mpsc::channel(1);
    let listener = {
        let call = call.clone();
        ::zeroclaw_spawn::spawn!(async move { call.listen(from_call).await })
    };
    while !call.registered_media_ready() {
        tokio::task::yield_now().await;
    }
    let writes = Arc::new(NeutralProviderWrites::default());
    let (events, rx) = mpsc::channel(4);
    let (terminal_tx, terminal_rx) = tokio::sync::oneshot::channel();
    let driver = {
        let observed = writes.clone();
        ::zeroclaw_spawn::spawn!(async move {
            call.run_registered_owned_provider(media, |generation| async move {
                let control = Arc::new(NeutralProviderControl {
                    generation: generation.clone(),
                    writes: observed,
                    hold_reply: cancel_before_write,
                });
                let session = OwnedVoiceSession::new(rx, control, generation.clone());
                terminal_tx
                    .send((session.terminal_status(), generation))
                    .unwrap();
                Ok(session)
            })
            .await
        })
    };
    events.send(OwnedVoiceEvent::Ready).await.unwrap();
    events
        .send(OwnedVoiceEvent::Consult {
            id: "provider-delegation-7".into(),
            prompt: "neutral-owner-fact-932".into(),
        })
        .await
        .unwrap();
    // An ordinary supervised listener yields the exact original envelope;
    // run the existing dispatcher to completion for that one turn.
    let msg = pending.recv().await.unwrap();
    let (tx, rx) = mpsc::channel(1);
    tx.send(msg).await.unwrap();
    drop(tx);
    let dispatcher = ::zeroclaw_spawn::spawn!(run_message_dispatch_loop(rx, router, 1));
    let (terminal, generation) = terminal_rx.await.unwrap();
    if provider_failure {
        // The actual dispatcher has bound the receipt and is blocked in its
        // main-agent request. The provider expires first, then seals its
        // generation exactly as a real transport must.
        parked.entered.notified().await;
        assert!(!generation.is_cancelled());
        terminal
            .set(OwnedVoiceTerminal::Failed("session_expired"))
            .unwrap();
        generation.cancel();
        let error = driver.await.unwrap().unwrap_err();
        assert_eq!(error.to_string(), "media provider failed: session_expired");
        parked.dropped.notified().await;
        parked.release.notify_one();
        dispatcher.await.unwrap();
        assert!(writes.replies.lock().unwrap().is_empty());
    } else if cancel_before_write {
        writes.reply_started.notified().await;
        owner.cancel();
        driver.await.unwrap().unwrap();
        assert!(terminal.get().is_none());
        dispatcher.await.unwrap();
        assert!(writes.replies.lock().unwrap().is_empty());
    } else {
        dispatcher.await.unwrap();
        {
            let replies = writes.replies.lock().unwrap();
            assert_eq!(replies.len(), 1);
            assert_eq!(replies[0].0, "provider-delegation-7");
            assert!(replies[0].1.contains("response-1"));
        }
        assert!(endpoint.capture([19; 320]));
        while writes.capture.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        assert_eq!(writes.capture.lock().unwrap().as_slice(), &[[19; 320]]);
        events
            .send(OwnedVoiceEvent::Audio(vec![17; 480]))
            .await
            .unwrap();
        events.send(OwnedVoiceEvent::TurnComplete).await.unwrap();
        loop {
            if endpoint.playback() == [17; 480] {
                break;
            }
            tokio::task::yield_now().await;
        }
        // Replayed provider-local identity after the real final reply has
        // settled must not create another ingress receipt or provider write.
        events
            .send(OwnedVoiceEvent::Consult {
                id: "provider-delegation-7".into(),
                prompt: "replayed".into(),
            })
            .await
            .unwrap();
        let error = driver.await.unwrap().unwrap_err();
        assert_eq!(error.to_string(), "duplicate or excessive media delegation");
        assert!(pending.try_recv().is_err());
        assert_eq!(writes.replies.lock().unwrap().len(), 1);
    }
    listener.abort();
    assert!(listener.await.unwrap_err().is_cancelled());
    assert!(endpoint.is_closed());
    if provider_failure {
        assert_eq!(parked.calls.load(Ordering::SeqCst), 1);
    } else {
        let calls = model.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(format!("{:?}", calls[0]).contains("neutral-owner-fact-932"));
    }
}

#[tokio::test]
async fn owned_neutral_provider_uses_exact_dispatch_reply_and_rejects_replay() {
    tokio::time::timeout(
        Duration::from_secs(10),
        neutral_provider_real_dispatch(NeutralScenario::Replay),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn owned_neutral_provider_call_revocation_seals_inflight_reply() {
    tokio::time::timeout(
        Duration::from_secs(10),
        neutral_provider_real_dispatch(NeutralScenario::CallerHangupDuringReply),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn owned_neutral_provider_expiry_revokes_inflight_consult_and_preserves_failure() {
    tokio::time::timeout(
        Duration::from_secs(10),
        neutral_provider_real_dispatch(NeutralScenario::ProviderExpiryDuringConsult),
    )
    .await
    .unwrap();
}
