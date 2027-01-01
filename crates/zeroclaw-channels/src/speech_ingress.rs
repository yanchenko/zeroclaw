//! Pure ingress-envelope checks shared by the owned speech receipt and
//! dispatcher. The dispatcher also compiles without a speech backend.
use zeroclaw_api::channel::{ChannelConversationScope, ChannelMessage};

/// The admitted receipt identifies the exact message, not its mutable body.
pub(crate) fn same_receipt_identity(original: &ChannelMessage, message: &ChannelMessage) -> bool {
    original.id == message.id
        && original.sender == message.sender
        && original.channel == message.channel
        && original.channel_alias == message.channel_alias
        && original.reply_target == message.reply_target
        && original.timestamp == message.timestamp
}

/// An owned speech delegation is a plain, sender-scoped task. Platform
/// controls and attachment/context metadata are not part of this envelope.
pub(crate) fn is_plain_sender_scoped(message: &ChannelMessage) -> bool {
    message.explicitly_addressed
        && !message.passive_context
        && message.conversation_scope == ChannelConversationScope::Sender
        && message.platform_sender_id.is_none()
        && message.thread_ts.is_none()
        && message.interruption_scope_id.is_none()
        && message.attachments.is_empty()
        && message.subject.is_none()
        && message.internal_sop_event.is_none()
        && message.references.is_empty()
        && message.merged_message_ids.is_empty()
        && !message.voice_origin
}
