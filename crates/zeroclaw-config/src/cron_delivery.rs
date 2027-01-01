//! Schema vocabulary for channel delivery selected by cron tools.

/// Channel names exposed by the cron tool schemas. Actual runtime delivery is
/// provided by the registered channel delivery handler, not this static enum.
pub const CRON_DELIVERY_SCHEMA_CHANNELS: &[&str] = &[
    "telegram",
    "discord",
    "slack",
    "mattermost",
    "msteams",
    "zulip",
    "matrix",
    "xmpp",
    "qq",
    "whatsapp",
    "webhook",
    "lark",
    "feishu",
    "dingtalk",
    "wechat",
    "signal",
    "email",
    "nostr",
];

/// JSON Schema `pattern` for a cron delivery channel.
///
/// Accepts either a bare channel type (`telegram`) or a configured instance's
/// composite key (`telegram.work`). The tool descriptions recommend the
/// composite form, and a bare-type enum would reject exactly what they
/// recommend — `cron_update` in particular has no other unambiguous way to
/// select one instance in a multi-instance setup.
///
/// Built from `CRON_DELIVERY_SCHEMA_CHANNELS` so ordinary supported types stay
/// declared once. A Telegram Account always needs an exact text-instance key;
/// there is no bare type or native-voice delivery route.
pub fn cron_delivery_channel_pattern() -> String {
    format!(
        "^(({})(\\.[A-Za-z0-9_-]+)?|telegram_account\\.[A-Za-z0-9_-]{{1,64}})$",
        CRON_DELIVERY_SCHEMA_CHANNELS.join("|")
    )
}

/// Reserve the private account namespaces even if a caller uses a malformed or
/// differently cased qualifier. Neither may fall through to a generic route.
pub fn is_private_account_delivery_namespace(channel: &str) -> bool {
    matches!(
        channel
            .split(['.', ':'])
            .next()
            .unwrap_or(channel)
            .to_ascii_lowercase()
            .as_str(),
        "telegram_account" | "telegram_account_voice"
    )
}

/// Extract an exact Telegram Account text alias, never a bare or voice route.
pub fn telegram_account_delivery_alias(channel: &str) -> Option<&str> {
    let alias = channel.strip_prefix("telegram_account.")?;
    (!alias.is_empty()
        && alias.len() <= 64
        && alias
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
    .then_some(alias)
}
