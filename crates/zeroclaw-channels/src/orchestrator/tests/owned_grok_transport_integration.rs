//! Real WebSocket, owned dispatcher and exact host consumption fixture.
use super::*;
use crate::speech_to_speech::SpeechToSpeechChannel;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn owned_grok_real_socket_requires_exact_tracked_consumption() {
    owned_grok_real_socket(true, false, false).await;
}

#[tokio::test]
async fn owned_grok_missing_assistant_final_marks_gap_without_closing() {
    owned_grok_real_socket(false, false, false).await;
}

#[tokio::test]
async fn owned_grok_rejects_unbound_replayed_and_malformed_caller_observations() {
    owned_grok_real_socket(true, true, false).await;
}

#[tokio::test]
async fn owned_grok_committed_caller_without_final_marks_gap() {
    owned_grok_real_socket(true, false, true).await;
}

async fn owned_grok_real_socket(final_available: bool, invalid_caller: bool, omitted_caller: bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        use crate::speech_to_speech::{grok_live_ws::registered_grok_loopback, media::{admitted_tracked_call_media, pcm48k::{Pcm48kBridge, CaptureDisposition}}, voice_transcript::TranscriptRole};
        use futures_util::{SinkExt, StreamExt};
        use serde_json::{json, Value};
        use tokio_websockets::{Message, ServerBuilder};
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use std::num::NonZeroU64;
        let call = Arc::new(SpeechToSpeechChannel::new_owned("grok_fixture", "fixture-owner").unwrap());
        let model = Arc::new(HistoryCaptureModelProvider::default());
        let channel: Arc<dyn Channel> = call.clone();
        let mut ctx = test_runtime_ctx_with_config_agent_and_provider_ref(channel.clone(), model.clone(), zeroclaw_config::schema::Config::default(), zeroclaw_config::schema::AliasedAgentConfig::default(), "test-provider", None);
        let registry = configured_channel_map(&[ConfiguredChannel {display_name:"Owned Grok fixture",alias:Some("grok_fixture".into()),channel:channel.clone()}]);
        let key="speech_to_speech.grok_fixture".to_owned();
        assert!(Arc::ptr_eq(registry.get(&key).unwrap(), &channel));
        let inner=Arc::get_mut(&mut ctx).unwrap(); inner.agent_alias=Arc::new("fixture-owner".into()); inner.channels_by_name=Arc::new(registry);
        let router=AgentRouter::multi(HashMap::from([("fixture-owner".into(),ctx)]), HashMap::from([(key,"fixture-owner".into())]),None,None,None);
        let owner=CancellationToken::new();
        let (endpoint,mut media)=admitted_tracked_call_media("grok_fixture", &owner).unwrap();
        let mut observation=media.observe_transcript().unwrap();
        let mut bridge=Pcm48kBridge::new(endpoint);
        let (from_call,mut pending)=mpsc::channel(1);
        let listener={let call=call.clone();
            ::zeroclaw_spawn::spawn!(async move {call.listen(from_call).await})};
        while !call.registered_media_ready() {tokio::task::yield_now().await;}
        let (client,server)=tokio::io::duplex(32*1024);
        let deadline=std::time::Instant::now()+Duration::from_secs(5);
        let (setup_sent,setup_ready)=tokio::sync::oneshot::channel();
        let (marker_ready,marker_available)=tokio::sync::oneshot::channel();
        let (no_early,proof)=tokio::sync::oneshot::channel();
        let (continuation_sent,continued)=tokio::sync::oneshot::channel();
        let peer=::zeroclaw_spawn::spawn!(async move {
            let (_,mut ws)=ServerBuilder::new().accept(server).await.unwrap();
            let wire=|v:Value| Message::text(v.to_string());
            ws.send(wire(json!({"type":"session.created","event_id":"s","session":{"id":"s"}}))).await.unwrap();
            ws.send(wire(json!({"type":"conversation.created","event_id":"c","conversation":{"id":"c"}}))).await.unwrap();
            let update:Value=serde_json::from_str(ws.next().await.unwrap().unwrap().as_text().unwrap()).unwrap();
            let mut session=update["session"].clone(); session["id"]=json!("s");
            ws.send(wire(json!({"type":"session.updated","event_id":"ready","session":session}))).await.unwrap();
            setup_sent.send(()).unwrap();
            let input:Value=serde_json::from_str(ws.next().await.unwrap().unwrap().as_text().unwrap()).unwrap();
        assert_eq!(input["type"],"input_audio_buffer.append");
            let bytes=STANDARD.decode(input["audio"].as_str().unwrap()).unwrap();
        assert_eq!(bytes.len(),640);
        assert!(bytes.iter().any(|x|*x!=0));
            let committed = |event: &str, item: &str| json!({
                "type":"input_audio_buffer.committed","event_id":event,"item_id":item
            });
            let completed = |event: &str, item: &str, text: Value| json!({
                "type":"conversation.item.input_audio_transcription.completed",
                "event_id":event,"item_id":item,"transcript":text
            });
            if invalid_caller {
                let mut wrong_index = completed("bad-index-final", "bad-index", json!("wrong index"));
                wrong_index["content_index"] = json!(1);
                let mut malformed_event = committed("malformed", "malformed");
                malformed_event.as_object_mut().unwrap().remove("event_id");
                for event in [
                    completed("early", "late", json!("too early")),
                    committed("late-commit", "late"),
                    completed("late-final", "late", json!("too late")),
                    json!({"type":"conversation.item.added","event_id":"text-item","item":{"id":"text","role":"user","type":"message"}}),
                    completed("text-final", "text", json!("not audio")),
                    committed("bad-index-commit", "bad-index"),
                    wrong_index,
                    completed("bad-index-retry", "bad-index", json!("retry")),
                    committed("bad-text-commit", "bad-text"),
                    completed("bad-text-final", "bad-text", json!(17)),
                    completed("bad-text-retry", "bad-text", json!("retry")),
                    malformed_event,
                    committed("malformed-retry", "malformed"),
                    completed("malformed-final", "malformed", json!("retry")),
                    committed("duplicate", "duplicate"),
                    committed("duplicate", "duplicate"),
                    completed("duplicate-final", "duplicate", json!("duplicate")),
                ] {
                    ws.send(wire(event)).await.unwrap();
                }
            }
            if final_available {
                ws.send(wire(committed("caller-commit", "caller"))).await.unwrap();
                let mut final_event = completed("caller-final", "caller", json!("provider-reported question"));
                final_event["content_index"] = json!(0);
                ws.send(wire(final_event.clone())).await.unwrap();
                if invalid_caller {
                    ws.send(wire(final_event)).await.unwrap();
                    ws.send(wire(completed("caller-replay", "caller", json!("replay")))).await.unwrap();
                    ws.send(wire(committed("caller-recommit", "caller"))).await.unwrap();
                    ws.send(wire(completed("caller-reopened", "caller", json!("reopened")))).await.unwrap();
                    ws.send(wire(committed("new-commit", "new"))).await.unwrap();
                    ws.send(wire(completed("new-final", "new", json!("another question")))).await.unwrap();
                }
                if omitted_caller {
                    ws.send(wire(committed("omitted-commit", "omitted"))).await.unwrap();
                }
            }
            ws.send(wire(json!({"type":"response.created","event_id":"r","response":{"id":"r"}}))).await.unwrap();
            ws.send(wire(json!({"type":"response.output_audio.delta","event_id":"a","response_id":"r","delta":STANDARD.encode([7u8,0].repeat(480))}))).await.unwrap();
            if final_available {
                ws.send(wire(json!({"type":"response.output_audio_transcript.delta","event_id":"td","response_id":"r","delta":"not final"}))).await.unwrap();
                ws.send(wire(json!({"type":"response.output_audio_transcript.done","event_id":"t","response_id":"r","transcript":"provider-reported answer"}))).await.unwrap();
            }
            for event in [json!({"type":"response.function_call_arguments.done","event_id":"f","response_id":"r","call_id":"call","name":"consult_agent","arguments":"{\"prompt\":\"grok-owner-fact-932\"}"}), json!({"type":"response.done","event_id":"d","response":{"id":"r","status":"completed"}})] {ws.send(wire(event)).await.unwrap();}
            let reply:Value=serde_json::from_str(ws.next().await.unwrap().unwrap().as_text().unwrap()).unwrap();
        assert_eq!(reply["item"]["call_id"],"call");
        assert!(reply["item"]["output"].as_str().unwrap().contains("response-1"));
            marker_available.await.unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(20),ws.next()).await.is_err()); no_early.send(()).unwrap();
            let next:Value=serde_json::from_str(ws.next().await.unwrap().unwrap().as_text().unwrap()).unwrap();
        assert_eq!(next["type"],"response.create");
            continuation_sent.send(()).unwrap();
            let input:Value=serde_json::from_str(ws.next().await.unwrap().unwrap().as_text().unwrap()).unwrap();
            assert_eq!(input["type"],"input_audio_buffer.append");
            let bytes=STANDARD.decode(input["audio"].as_str().unwrap()).unwrap();
            assert_eq!(bytes.len(),640);
            assert!(bytes.iter().any(|x|*x!=0));
        });
        let mut driver={let call=call.clone();
            ::zeroclaw_spawn::spawn!(async move {registered_grok_loopback(&call,media,client,deadline).await})};
        setup_ready.await.unwrap();
        let capture_deadline=std::time::Instant::now()+Duration::from_millis(100);
        assert_eq!(bridge.capture_remote(1,[700;480],capture_deadline),CaptureDisposition::Buffered);
        assert_eq!(bridge.capture_remote(2,[700;480],capture_deadline),CaptureDisposition::Submitted);
        let msg=pending.recv().await.unwrap();
        // The consult is now admitted; keep its dispatcher reply pending
        // while ordinary fresh silence reaches the same owned media driver.
        let capture_deadline=std::time::Instant::now()+Duration::from_millis(500);
        assert_eq!(bridge.capture_remote(3,[0;480],capture_deadline),CaptureDisposition::Buffered);
        assert_eq!(bridge.capture_remote(4,[0;480],capture_deadline),CaptureDisposition::Submitted);
        assert!(tokio::time::timeout(Duration::from_millis(40), &mut driver).await.is_err());
        let(tx,rx)=mpsc::channel(1);tx.send(msg).await.unwrap();drop(tx);
        let dispatcher=::zeroclaw_spawn::spawn!(run_message_dispatch_loop(rx,router,1));dispatcher.await.unwrap();
        let mut tick=0u64;
        let mut accepted=0u64;
        let mut signal=false;
        let receipt = loop {
            tick += 1;
            let frame = bridge.playback_local(tick);
            if let Some(offer) = bridge.take_current_tracked(frame)
                && offer.needs_native_enqueue()
            {
                signal |= offer.samples.iter().any(|x| *x != 0);
                accepted += 1;
                if let Some(receipt) = offer.mark_enqueued(NonZeroU64::new(accepted).unwrap()) {
                    break receipt;
                }
            }
            tokio::task::yield_now().await;
        };
        assert!(signal);
        assert!(accepted>=4);
        marker_ready.send(()).unwrap();
        proof.await.unwrap();
        // Synthetic ordered consumer sequence, not real native playout or remote hearing.
        assert!(bridge.confirm_consumed(receipt,accepted));
        // Wait for the peer to observe the continuation before submitting
        // the next capture; that same socket must still accept fresh audio.
        continued.await.unwrap();
        let capture_deadline=std::time::Instant::now()+Duration::from_millis(500);
        assert_eq!(bridge.capture_remote(5,[900;480],capture_deadline),CaptureDisposition::Buffered);
        assert_eq!(bridge.capture_remote(6,[900;480],capture_deadline),CaptureDisposition::Submitted);
        peer.await.unwrap();
        owner.cancel();
        let _=driver.await.unwrap();
        listener.abort();
        let _=listener.await;
        assert!(bridge.is_closed());
        let snapshot=observation.take_snapshot().expect("sealed transcript observation");
        let turns: Vec<_> = snapshot.turns.iter()
            .map(|turn| (turn.role, turn.text.as_str(), turn.finalized))
            .collect();
        let mut expected = Vec::new();
        if final_available {
            expected.push((TranscriptRole::Caller, "provider-reported question", true));
            if invalid_caller {
                expected.push((TranscriptRole::Caller, "another question", true));
            }
            expected.push((TranscriptRole::Assistant, "provider-reported answer", true));
        }
        assert_eq!(turns, expected);
        assert_eq!(snapshot.missing_caller, !final_available);
        assert_eq!(snapshot.missing_assistant, !final_available);
        assert_eq!(snapshot.gap, !final_available || invalid_caller || omitted_caller);
        assert!(snapshot.coverage_unknown);
        assert!(observation.take_snapshot().is_none());
        let calls=model.calls.lock().unwrap();
        assert_eq!(calls.len(),1);
        assert!(format!("{:?}",calls[0]).contains("grok-owner-fact-932"));
    }).await.unwrap();
}

#[tokio::test]
async fn owned_grok_end_session_succeeds_only_after_tracked_consumption() {
    owned_grok_end_session_case(true).await;
}

#[tokio::test]
async fn owned_grok_remote_close_before_end_drain_is_failure() {
    owned_grok_end_session_case(false).await;
}

async fn owned_grok_end_session_case(graceful: bool) {
    use crate::speech_to_speech::{
        grok_live_ws::registered_grok_loopback,
        media::{
            admitted_tracked_call_media,
            pcm48k::{CaptureDisposition, Pcm48kBridge},
        },
    };
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use std::num::NonZeroU64;
    use tokio_websockets::{Message, ServerBuilder};

    tokio::time::timeout(Duration::from_secs(10), async {
        let call =
            Arc::new(SpeechToSpeechChannel::new_owned("grok_fixture", "fixture-owner").unwrap());
        let owner = CancellationToken::new();
        let (endpoint, media) = admitted_tracked_call_media("grok_fixture", &owner).unwrap();
        let mut bridge = Pcm48kBridge::new(endpoint);
        let (from_call, mut pending) = mpsc::channel(1);
        let listener = {
            let call = call.clone();
            ::zeroclaw_spawn::spawn!(async move { call.listen(from_call).await })
        };
        while !call.registered_media_ready() {
            tokio::task::yield_now().await;
        }

        let (client, server) = tokio::io::duplex(32 * 1024);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let (setup_sent, setup_ready) = tokio::sync::oneshot::channel();
        let (reply_seen, output_written) = tokio::sync::oneshot::channel();
        let (marker_ready, marker_available) = tokio::sync::oneshot::channel();
        let (no_early, proof) = tokio::sync::oneshot::channel();
        let peer = ::zeroclaw_spawn::spawn!(async move {
            let (_, mut ws) = ServerBuilder::new().accept(server).await.unwrap();
            let wire = |v: Value| Message::text(v.to_string());
            ws.send(wire(json!({"type":"session.created","event_id":"s","session":{"id":"s"}}))).await.unwrap();
            ws.send(wire(json!({"type":"conversation.created","event_id":"c","conversation":{"id":"c"}}))).await.unwrap();
            let update: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().as_text().unwrap()).unwrap();
            let mut session = update["session"].clone();
            session["id"] = json!("s");
            ws.send(wire(json!({"type":"session.updated","event_id":"ready","session":session}))).await.unwrap();
            setup_sent.send(()).unwrap();
            let input: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().as_text().unwrap()).unwrap();
            assert_eq!(input["type"], "input_audio_buffer.append");
            let bytes = STANDARD.decode(input["audio"].as_str().unwrap()).unwrap();
            assert_eq!(bytes.len(), 640);
            assert!(bytes.iter().any(|x| *x != 0));
            for event in [
                json!({"type":"response.created","event_id":"r","response":{"id":"r"}}),
                json!({"type":"response.output_audio.delta","event_id":"a","response_id":"r","delta":STANDARD.encode([7u8,0].repeat(480))}),
                json!({"type":"response.function_call_arguments.done","event_id":"f","response_id":"r","call_id":"end","name":"end_session","arguments":"{}"}),
                json!({"type":"response.done","event_id":"d","response":{"id":"r","status":"completed"}}),
            ] {
                ws.send(wire(event)).await.unwrap();
            }
            let reply: Value = serde_json::from_str(ws.next().await.unwrap().unwrap().as_text().unwrap()).unwrap();
            assert_eq!(reply["type"], "conversation.item.create");
            assert_eq!(reply["item"]["type"], "function_call_output");
            assert_eq!(reply["item"]["call_id"], "end");
            assert_eq!(
                serde_json::from_str::<Value>(reply["item"]["output"].as_str().unwrap()).unwrap(),
                json!({"result":"ended"})
            );
            reply_seen.send(()).unwrap();
            marker_available.await.unwrap();
            assert!(tokio::time::timeout(Duration::from_millis(20), ws.next()).await.is_err());
            no_early.send(()).unwrap();
            if !graceful {
                // Remote hangup is not the locally completed end transition.
                ws.send(Message::close(None, "")).await.unwrap();
            } else if let Some(Ok(message)) = ws.next().await {
                assert!(message.is_close(), "unexpected post-end wire message");
            }
        });
        let mut driver = {
            let call = call.clone();
            ::zeroclaw_spawn::spawn!(async move {
                registered_grok_loopback(&call, media, client, deadline).await
            })
        };
        setup_ready.await.unwrap();
        let capture_deadline = std::time::Instant::now() + Duration::from_millis(500);
        assert_eq!(
            bridge.capture_remote(1, [700; 480], capture_deadline),
            CaptureDisposition::Buffered
        );
        assert_eq!(
            bridge.capture_remote(2, [700; 480], capture_deadline),
            CaptureDisposition::Submitted
        );
        output_written.await.unwrap();
        let mut tick = 0u64;
        let mut accepted = 0u64;
        let mut signal = false;
        let receipt = loop {
            tick += 1;
            let frame = bridge.playback_local(tick);
            if let Some(offer) = bridge.take_current_tracked(frame)
                && offer.needs_native_enqueue()
            {
                signal |= offer.samples.iter().any(|x| *x != 0);
                accepted += 1;
                if let Some(receipt) = offer.mark_enqueued(NonZeroU64::new(accepted).unwrap()) {
                    break receipt;
                }
            }
            tokio::task::yield_now().await;
        };
        assert!(signal);
        assert!(accepted >= 4);
        assert!(tokio::time::timeout(Duration::from_millis(20), &mut driver).await.is_err());
        marker_ready.send(()).unwrap();
        proof.await.unwrap();
        if graceful {
            // Wake both the drain and capture paths before yielding. Either
            // may win scheduling; neither may produce an extra wire append.
            assert!(bridge.confirm_consumed(receipt, accepted));
            let capture_deadline = std::time::Instant::now() + Duration::from_millis(500);
            assert_eq!(
                bridge.capture_remote(3, [700; 480], capture_deadline),
                CaptureDisposition::Buffered
            );
            assert_eq!(
                bridge.capture_remote(4, [700; 480], capture_deadline),
                CaptureDisposition::Submitted
            );
        }
        let outcome = driver.await.unwrap();
        if graceful {
            outcome.expect("locally completed end_session must be successful");
        } else {
            assert_eq!(outcome.unwrap_err().to_string(), "media provider closed");
        }
        peer.await.unwrap();
        assert!(bridge.is_closed());
        assert!(!owner.is_cancelled());
        assert!(pending.try_recv().is_err(), "end_session must not delegate to agent");
        listener.abort();
        let _ = listener.await;
    })
    .await
    .unwrap();
}
