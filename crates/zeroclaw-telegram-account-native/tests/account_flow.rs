#![cfg(unix)]
use std::{
    os::unix::fs::PermissionsExt,
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use tdlib_native::api::types::{AuthorizationState, Chat, Message, Update, User};
use zeroclaw_channels::telegram_account::{
    AccountEnrollment, AccountOutboundAction, SubmissionOutcome, TelegramAccountChannel,
};
use zeroclaw_telegram_account_native::{OwnerProjection, PreparedSend};

const OWNER: AccountEnrollment = AccountEnrollment {
    account_generation: 1,
    self_id: 11,
    owner_id: 42,
    owner_chat_id: 42,
};
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}
fn message(id: i64, sender: i64, outgoing: bool) -> serde_json::Value {
    serde_json::json!({
        "@type":"message","id":id,"sender_id":{"@type":"messageSenderUser","user_id":sender},"chat_id":42,
        "is_outgoing":outgoing,"is_pinned":false,"is_from_offline":false,"can_be_saved":true,
        "has_timestamped_media":false,"is_channel_post":false,"is_paid_star_suggested_post":false,
        "is_paid_gram_suggested_post":false,"contains_unread_mention":false,"contains_unread_poll_votes":false,
        "date":now(),"edit_date":0,"unread_reactions":[],"self_destruct_in":0.0,"auto_delete_in":0.0,
        "via_bot_user_id":0,"sender_business_bot_user_id":0,"sender_boost_count":0,"sender_tag":"",
        "paid_message_star_count":0,"author_signature":"","media_album_id":"0","effect_id":"0",
        "summary_language_code":"","ephemeral_message_id":0,"chat_instance":"0",
        "content":{"@type":"messageText","text":{"@type":"formattedText","text":"synthetic owner text","entities":[]}}
    })
}
fn update(v: serde_json::Value) -> Update {
    serde_json::from_value(v).unwrap()
}
fn new_message(v: serde_json::Value) -> Update {
    update(serde_json::json!({"@type":"updateNewMessage","message":v}))
}
fn user(id: i64) -> User {
    serde_json::from_value(serde_json::json!({
    "@type":"user","id":id,"first_name":"","last_name":"","phone_number":"",
    "accent_color_id":0,"background_custom_emoji_id":"0","profile_accent_color_id":0,"profile_background_custom_emoji_id":"0",
    "is_contact":false,"is_mutual_contact":false,"is_close_friend":false,"is_premium":false,"is_support":false,
    "restricts_new_chats":false,"paid_message_star_count":0,"have_access":true,"type":{"@type":"userTypeRegular"},
    "language_code":"","added_to_attachment_menu":false
})).unwrap()
}
fn chat() -> Chat {
    serde_json::from_value(serde_json::json!({
    "@type":"chat","id":42,"type":{"@type":"chatTypePrivate","user_id":42},"title":"",
    "accent_color_id":0,"background_custom_emoji_id":"0","profile_accent_color_id":0,"profile_background_custom_emoji_id":"0",
    "permissions":{"@type":"chatPermissions","can_send_basic_messages":true,"can_send_audios":false,"can_send_documents":false,
      "can_send_photos":false,"can_send_videos":false,"can_send_video_notes":false,"can_send_voice_notes":false,"can_send_polls":false,
      "can_send_other_messages":false,"can_add_link_previews":false,"can_react_to_messages":false,"can_edit_tag":false,
      "can_change_info":false,"can_invite_users":false,"can_pin_messages":false,"can_create_topics":false},
    "positions":[],"chat_lists":[],"has_protected_content":false,"is_translatable":false,"is_marked_as_unread":false,
    "is_marked_as_spam":false,"view_as_topics":false,"has_scheduled_messages":false,"has_welcome_messages":false,
    "can_be_deleted_only_for_self":false,"can_be_deleted_for_all_users":false,"can_be_reported":false,
    "default_disable_notification":false,"unread_count":0,"last_read_inbox_message_id":0,"last_read_outbox_message_id":0,
    "unread_mention_count":0,"unread_reaction_count":0,"unread_poll_vote_count":0,"message_auto_delete_time":0,
    "reply_markup_message_id":0,"client_data":""
})).unwrap()
}
fn terminal_success(old: i64, final_id: i64, document: bool) -> Update {
    let mut terminal = message(final_id, 11, true);
    if document {
        terminal["content"] = local_document_content();
    }
    update(
        serde_json::json!({"@type":"updateMessageSendSucceeded","old_message_id":old,"message":terminal}),
    )
}
#[test]
fn generated_owner_projection_rejects_unsafe_metadata_without_dispatch() {
    let p = OwnerProjection::new(OWNER).unwrap();
    assert!(
        p.identity(
            &AuthorizationState::AuthorizationStateWaitTdlibParameters,
            &user(11),
            &user(42),
            &chat()
        )
        .is_err()
    );
    let valid = p
        .identity(
            &AuthorizationState::AuthorizationStateReady,
            &user(11),
            &user(42),
            &chat(),
        )
        .unwrap();
    assert_eq!(valid.owner_id, 42);
    assert!(
        p.identity(
            &AuthorizationState::AuthorizationStateReady,
            &user(11),
            &user(43),
            &chat()
        )
        .is_err()
    );
    for (field, value) in [
        ("has_protected_content", serde_json::json!(true)),
        ("message_auto_delete_time", serde_json::json!(30)),
    ] {
        let mut raw = serde_json::to_value(chat()).unwrap();
        raw[field] = value;
        let projected: Chat = serde_json::from_value(raw).unwrap();
        assert!(
            p.identity(
                &AuthorizationState::AuthorizationStateReady,
                &user(11),
                &user(42),
                &projected
            )
            .is_err()
        );
    }

    let invalid = [
        ("chat_id", serde_json::json!(43)),
        (
            "sender_id",
            serde_json::json!({"@type":"messageSenderUser","user_id":43}),
        ),
        ("is_outgoing", serde_json::json!(true)),
        ("is_from_offline", serde_json::json!(true)),
        ("can_be_saved", serde_json::json!(false)),
        ("is_channel_post", serde_json::json!(true)),
        ("edit_date", serde_json::json!(100)),
        ("auto_delete_in", serde_json::json!(1.0)),
        ("via_bot_user_id", serde_json::json!(12)),
        ("is_paid_star_suggested_post", serde_json::json!(true)),
        ("paid_message_star_count", serde_json::json!(1)),
        ("ephemeral_message_id", serde_json::json!(1)),
        ("media_album_id", serde_json::json!("2")),
        ("date", serde_json::json!(1)),
    ];
    for (field, value) in invalid {
        let mut v = message(7, 42, false);
        v[field] = value;
        assert!(p.text(new_message(v), now()).is_err(), "{field}");
    }
    for field in ["receiver_id", "guest_bot_caller_id"] {
        let mut v = message(7, 42, false);
        v[field] = serde_json::json!({"@type":"messageSenderUser","user_id":42});
        assert!(p.text(new_message(v), now()).is_err());
    }
    let mut pending = message(7, 42, false);
    pending["sending_state"] =
        serde_json::json!({"@type":"messageSendingStatePending","sending_id":1});
    assert!(p.text(new_message(pending), now()).is_err());
    let mut missing = message(7, 42, false);
    missing.as_object_mut().unwrap().remove("can_be_saved");
    assert!(serde_json::from_value::<Message>(missing).is_err());
    let valid = p.text(new_message(message(7, 42, false)), now()).unwrap();
    assert_eq!(valid.body, "synthetic owner text");
}
#[derive(Clone, Copy)]
enum SendCase {
    EarlySuccess,
    EarlyConflict,
    LocalSuccess,
    CachedDelete,
    WrongSendingId,
    DocumentPermissionLost,
}
#[derive(Clone, Copy)]
enum FormatCase {
    Plain,
    Valid,
    InvalidOffset,
    UnsupportedEntity,
    ParseError,
    PaddedCaption,
}

async fn run_actual_flow(case: SendCase, format: FormatCase, draft: bool) {
    run_actual_flow_options(case, format, draft, false).await;
}
async fn run_actual_flow_options(case: SendCase, format: FormatCase, draft: bool, document: bool) {
    use zeroclaw_api::{
        channel::{Channel, ChannelMessage, ConversationCapabilityReadiness as R, SendMessage},
        media::MediaAttachment,
    };
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let (channel, mut outbound) = TelegramAccountChannel::open_with_options(
        "private".into(),
        OWNER,
        dir.path().join("receipt.sqlite"),
        zeroclaw_channels::telegram_account::AccountChannelOptions {
            draft_streaming: draft,
            outbound_documents: document,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let channel = std::sync::Arc::new(channel);
    let p = OwnerProjection::new(OWNER).unwrap();
    let ticket = channel.begin_authorization().await.unwrap();
    let mut chat_wire = serde_json::to_value(chat()).unwrap();
    chat_wire["permissions"]["can_send_documents"] = serde_json::json!(document);
    let verified_chat: Chat = serde_json::from_value(chat_wire).unwrap();
    let identity = channel
        .verify_native_identity(
            ticket,
            p.identity(
                &AuthorizationState::AuthorizationStateReady,
                &user(11),
                &user(42),
                &verified_chat,
            )
            .unwrap(),
        )
        .await
        .unwrap();
    assert!(channel.capture_receive_authority().await.is_err());
    channel.set_consent(true, false).await.unwrap();
    channel
        .bind_owner_route("agent".into(), "history".into())
        .await
        .unwrap();
    let capture = channel.capture_receive_authority().await.unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let listener_channel = channel.clone();
    let listener = tokio::spawn(async move { listener_channel.listen(tx).await });
    channel
        .submit_text(
            capture,
            p.text(new_message(message(7, 42, false)), now()).unwrap(),
            Instant::now(),
        )
        .await
        .unwrap();
    let msg = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(msg.content, "synthetic owner text");
    assert!(channel.admit_inbound(&msg).await.unwrap());
    let receipt = ChannelMessage::new(
        &msg.id,
        &msg.sender,
        &msg.reply_target,
        "",
        &msg.channel,
        msg.timestamp,
    );
    let mut receipt = receipt;
    receipt.channel_alias = msg.channel_alias.clone();
    assert!(channel.inbound_authority_current(&receipt).await.unwrap());
    channel
        .inbound_runtime_bound(&receipt, "agent", "history")
        .await
        .unwrap();
    let final_text = if draft {
        "..."
    } else if matches!(format, FormatCase::Plain) {
        "synthetic final"
    } else {
        "🦀 **synthetic final**"
    };
    let attachment = MediaAttachment {
        file_name: "report.txt".into(),
        data: b"private fixture document".to_vec(),
        mime_type: Some("text/plain".into()),
        marker: None,
    };
    let file_reply = SendMessage::reply_to(&msg, final_text)
        .with_attachments(vec![attachment.clone()])
        .with_inline_attachments(false)
        .suppress_voice();
    let expected_ready = if document && !draft {
        R::Available
    } else {
        R::Unsupported
    };
    assert_eq!(
        channel
            .final_reply_attachment_readiness("42", &receipt.id)
            .await,
        expected_ready
    );
    assert_eq!(
        channel
            .final_reply_attachment_readiness("43", &receipt.id)
            .await,
        R::Blocked
    );
    assert!(channel.send(&file_reply).await.is_err()); // never a generic send
    if !document || draft {
        assert!(channel.send_final(&file_reply).await.is_err());
    } else {
        assert_eq!(
            channel
                .final_reply_attachment_readiness("42", "foreign")
                .await,
            R::Unknown
        );
        channel
            .update_native_document_permission(identity, Some(false))
            .await
            .unwrap();
        assert_eq!(
            channel
                .final_reply_attachment_readiness("42", &receipt.id)
                .await,
            R::Blocked
        );
        assert!(channel.send_final(&file_reply).await.is_err());
        channel
            .update_native_document_permission(identity, None)
            .await
            .unwrap();
        assert_eq!(
            channel
                .final_reply_attachment_readiness("42", &receipt.id)
                .await,
            R::Unknown
        );
        assert!(channel.send_final(&file_reply).await.is_err());
        channel
            .update_native_document_permission(identity, Some(true))
            .await
            .unwrap();
        for invalid in [
            file_reply.clone().with_inline_attachments(true),
            file_reply
                .clone()
                .with_attachments(vec![attachment.clone(), attachment.clone()]),
            file_reply.clone().with_attachments(vec![MediaAttachment {
                file_name: "../escape.txt".into(),
                ..attachment.clone()
            }]),
            file_reply.clone().with_attachments(vec![MediaAttachment {
                file_name: "CON.txt".into(),
                ..attachment.clone()
            }]),
            file_reply.clone().with_attachments(vec![MediaAttachment {
                data: vec![
                    0;
                    zeroclaw_channels::telegram_account::MAX_ACCOUNT_MEDIA_BYTES as usize + 1
                ],
                ..attachment.clone()
            }]),
            SendMessage::reply_to(&msg, "🦀".repeat(513))
                .with_attachments(vec![attachment.clone()])
                .with_inline_attachments(false)
                .suppress_voice(),
        ] {
            assert!(channel.send_final(&invalid).await.is_err());
            assert!(outbound.try_recv().is_err());
        }
        let mut foreign = file_reply.clone();
        foreign.recipient = "43".into();
        assert!(channel.send_final(&foreign).await.is_err());
        let cancelled = tokio_util::sync::CancellationToken::new();
        cancelled.cancel();
        assert!(
            channel
                .send_final(&file_reply.clone().with_cancellation(cancelled))
                .await
                .is_err()
        );
        assert!(outbound.try_recv().is_err());
    }
    let sender = channel.clone();
    let task = tokio::spawn(async move {
        let reply = if document && !draft {
            file_reply
        } else {
            SendMessage::reply_to(&msg, final_text)
        };
        if draft {
            sender
                .send_draft(&reply)
                .await
                .map(|id| assert_eq!(id.as_deref(), Some(msg.id.as_str())))
        } else {
            sender.send_final(&reply).await
        }
    });
    let offer = tokio::time::timeout(std::time::Duration::from_secs(2), outbound.recv())
        .await
        .unwrap()
        .unwrap();
    let claimed = channel.claim_outbound_for(identity, offer).await.unwrap();
    let mut submission = PreparedSend::new(OWNER, claimed, 13).unwrap();
    submission.apply_telegram_formatting(|html| {
        assert_eq!(html, "🦀 <b>synthetic final</b>");
        let offset = match format {
            FormatCase::Plain => panic!("plain text must not require parsing"),
            FormatCase::ParseError => return None,
            FormatCase::Valid | FormatCase::UnsupportedEntity => 3,
            FormatCase::PaddedCaption => 1027,
            FormatCase::InvalidOffset => 1, // Splits the crab's surrogate pair.
        };
        let entity_type = if matches!(format, FormatCase::UnsupportedEntity) {
            serde_json::json!({"@type":"textEntityTypeMentionName", "user_id":99})
        } else {
            serde_json::json!({"@type":"textEntityTypeBold"})
        };
        let parsed = if matches!(format, FormatCase::PaddedCaption) {
            format!("{}🦀 synthetic final", " ".repeat(1024))
        } else {
            "🦀 synthetic final".to_string()
        };
        Some(serde_json::from_value(serde_json::json!({"@type":"formattedText", "text":parsed, "entities":[{"@type":"textEntity", "offset":offset,"length":15,"type":entity_type}]})).unwrap())
    });
    let request = submission.take_request().unwrap();
    assert!(submission.take_request().is_none());
    submission
        .authorize_handoff(&channel, identity)
        .await
        .unwrap();
    let wire = serde_json::to_value(request).unwrap();
    assert_eq!(wire["@type"], "sendMessage");
    assert_eq!(wire["chat_id"], 42);
    let text_field = if document && !draft {
        "caption"
    } else {
        "text"
    };
    assert_eq!(
        wire["input_message_content"][text_field]["text"],
        if matches!(format, FormatCase::Valid) {
            "🦀 synthetic final"
        } else {
            final_text
        }
    );
    assert_eq!(
        wire["input_message_content"][text_field]["entities"]
            .as_array()
            .unwrap()
            .len(),
        usize::from(matches!(format, FormatCase::Valid))
    );
    assert_eq!(wire["options"]["allow_paid_broadcast"], false);
    assert_eq!(wire["options"]["paid_message_star_count"], 0);
    let snapshot = if document && !draft {
        let content = &wire["input_message_content"];
        assert_eq!(content["@type"], "inputMessageDocument");
        assert_eq!(content["document"]["@type"], "inputDocument");
        assert_eq!(content["document"]["disable_content_type_detection"], true);
        assert!(content["document"]["thumbnail"].is_null());
        let file = &content["document"]["document"];
        assert_eq!(file["@type"], "inputFileLocal");
        let path = std::path::PathBuf::from(file["path"].as_str().unwrap());
        assert_eq!(path.file_name().unwrap(), "report.txt");
        assert_eq!(std::fs::read(&path).unwrap(), attachment.data);
        assert_eq!(
            std::fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        Some(path)
    } else {
        assert_eq!(
            wire["input_message_content"]["link_preview_options"]["is_disabled"],
            true
        );
        None
    };
    // Early final update may precede the exact typed local response.
    submission.observe(update(
        serde_json::json!({"@type":"updateMessageSendAcknowledged","chat_id":42,"message_id":100}),
    ));
    let mut wrong = message(501, 11, true);
    wrong["chat_id"] = serde_json::json!(43);
    submission.observe(update(serde_json::json!({"@type":"updateMessageSendSucceeded","old_message_id":100,"message":wrong})));
    submission.observe(terminal_success(999, 1000, document && !draft));
    if matches!(case, SendCase::EarlySuccess | SendCase::EarlyConflict) {
        submission.observe(terminal_success(100, 101, document && !draft));
    }
    if matches!(case, SendCase::EarlyConflict) {
        submission.observe(terminal_success(100, 102, document && !draft));
    }
    assert!(submission.outcome().is_none());
    let mut local = message(100, 11, true);
    if document && !draft {
        local["content"] = local_document_content();
    }
    local["sending_state"] = serde_json::json!({"@type":"messageSendingStatePending","sending_id":if matches!(case, SendCase::WrongSendingId) {14} else {13}});
    let local_result = submission.bind_local(serde_json::from_value::<Message>(local).unwrap());
    if matches!(case, SendCase::WrongSendingId) {
        assert!(local_result.is_err());
    } else {
        local_result.unwrap();
    }
    if matches!(
        case,
        SendCase::LocalSuccess | SendCase::DocumentPermissionLost
    ) {
        assert!(submission.outcome().is_none());
        if matches!(case, SendCase::DocumentPermissionLost) {
            channel
                .update_native_document_permission(identity, Some(false))
                .await
                .unwrap();
        }
        submission.observe(terminal_success(100, 101, document && !draft));
    }
    if matches!(case, SendCase::CachedDelete) {
        assert!(submission.outcome().is_none());
        submission.observe(update(serde_json::json!({
            "@type":"updateDeleteMessages","chat_id":42,"message_ids":[100],"is_permanent":false,"from_cache":true
        })));
        submission.observe(terminal_success(100, 101, document && !draft)); // cannot overwrite Unknown
    }
    let expected = if matches!(case, SendCase::EarlySuccess | SendCase::LocalSuccess) {
        SubmissionOutcome::Delivered
    } else {
        SubmissionOutcome::Unknown
    };
    if let Some(path) = &snapshot {
        assert!(path.exists());
    }
    assert_eq!(
        submission.outcome(),
        Some(if matches!(case, SendCase::DocumentPermissionLost) {
            SubmissionOutcome::Delivered
        } else {
            expected
        })
    );
    assert_eq!(
        submission
            .complete_native(&channel, identity)
            .await
            .unwrap(),
        expected
    );
    if let Some(path) = &snapshot {
        assert!(!path.parent().unwrap().exists());
    }
    if expected == SubmissionOutcome::Unknown {
        assert!(task.await.unwrap().is_err());
    } else {
        task.await.unwrap().unwrap();
        if draft {
            let (finalized, ()) = tokio::join!(
                channel.finalize_draft("42", &receipt.id, "final", false),
                async {
                    let offer =
                        tokio::time::timeout(std::time::Duration::from_secs(2), outbound.recv())
                            .await
                            .unwrap()
                            .unwrap();
                    let claim = channel.claim_outbound_for(identity, offer).await.unwrap();
                    // The exact correlated terminal server ID (101), not the
                    // provisional local ID (100) or foreign successful update.
                    assert_eq!(
                        claim.action,
                        AccountOutboundAction::Edit {
                            message_id: 101,
                            revision: 1
                        }
                    );
                    channel
                        .validate_native_claim(identity, &claim)
                        .await
                        .unwrap();
                    assert_eq!(
                        channel
                            .complete_native_claim(identity, claim, SubmissionOutcome::Delivered)
                            .await
                            .unwrap(),
                        SubmissionOutcome::Delivered
                    );
                }
            );
            finalized.unwrap();
            assert!(outbound.try_recv().is_err());
        }
        channel.inbound_returned(&receipt).await.unwrap();
    }
    assert!(outbound.try_recv().is_err()); // No replay or second document.
    channel.close().await.unwrap();
    listener.await.unwrap().unwrap();
}

#[tokio::test]
async fn generated_tdlib_update_reaches_actual_account_channel_and_exact_terminal_receipt() {
    run_actual_flow(SendCase::EarlySuccess, FormatCase::Valid, false).await;
}

#[tokio::test]
async fn generated_tdlib_conflicting_early_terminal_updates_are_unknown_not_success() {
    run_actual_flow(SendCase::EarlyConflict, FormatCase::Plain, false).await;
}

#[tokio::test]
async fn generated_native_local_then_terminal_is_delivered() {
    run_actual_flow(SendCase::LocalSuccess, FormatCase::Plain, false).await;
}
#[tokio::test]
async fn generated_native_cached_delete_and_wrong_sending_id_are_unknown() {
    run_actual_flow(SendCase::CachedDelete, FormatCase::Plain, false).await;
    run_actual_flow(SendCase::WrongSendingId, FormatCase::Plain, false).await;
}

#[tokio::test]
async fn native_formatting_invalid_or_disallowed_entities_and_parser_error_preserve_literal_send() {
    run_actual_flow(SendCase::LocalSuccess, FormatCase::InvalidOffset, false).await;
    run_actual_flow(SendCase::LocalSuccess, FormatCase::UnsupportedEntity, false).await;
    run_actual_flow(SendCase::LocalSuccess, FormatCase::ParseError, false).await;
}

#[tokio::test]
async fn draft_reducer_binds_only_confirmed_server_message_not_local_or_foreign_ids() {
    run_actual_flow(SendCase::EarlySuccess, FormatCase::Plain, true).await;
    run_actual_flow(SendCase::EarlyConflict, FormatCase::Plain, true).await;
}

fn local_document_content() -> serde_json::Value {
    serde_json::json!({"@type":"messageDocument","document":null,"caption":{"@type":"formattedText","text":"synthetic final","entities":[]}})
}

#[tokio::test]
async fn native_document_final_uses_exact_actor_receipt_typed_request_and_private_snapshot() {
    run_actual_flow_options(SendCase::LocalSuccess, FormatCase::Valid, false, true).await;
    run_actual_flow_options(
        SendCase::LocalSuccess,
        FormatCase::PaddedCaption,
        false,
        true,
    )
    .await;
    run_actual_flow_options(SendCase::EarlyConflict, FormatCase::Plain, false, true).await;
    run_actual_flow_options(
        SendCase::DocumentPermissionLost,
        FormatCase::Plain,
        false,
        true,
    )
    .await;
    run_actual_flow_options(SendCase::LocalSuccess, FormatCase::Plain, true, true).await;
}
