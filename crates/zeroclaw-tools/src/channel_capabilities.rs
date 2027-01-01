//! Read-only, origin-scoped channel feature discovery.

use async_trait::async_trait;
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use zeroclaw_api::attribution::{ChannelKind, Role};
use zeroclaw_api::channel::{CapabilityImplementation, Channel, ConversationCapabilityReadiness};
use zeroclaw_api::ingress::{SourceClass, Transport, TurnOrigin};
use zeroclaw_api::tool::{TelegramPollOrigin, Tool, ToolExecutionContext, ToolOutput, ToolResult};
use zeroclaw_config::policy::{SecurityPolicy, ToolOperation};

use crate::poll::ChannelMapHandle;

/// The boundary of an operation, not evidence that its requirements are met.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum CapabilityScope {
    Conversation,
    Standalone,
    CurrentReply,
    CurrentTurn,
    Message,
    SopRoute,
    RuntimeManaged,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum DiscoveryReadiness {
    NotEvaluated,
    Available,
    Unsupported,
    Blocked,
    Unknown,
    Legacy,
}

#[derive(Serialize)]
struct CapabilityStatus {
    implementation: CapabilityImplementation,
    scope: CapabilityScope,
    readiness: DiscoveryReadiness,
}

impl CapabilityStatus {
    fn declared(implementation: CapabilityImplementation, scope: CapabilityScope) -> Self {
        Self {
            implementation,
            scope,
            readiness: DiscoveryReadiness::NotEvaluated,
        }
    }
}

pub struct ChannelCapabilitiesTool {
    security: Arc<SecurityPolicy>,
    channels: ChannelMapHandle,
}

impl ChannelCapabilitiesTool {
    pub fn new(security: Arc<SecurityPolicy>, channels: ChannelMapHandle) -> Self {
        Self { security, channels }
    }

    /// Resolve only the host-stamped route, never a guest name or caller target.
    fn current_plugin(&self) -> Option<(String, Arc<dyn Channel>)> {
        let ingress = zeroclaw_api::current_turn_ingress()?;
        if ingress.source_class != SourceClass::External
            || !matches!(ingress.origin, TurnOrigin::Channel | TurnOrigin::SubTurn)
        {
            return None;
        }
        let Transport::Channel { kind, alias } = ingress.transport else {
            return None;
        };
        if kind.is_empty() || alias.is_empty() {
            return None;
        }
        let channel = format!("{kind}.{alias}");
        let adapter = self.channels.read().get(&channel).cloned()?;
        (adapter.role() == Role::Channel(ChannelKind::Plugin)
            && adapter.name() == kind
            && adapter.alias() == alias)
            .then_some((channel, adapter))
    }
}

fn failure(key: &str) -> ToolResult {
    ToolResult {
        success: false,
        output: ToolOutput::default(),
        error: Some(crate::i18n::get_required_tool_string(key)),
    }
}

#[async_trait]
impl Tool for ChannelCapabilitiesTool {
    fn name(&self) -> &str {
        "channel_capabilities"
    }

    fn description(&self) -> &str {
        static DESCRIPTION: OnceLock<String> = OnceLock::new();
        DESCRIPTION
            .get_or_init(|| {
                crate::i18n::get_required_tool_string("tool-channel-capabilities-description")
            })
            .as_str()
    }

    fn parameters_schema(&self) -> Value {
        json!({"type":"object","properties":{},"additionalProperties":false})
    }

    async fn execute(&self, args: Value) -> anyhow::Result<ToolResult> {
        if !args.as_object().is_some_and(|object| object.is_empty()) {
            return Ok(failure("tool-channel-capabilities-invalid-arguments"));
        }
        let Some(context) = ToolExecutionContext::current() else {
            return Ok(failure("tool-channel-capabilities-unavailable"));
        };
        let plugin = self.current_plugin();
        let (channel, adapter, recipient) = if let Some((channel, adapter)) = plugin {
            (channel, adapter, None)
        } else {
            let Some(
                origin @ TelegramPollOrigin::Exact {
                    kind,
                    channel,
                    recipient,
                },
            ) = context.telegram_poll_origin()
            else {
                return Ok(failure("tool-channel-capabilities-unavailable"));
            };
            if !matches!(kind.as_str(), "telegram" | "telegram_account")
                || recipient.is_empty()
                || recipient.trim() != recipient
            {
                return Ok(failure("tool-channel-capabilities-unavailable"));
            }
            let adapter = self.channels.read().get(channel).cloned();
            let Some(adapter) = adapter.filter(|adapter| {
                adapter.role() != Role::Channel(ChannelKind::Plugin)
                    && adapter.name() == kind.as_str()
                    && origin.matches_instance(kind, adapter.alias())
            }) else {
                return Ok(failure("tool-channel-capabilities-unavailable"));
            };
            (channel.clone(), adapter, Some(recipient.as_str()))
        };
        if self
            .security
            .enforce_tool_operation(ToolOperation::Read, self.name())
            .is_err()
        {
            return Ok(failure("tool-channel-capabilities-denied"));
        }
        let Some(declaration) = adapter.capability_declaration() else {
            return Ok(failure("tool-channel-capabilities-unavailable"));
        };

        let cancel = context.cancellation_token().cloned().unwrap_or_default();
        let readiness = if let Some(recipient) = recipient {
            let readiness = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Ok(failure("tool-channel-capabilities-unavailable")),
                result = tokio::time::timeout(Duration::from_secs(5), adapter.native_poll_readiness(recipient)) =>
                    result.unwrap_or(Some(ConversationCapabilityReadiness::Unknown)),
            };
            match readiness {
                Some(ConversationCapabilityReadiness::Available) => DiscoveryReadiness::Available,
                Some(ConversationCapabilityReadiness::Unsupported) => {
                    DiscoveryReadiness::Unsupported
                }
                Some(ConversationCapabilityReadiness::Blocked) => DiscoveryReadiness::Blocked,
                Some(ConversationCapabilityReadiness::Unknown) => DiscoveryReadiness::Unknown,
                None => DiscoveryReadiness::Legacy,
            }
        } else {
            if cancel.is_cancelled() {
                return Ok(failure("tool-channel-capabilities-unavailable"));
            }
            DiscoveryReadiness::NotEvaluated
        };
        use CapabilityScope::*;
        let declared = CapabilityStatus::declared;
        Ok(ToolResult {
            success: true,
            output: ToolOutput::json(json!({
                "channel": channel,
                "point_in_time": true,
                "grants_access": false,
                "native_poll": CapabilityStatus {
                    implementation: declaration.native_poll,
                    scope: Conversation,
                    readiness,
                },
                "outbound_text": declared(declaration.outbound_text, Standalone),
                "final_text_reply": declared(declaration.final_text_reply, CurrentReply),
                "free_form_ask": declared(declaration.free_form_ask, Conversation),
                "draft_updates": declared(declaration.draft_updates, RuntimeManaged),
                "explicit_reaction_add": declared(declaration.explicit_reaction_add, Message),
                "reaction_remove": declared(declaration.reaction_remove, Message),
                "outbound_attachments": declared(declaration.outbound_attachments, Standalone),
                "final_reply_attachment": declared(declaration.final_reply_attachment, CurrentReply),
                "final_reply_sticker": declared(declaration.final_reply_sticker, CurrentReply),
                "bound_text_question": declared(declaration.bound_text_question, CurrentTurn),
                "turn_approval": declared(declaration.turn_approval, CurrentTurn),
                "sop_approval": declared(declaration.sop_approval, SopRoute),
                "typing_indicator": declared(declaration.typing_indicator, RuntimeManaged),
                "automatic_ack": declared(declaration.automatic_ack, RuntimeManaged),
            })),
            error: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::RwLock;
    use std::collections::HashMap;
    use zeroclaw_api::attribution::{Attributable, ChannelKind, Role};
    use zeroclaw_api::channel::{
        Channel, ChannelCapabilityDeclaration, ChannelMessage, SendMessage,
    };
    use zeroclaw_api::ingress::{IngressContext, SourceClass, Transport, TrustClass};

    /// The tool registry boundary, independently of component ABI loading
    /// (covered by the plugin-host channel fixture).
    struct DeclaredAdapter {
        alias: &'static str,
        reaction_add: CapabilityImplementation,
    }

    impl Attributable for DeclaredAdapter {
        fn role(&self) -> Role {
            Role::Channel(ChannelKind::Plugin)
        }
        fn alias(&self) -> &str {
            self.alias
        }
    }

    #[async_trait]
    impl Channel for DeclaredAdapter {
        fn name(&self) -> &str {
            "plugin"
        }
        async fn send(&self, _: &SendMessage) -> anyhow::Result<()> {
            panic!("discovery must not send")
        }
        async fn listen(&self, _: tokio::sync::mpsc::Sender<ChannelMessage>) -> anyhow::Result<()> {
            panic!("discovery must not start a listener")
        }
        fn capability_declaration(&self) -> Option<ChannelCapabilityDeclaration> {
            Some(ChannelCapabilityDeclaration {
                native_poll: CapabilityImplementation::Unsupported,
                explicit_reaction_add: self.reaction_add,
                ..ChannelCapabilityDeclaration::default()
            })
        }
        async fn native_poll_readiness(&self, _: &str) -> Option<ConversationCapabilityReadiness> {
            panic!("plugin discovery must not probe the recipient")
        }
    }

    fn plugin(alias: &'static str, reaction_add: CapabilityImplementation) -> Arc<dyn Channel> {
        Arc::new(DeclaredAdapter {
            alias,
            reaction_add,
        })
    }

    fn ingress(alias: &str) -> IngressContext {
        let mut ingress = IngressContext::channel();
        ingress.source_class = SourceClass::External;
        ingress.trust = TrustClass::Untrusted;
        ingress.transport = Transport::Channel {
            kind: "plugin".to_owned(),
            alias: alias.to_owned(),
        };
        ingress
    }

    async fn discover(
        tool: &ChannelCapabilitiesTool,
        ingress: Option<IngressContext>,
        context: &ToolExecutionContext,
        args: Value,
    ) -> ToolResult {
        zeroclaw_api::TOOL_LOOP_INGRESS
            .scope(ingress, tool.execute_with_context(args, context))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn plugin_discovery_reports_only_current_exact_instance_without_poll_probe() {
        use CapabilityImplementation::{Implemented, Unsupported};

        let channels: ChannelMapHandle = Arc::new(RwLock::new(HashMap::from([
            ("plugin.first".to_owned(), plugin("first", Implemented)),
            ("plugin.second".to_owned(), plugin("second", Unsupported)),
        ])));
        let tool = ChannelCapabilitiesTool::new(Arc::new(SecurityPolicy::default()), channels);
        let context = ToolExecutionContext::default();
        for (alias, reaction_add) in [("first", "implemented"), ("second", "unsupported")] {
            let origin = ingress(alias);
            for envelope in [origin.clone(), IngressContext::derived_from(&origin)] {
                let report = discover(&tool, Some(envelope), &context, json!({})).await;
                assert!(report.success, "plugin.{alias}: {:?}", report.error);
                let data = report.output.data().unwrap();
                assert_eq!(data["channel"], format!("plugin.{alias}"));
                assert_eq!(data["point_in_time"], true);
                assert_eq!(data["grants_access"], false);
                assert_eq!(data["native_poll"]["implementation"], "unsupported");
                assert_eq!(data["native_poll"]["readiness"], "not_evaluated");
                assert_eq!(
                    data["explicit_reaction_add"]["implementation"],
                    reaction_add
                );
                assert_eq!(data["explicit_reaction_add"]["readiness"], "not_evaluated");
            }
        }
    }

    #[tokio::test]
    async fn plugin_discovery_refuses_unbound_or_retired_routes() {
        // A singleton's registry also contains a bare kind fallback.
        // After a reload the former alias must not resolve to this instance.
        let current = plugin("second", CapabilityImplementation::Unsupported);
        let channels: ChannelMapHandle = Arc::new(RwLock::new(HashMap::from([
            ("plugin.second".to_owned(), current.clone()),
            ("plugin".to_owned(), current),
        ])));
        let tool = ChannelCapabilitiesTool::new(Arc::new(SecurityPolicy::default()), channels);
        let context = ToolExecutionContext::default();
        let mut internal = ingress("second");
        internal.source_class = SourceClass::Internal;
        for envelope in [
            None,
            Some(IngressContext::sub_turn()),
            Some(internal),
            Some(ingress("")),
            Some(ingress("missing")),
            Some(ingress("first")),
        ] {
            assert!(!discover(&tool, envelope, &context, json!({})).await.success);
        }
        assert!(
            !discover(
                &tool,
                Some(ingress("second")),
                &context,
                json!({"channel":"plugin.first","recipient":"other"}),
            )
            .await
            .success
        );
    }
}
