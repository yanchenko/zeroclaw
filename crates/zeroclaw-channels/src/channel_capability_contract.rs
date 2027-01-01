//! Shared expectations for the actual Bot and Account discovery tool drivers.
use serde_json::Value;

pub(crate) fn assert_discovery_report(report: &Value, account: bool, poll_readiness: &str) {
    // Operation, scope, Bot implementation, Account implementation.
    for (operation, scope, bot, native) in [
        ("native_poll", "conversation", "implemented", "unsupported"),
        ("outbound_text", "standalone", "implemented", "unsupported"),
        (
            "final_text_reply",
            "current_reply",
            "implemented",
            "implemented",
        ),
        ("free_form_ask", "conversation", "unknown", "unsupported"),
        (
            "draft_updates",
            "runtime_managed",
            "implemented",
            "unsupported",
        ),
        (
            "explicit_reaction_add",
            "message",
            "unsupported",
            "implemented",
        ),
        ("reaction_remove", "message", "unsupported", "unsupported"),
        (
            "outbound_attachments",
            "standalone",
            "unsupported",
            "unsupported",
        ),
        (
            "final_reply_attachment",
            "current_reply",
            "unsupported",
            "implemented",
        ),
        (
            "final_reply_sticker",
            "current_reply",
            "unsupported",
            "unsupported",
        ),
        (
            "bound_text_question",
            "current_turn",
            "unsupported",
            "unsupported",
        ),
        (
            "turn_approval",
            "current_turn",
            "implemented",
            "unsupported",
        ),
        ("sop_approval", "sop_route", "implemented", "unsupported"),
        (
            "typing_indicator",
            "runtime_managed",
            "implemented",
            "implemented",
        ),
        (
            "automatic_ack",
            "runtime_managed",
            "implemented",
            "unsupported",
        ),
    ] {
        let status = &report[operation];
        assert_eq!(
            status["implementation"],
            if account { native } else { bot },
            "{operation}"
        );
        assert_eq!(status["scope"], scope, "{operation}");
        assert_eq!(
            status["readiness"],
            if operation == "native_poll" {
                poll_readiness
            } else {
                "not_evaluated"
            },
            "{operation}",
        );
    }
}
