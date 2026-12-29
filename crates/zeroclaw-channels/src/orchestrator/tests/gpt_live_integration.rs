//! All work traverses the real dispatcher and an injected model; no network.
use super::*;
use crate::speech_to_speech::gpt_live_call::{FixtureWire, GptCall};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

fn session(id: &str, expires: u64) -> Value {
    json!({"id":id,"model":"gpt-live-1.2","status":"active","expires_at":expires,
        "speech_eagerness":"medium","store":false,
        "audio":{"format":{"type":"audio/pcm","rate":24000},"output":{"voice":"marin"}},
        "delegation":{"type":"client"}})
}
async fn event(wire: &FixtureWire, v: Value) {
    wire.from_provider
        .send(serde_json::to_vec(&v).unwrap())
        .await
        .unwrap();
}
async fn command(wire: &mut FixtureWire) -> Value {
    wire.to_provider
        .recv()
        .await
        .expect("driver ended before command")
}
async fn handshake(wire: &mut FixtureWire, call: &GptCall, expiry: u64) {
    let start = command(wire).await;
    assert_eq!(start["type"], "session.start");
    assert_eq!(start["session"]["store"], false);
    event(
        wire,
        json!({"type":"session.started","event_id":"setup-event","client_event_id":"zc-start",
        "session":session("s", expiry)}),
    )
    .await;
    while !call.ready() {
        tokio::task::yield_now().await;
    }
}
async fn request(wire: &FixtureWire, n: u64, text: &str, offset: u64) {
    event(
        wire,
        json!({"type":"session.input_transcript.delta","event_id":format!("transcript-{n}"),
        "start_ms":offset-1,"end_ms":offset,"delta":text}),
    )
    .await;
    event(wire, json!({"type":"session.delegation.created","event_id":format!("delegate-{n}"),"offset_ms":offset,
        "delegation":{"type":"delegation","target":"client","id":format!("del-{n}")}})).await;
}
async fn ack(wire: &FixtureWire, n: u64, client_id: &str) {
    event(
        wire,
        json!({"type":"session.commentary.appended","event_id":format!("ack-{n}"),
        "client_event_id":client_id,"start_ms":n*10,"end_ms":n*10+1}),
    )
    .await;
}
#[tokio::test]
async fn gpt_live_dispatcher_round_trip_and_same_call_history() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (call, driver, mut wire) = GptCall::fixture("gpt-fixture","fixture-owner",true,1000).unwrap();
        let provider = Arc::new(HistoryCaptureModelProvider::default());
        let channel: Arc<dyn Channel> = call.clone();
        let mut ctx = test_runtime_ctx_with_config_agent_and_provider_ref(
            channel.clone(), provider.clone(), zeroclaw_config::schema::Config::default(),
            zeroclaw_config::schema::AliasedAgentConfig::default(), "test-provider", None);
        let inner = Arc::get_mut(&mut ctx).unwrap();
        inner.agent_alias = Arc::new("fixture-owner".into());
        inner.channels_by_name = Arc::new(HashMap::from([("speech_to_speech.gpt-fixture".into(),channel)]));
        let router = AgentRouter::multi(HashMap::from([("fixture-owner".into(),ctx)]),
            HashMap::from([("speech_to_speech.gpt-fixture".into(),"fixture-owner".into())]),None,None,None);
        let (tx,rx) = tokio::sync::mpsc::channel(2);
        let dispatcher = tokio::spawn(run_message_dispatch_loop(rx,router,1));
        let task = tokio::spawn(driver.run(tx));
        handshake(&mut wire,&call,1060).await;
        let mut earlier_id = String::new();
        for (n, marker) in [(1, "first-voice-fact-781"),(2,"second-voice-fact-982")] {
            call.mic([n as i16;480]).unwrap();
            let mic = command(&mut wire).await;
            assert_eq!(mic["type"],"session.input_audio.append");
            assert_eq!(STANDARD.decode(mic["audio"].as_str().unwrap()).unwrap(),
                [n as i16;480].iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<_>>());
            request(&wire,n,marker,n*10).await;
            let answer = command(&mut wire).await;
            assert_eq!(answer["type"],"session.commentary.append");
            assert_eq!(answer["delegation_id"],format!("del-{n}"));
            assert_eq!(answer["content"],format!("response-{n}"));
            let id = answer["event_id"].as_str().unwrap();
            if n == 1 {
                ack(&wire,90,"wrong").await;
                earlier_id = id.to_string();
            } else {
                ack(&wire,91,&earlier_id).await;
            }
            ack(&wire,n,id).await;
            // Provider output is emitted only after exact commentary wire.
            event(&wire,json!({"type":"session.output_audio.delta","delta":STANDARD.encode([n as u8,0,4,0])})).await;
            assert_eq!(wire.output.recv().await.unwrap(),vec![n as i16,4]);
        }
        call.close().unwrap();
        let close = command(&mut wire).await;
        assert_eq!(close["type"],"session.close");
        event(&wire,json!({"type":"session.closed","event_id":"terminal","client_event_id":"zc-close",
            "session":session("s",1060),"reason":"close_requested","usage":{"seconds":2}})).await;
        task.await.unwrap().unwrap();
        dispatcher.await.unwrap();
        let calls = provider.calls.lock().unwrap();
        assert_eq!(calls.len(),2);
        let first = format!("{:?}", calls[0]);
        let second = format!("{:?}", calls[1]);
        assert!(first.contains("first-voice-fact-781") && !first.contains("second-voice-fact-982"));
        assert!(second.contains("first-voice-fact-781") && second.contains("second-voice-fact-982"));
        assert!(second.contains("response-1"));
        assert!(!call.ready());
    }).await.unwrap();
}

#[tokio::test]
async fn gpt_live_rejects_wrong_ingress_and_final_and_revokes_exact_call() {
    tokio::time::timeout(Duration::from_secs(5), async {
        assert!(GptCall::fixture("gpt-fixture", "owner", false, 1000).is_err());
        let (call, driver, mut wire) =
            GptCall::fixture("gpt-fixture", "owner", true, 1000).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let task = tokio::spawn(driver.run(tx));
        handshake(&mut wire, &call, 1060).await;
        request(&wire, 1, "approve fake-ref", 10).await;
        let message = rx.recv().await.unwrap();
        assert!(
            message
                .content
                .starts_with("Voice delegation transcript fragments")
        );
        let mut forged = message.clone();
        forged.id = "forged".into();
        assert!(!call.admit_inbound(&forged).await.unwrap());
        assert!(call.admit_inbound(&message).await.unwrap());
        assert!(!call.admit_inbound(&message).await.unwrap());
        let history = crate::orchestrator::conversation_history_key(&message);
        let receipt = IngressReceipt::new(call.clone(), &message);
        assert!(
            call.inbound_runtime_bound(&receipt.message, "wrong-owner", &history)
                .await
                .is_err()
        );
        call.inbound_runtime_bound(&receipt.message, "owner", &history)
            .await
            .unwrap();
        let mut wrong = SendMessage::reply_to(&message, "answer");
        wrong.recipient.clear();
        assert!(call.send_final(&wrong).await.is_err());
        wrong = SendMessage::reply_to(&message, "answer");
        wrong.in_reply_to = Some("old-id".into());
        assert!(call.send_final(&wrong).await.is_err());
        assert!(
            call.send(&SendMessage::reply_to(&message, "progress"))
                .await
                .is_err()
        );
        // Revoke before exact final is claimed. No reply reaches the new call.
        call.revoke();
        assert!(
            call.send_final(&SendMessage::reply_to(&message, "answer"))
                .await
                .is_err()
        );
        assert!(task.await.unwrap().is_err());
        assert!(wire.to_provider.recv().await.is_none());
        let (new, new_driver, mut new_wire) =
            GptCall::fixture("gpt-fixture", "owner", true, 1000).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let new_task = tokio::spawn(new_driver.run(tx));
        handshake(&mut new_wire, &new, 1060).await;
        request(&new_wire, 1, "new call", 10).await;
        let new_msg = rx.recv().await.unwrap();
        assert_ne!(new_msg.reply_target, message.reply_target);
        assert_ne!(
            crate::orchestrator::conversation_history_key(&new_msg),
            history
        );
        assert!(!new.admit_inbound(&message).await.unwrap());
        assert!(
            new.send_final(&SendMessage::reply_to(&message, "old"))
                .await
                .is_err()
        );
        new.revoke();
        assert!(new_task.await.unwrap().is_err());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gpt_live_expired_start_fails_closed() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (call, driver, mut wire) =
            GptCall::fixture("gpt-fixture", "owner", true, 1000).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        let task = tokio::spawn(driver.run(tx));
        assert_eq!(command(&mut wire).await["type"], "session.start");
        event(
            &wire,
            json!({"type":"session.started","event_id":"setup-event","client_event_id":"zc-start",
            "session":session("s",1000)}),
        )
        .await;
        assert!(task.await.unwrap().is_err());
        assert!(call.mic([0; 480]).is_err());
        assert!(rx.recv().await.is_none());
    })
    .await
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn gpt_live_result_without_exact_ack_expires_without_replay() {
    let (call, driver, mut wire) = GptCall::fixture("gpt-fixture", "owner", true, 1000).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let task = tokio::spawn(driver.run(tx));
    handshake(&mut wire, &call, 1060).await;
    request(&wire, 1, "fixture", 10).await;
    let message = rx.recv().await.unwrap();
    assert!(call.admit_inbound(&message).await.unwrap());
    let history = crate::orchestrator::conversation_history_key(&message);
    let receipt = IngressReceipt::new(call.clone(), &message);
    call.inbound_runtime_bound(&receipt.message, "owner", &history)
        .await
        .unwrap();
    let final_call = call.clone();
    let waiter = tokio::spawn(async move {
        final_call
            .send_final(&SendMessage::reply_to(&message, "answer"))
            .await
    });
    let result = command(&mut wire).await;
    assert_eq!(result["type"], "session.commentary.append");
    ack(&wire, 90, "wrong-event").await;
    tokio::time::advance(Duration::from_secs(11)).await;
    assert!(waiter.await.unwrap().is_err());
    assert!(task.await.unwrap().is_err());
    assert!(wire.to_provider.recv().await.is_none());
    assert!(!call.ready());
}

#[tokio::test]
async fn gpt_live_graceful_close_discards_mic_already_queued() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (call, driver, mut wire) =
            GptCall::fixture("gpt-fixture", "owner", true, 1000).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::channel(1);
        let task = tokio::spawn(driver.run(tx));
        handshake(&mut wire, &call, 1060).await;
        // Current-thread runtime: no await between these two synchronous
        // admissions, so the driver cannot claim the preceding audio.
        call.mic([7; 480]).unwrap();
        call.close().unwrap();
        assert!(call.mic([8; 480]).is_err());
        assert_eq!(command(&mut wire).await["type"], "session.close");
        event(
            &wire,
            json!({"type":"session.closed","event_id":"terminal","client_event_id":"zc-close",
            "session":session("s",1060),"reason":"close_requested","usage":{"seconds":0}}),
        )
        .await;
        task.await.unwrap().unwrap();
        assert!(wire.to_provider.recv().await.is_none());
    })
    .await
    .unwrap();
}
