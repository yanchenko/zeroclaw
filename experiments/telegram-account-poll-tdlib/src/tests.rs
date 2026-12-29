use super::contract::*;
use serde_json::{Value, json};
use zeroclaw_api::channel::{NativePollReadiness, PollRequest, PollVoteReply};

fn facts() -> GroupFacts {
    GroupFacts {
        alias: "fixture",
        chat: -10042,
        self_user: 77,
        account_generation: 9,
        auth_epoch: 3,
        revision: 4,
        ready: true,
        schema_matches: true,
        explicit_fixture_group: true,
        ordinary_member: true,
        scope: Scope::OrdinaryGroup,
        basic_messages: true,
        polls: true,
        safe_chat: true,
        max_answers: 10,
        expires_at: 120,
    }
}
fn poll() -> PollRequest {
    PollRequest::new("-10042", "Choose", vec!["A".into(), "B".into()])
}
fn wire() -> Value {
    json!({
        "@type":"message", "@client_id":9, "@extra":"7",
        "id":101, "chat_id":-10042, "sender_id":{"@type":"messageSenderUser","user_id":77},
        "is_outgoing":true, "scheduling_state":null,
        "sending_state":{"@type":"messageSendingStatePending","sending_id":31},
        "content":{"@type":"messagePoll","poll":{"id":"-1"}}
    })
}
fn success() -> Value {
    json!({"@type":"updateMessageSendSucceeded","@client_id":9,"old_message_id":101,
        "message":{"@type":"message","id":202,"chat_id":-10042,
            "sender_id":{"@type":"messageSenderUser","user_id":77},"is_outgoing":true,
            "scheduling_state":null,"sending_state":null,
            "content":{"@type":"messagePoll","poll":{"id":"45"}}}})
}
#[test]
fn exact_plain_generated_poll_shape() {
    let f = facts();
    let permit = fixture_permit(&f, "fixture", -10042, 100).unwrap();
    let prepared = compile(permit, &f, &poll(), 31, 100).unwrap();
    let request = serde_json::to_value(prepared.into_request(&f, 100).unwrap()).unwrap();
    assert_eq!(request["@type"], "sendMessage");
    assert_eq!(request["chat_id"], -10042);
    for field in ["topic_id", "reply_to", "reply_markup"] {
        assert!(request[field].is_null());
    }
    assert_eq!(request["options"]["sending_id"], 31);
    assert_eq!(request["options"]["paid_message_star_count"], 0);
    assert_eq!(request["options"]["only_preview"], false);
    assert!(request["options"]["scheduling_state"].is_null());
    let content = &request["input_message_content"];
    assert_eq!(content["@type"], "inputMessagePoll");
    assert_eq!(
        content["question"],
        json!({"@type":"formattedText","text":"Choose","entities":[]})
    );
    assert_eq!(
        content["options"],
        json!([
            {"@type":"inputPollOption","text":{"@type":"formattedText","text":"A","entities":[]},"media":null},
            {"@type":"inputPollOption","text":{"@type":"formattedText","text":"B","entities":[]},"media":null}
        ])
    );
    assert_eq!(
        content["type"],
        json!({"@type":"inputPollTypeRegular","allow_adding_options":false})
    );
    assert_eq!(content["is_anonymous"], true);
    for field in [
        "allows_multiple_answers",
        "allows_revoting",
        "members_only",
        "shuffle_options",
        "hide_results_until_closes",
        "is_closed",
    ] {
        assert_eq!(content[field], false);
    }
    for field in ["open_period", "close_date"] {
        assert_eq!(content[field], 0);
    }
    assert!(content["description"].is_null() && content["media"].is_null());
    assert_eq!(content["country_codes"], json!([]));
}
#[test]
fn fixture_readiness_is_not_group_enrollment_and_owner_remains_blocked() {
    let f = facts();
    assert_eq!(owner_only_readiness(), NativePollReadiness::Blocked);
    for scope in [Scope::OrdinaryPrivate, Scope::Unsupported] {
        let mut denied = f;
        denied.scope = scope;
        assert!(fixture_permit(&denied, "fixture", -10042, 100).is_err());
    }
    for (alias, chat) in [("wrong", -10042), ("fixture", -10043), ("fixture", 42)] {
        assert!(fixture_permit(&f, alias, chat, 100).is_err());
    }
    let mut no_group = f;
    no_group.explicit_fixture_group = false;
    assert!(fixture_permit(&no_group, "fixture", -10042, 100).is_err());
    let mut bad = f;
    bad.ready = false;
    assert!(fixture_permit(&bad, "fixture", -10042, 100).is_err());
    bad = f;
    bad.schema_matches = false;
    assert!(fixture_permit(&bad, "fixture", -10042, 100).is_err());
    bad = f;
    bad.ordinary_member = false;
    assert!(fixture_permit(&bad, "fixture", -10042, 100).is_err());
    bad = f;
    bad.basic_messages = false;
    assert!(fixture_permit(&bad, "fixture", -10042, 100).is_err());
    bad = f;
    bad.polls = false;
    assert!(fixture_permit(&bad, "fixture", -10042, 100).is_err());
    bad = f;
    bad.safe_chat = false;
    assert!(fixture_permit(&bad, "fixture", -10042, 100).is_err());
    assert!(fixture_permit(&f, "fixture", -10042, 120).is_err());
}
#[test]
fn malformed_or_unsupported_poll_and_revocation_never_emit_request() {
    let f = facts();
    for p in [
        PollRequest::new("-10043", "Choose", vec!["A".into(), "B".into()]),
        PollRequest::new("-010042", "Choose", vec!["A".into(), "B".into()]),
        PollRequest::new("-10042", " ", vec!["A".into(), "B".into()]),
        PollRequest::new("-10042", "Q".repeat(256), vec!["A".into(), "B".into()]),
        PollRequest::new("-10042", "Choose", vec!["A".into()]),
        PollRequest::new("-10042", "Choose", vec!["A".into(), "A".into()]),
        PollRequest::new("-10042", "Choose", vec!["A".repeat(101), "B".into()]),
        PollRequest::new("-10042", "Choose", vec!["A".into(), "B".into(), "C".into()])
            .with_selectable_count(2),
        poll().with_vote_reply(PollVoteReply::InChat),
        poll().with_vote_reply(PollVoteReply::Direct),
    ] {
        let permit = fixture_permit(&f, "fixture", -10042, 100).unwrap();
        assert!(compile(permit, &f, &p, 31, 100).is_err());
    }
    let permit = fixture_permit(&f, "fixture", -10042, 100).unwrap();
    let mut revoked = f;
    revoked.revision += 1;
    assert!(compile(permit, &revoked, &poll(), 31, 100).is_err());
    let permit = fixture_permit(&f, "fixture", -10042, 100).unwrap();
    let prepared = compile(permit, &f, &poll(), 31, 100).unwrap();
    assert!(prepared.into_request(&revoked, 100).is_err());
    let permit = fixture_permit(&f, "fixture", -10042, 100).unwrap();
    let prepared = compile(permit, &f, &poll(), 31, 100).unwrap();
    assert!(prepared.into_request(&f, 120).is_err());
}
#[test]
fn fake_receipts_pending_ack_wrong_peer_and_failed_projection_are_not_success() {
    let f = facts();
    // This is an artificial transport receipt, minted by the fixture, not a
    // native Pending or a capability obtained by model-supplied recipient.
    let expected = FakeReceipt::fixture(&f, 9, 7, 31);
    let mut wrong = wire();
    wrong["@extra"] = json!("8");
    assert!(bind_local(expected, &wrong.to_string()).is_err());
    let expected = FakeReceipt::fixture(&f, 9, 7, 31);
    let mut wrong = wire();
    wrong["sending_state"]["sending_id"] = json!(32);
    assert!(bind_local(expected, &wrong.to_string()).is_err());
    for wrong in [
        json!({"@type":"updateMessageSendAcknowledged","@client_id":9,"chat_id":-10042,"message_id":101}),
        json!({"@type":"updateMessageSendFailed","@client_id":9,"old_message_id":101}),
        {
            let mut x = success();
            x["@client_id"] = json!(10);
            x
        },
        {
            let mut x = success();
            x["message"]["chat_id"] = json!(-10043);
            x
        },
        {
            let mut x = success();
            x["old_message_id"] = json!(102);
            x
        },
        {
            let mut x = success();
            x["message"]["content"]["@type"] = json!("messageText");
            x
        },
        {
            let mut x = success();
            x["message"]["sending_state"] =
                json!({"@type":"messageSendingStatePending","sending_id":31});
            x
        },
    ] {
        let local = bind_local(FakeReceipt::fixture(&f, 9, 7, 31), &wire().to_string()).unwrap();
        assert!(!local.delivered());
        assert!(local.finish(&f, 100, &wrong.to_string()).is_err());
    }
    let local = bind_local(FakeReceipt::fixture(&f, 9, 7, 31), &wire().to_string()).unwrap();
    assert!(!local.delivered());
    let mut revoked = f;
    revoked.auth_epoch += 1;
    assert!(local.finish(&revoked, 100, &success().to_string()).is_err());
    let local = bind_local(FakeReceipt::fixture(&f, 9, 7, 31), &wire().to_string()).unwrap();
    assert_eq!(local.finish(&f, 100, &success().to_string()).unwrap(), 202);
}

#[test]
fn explicit_native_duration_and_option_limit_denied_multi_select_exact() {
    let f = facts();
    let permit = fixture_permit(&f, "fixture", -10042, 100).unwrap();
    assert!(compile_with_native_duration(permit, &f, &poll(), 31, Some(60), 100).is_err());
    let mut limited = f;
    limited.max_answers = 2;
    let permit = fixture_permit(&limited, "fixture", -10042, 100).unwrap();
    assert!(
        compile(
            permit,
            &limited,
            &PollRequest::new("-10042", "Q", vec!["A".into(), "B".into(), "C".into()]),
            31,
            100
        )
        .is_err()
    );
    let permit = fixture_permit(&f, "fixture", -10042, 100).unwrap();
    let prepared = compile(permit, &f, &poll().with_selectable_count(2), 31, 100).unwrap();
    let value = serde_json::to_value(prepared.into_request(&f, 100).unwrap()).unwrap();
    assert_eq!(
        value["input_message_content"]["allows_multiple_answers"],
        true
    );
}
