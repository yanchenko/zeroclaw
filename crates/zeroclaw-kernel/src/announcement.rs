//! Shared announcement delivery for scheduled jobs, the daemon and peer messages.
//! The application supplies the channel implementation at startup.

use anyhow::Result;
use zeroclaw_api::channel::PeerAddressing;
use zeroclaw_config::schema::Config;

/// Delivery function type — takes owned values so the returned future is 'static.
/// The fourth `Option<String>` is the optional thread/conversation id propagated
/// to channels whose outbound `thread_id` is distinct from the recipient (webhook).
/// The fifth is the message's link-preview choice, which only Slack reads.
/// The seventh argument says how the recipient relates to an external peer, so
/// the delivering channel's peer-route declaration can be checked before
/// sending (see `PeerAddressing`); announcements pass `PeerAddressing::Direct`.
/// The final argument carries the owning agent for a scoped announcement.
pub type DeliveryFn = Box<
    dyn Fn(
            Config,
            String,
            String,
            Option<String>,
            zeroclaw_api::channel::LinkUnfurl,
            String,
            PeerAddressing,
            Option<String>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send>>
        + Send
        + Sync,
>;

/// Global delivery function, injected by the binary crate at startup.
static DELIVERY_FN: std::sync::OnceLock<DeliveryFn> = std::sync::OnceLock::new();

/// Register the process-wide delivery handler at startup. The first registration wins.
pub fn register_delivery_fn(f: DeliveryFn) {
    let _ = DELIVERY_FN.set(f);
}

/// Forward the channel, recipient, optional thread and payload to the registered handler.
/// Without a handler, preserve the existing warning and successful no-op.
pub async fn deliver_announcement(
    config: &Config,
    channel: &str,
    target: &str,
    thread_id: Option<&str>,
    unfurl: zeroclaw_api::channel::LinkUnfurl,
    output: &str,
) -> Result<()> {
    deliver_announcement_addressed(
        config,
        channel,
        target,
        thread_id,
        unfurl,
        output,
        PeerAddressing::Direct,
    )
    .await
}

/// [`deliver_announcement`] for a recipient that is, or stands in for, an
/// external peer. The delivering channel checks `addressing` against its own
/// peer-route declaration and refuses with a downcastable
/// `zeroclaw_api::channel::PeerRouteError` before sending anything.
pub async fn deliver_announcement_addressed(
    config: &Config,
    channel: &str,
    target: &str,
    thread_id: Option<&str>,
    unfurl: zeroclaw_api::channel::LinkUnfurl,
    output: &str,
    addressing: PeerAddressing,
) -> Result<()> {
    deliver_announcement_addressed_for_agent(
        config, channel, target, thread_id, unfurl, output, addressing, None,
    )
    .await
}

/// Deliver an announcement with the trusted owning agent resolved by its caller.
#[allow(clippy::too_many_arguments)]
pub async fn deliver_announcement_addressed_for_agent(
    config: &Config,
    channel: &str,
    target: &str,
    thread_id: Option<&str>,
    unfurl: zeroclaw_api::channel::LinkUnfurl,
    output: &str,
    addressing: PeerAddressing,
    agent_alias: Option<&str>,
) -> Result<()> {
    if let Some(f) = DELIVERY_FN.get() {
        f(
            config.clone(),
            channel.to_string(),
            target.to_string(),
            thread_id.map(str::to_string),
            unfurl,
            output.to_string(),
            addressing,
            agent_alias.map(str::to_string),
        )
        .await
    } else {
        anyhow::ensure!(
            !zeroclaw_config::cron_delivery::is_private_account_delivery_namespace(channel.trim()),
            "Telegram Account delivery handler is unavailable"
        );
        ::zeroclaw_log::record!(
            WARN,
            ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
                .with_attrs(::serde_json::json!({"channel": channel, "target": target})),
            "Cron delivery skipped: no delivery handler registered \
             (register_delivery_fn was not called by the binary)"
        );
        Ok(())
    }
}
