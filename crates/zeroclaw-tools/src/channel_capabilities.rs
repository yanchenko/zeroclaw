//! Read-only, origin-scoped channel feature discovery.

use async_trait::async_trait;
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use zeroclaw_api::channel::{CapabilityImplementation, ConversationCapabilityReadiness};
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
        if self
            .security
            .enforce_tool_operation(ToolOperation::Read, self.name())
            .is_err()
        {
            return Ok(failure("tool-channel-capabilities-denied"));
        }
        let adapter = self.channels.read().get(channel).cloned();
        let Some(adapter) = adapter.filter(|adapter| {
            adapter.name() == kind.as_str() && origin.matches_instance(kind, adapter.alias())
        }) else {
            return Ok(failure("tool-channel-capabilities-unavailable"));
        };
        let Some(declaration) = adapter.capability_declaration() else {
            return Ok(failure("tool-channel-capabilities-unavailable"));
        };

        let cancel = context.cancellation_token().cloned().unwrap_or_default();
        let readiness = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(failure("tool-channel-capabilities-unavailable")),
            result = tokio::time::timeout(Duration::from_secs(5), adapter.native_poll_readiness(recipient)) =>
                result.unwrap_or(Some(ConversationCapabilityReadiness::Unknown)),
        };
        let readiness = match readiness {
            Some(ConversationCapabilityReadiness::Available) => DiscoveryReadiness::Available,
            Some(ConversationCapabilityReadiness::Unsupported) => DiscoveryReadiness::Unsupported,
            Some(ConversationCapabilityReadiness::Blocked) => DiscoveryReadiness::Blocked,
            Some(ConversationCapabilityReadiness::Unknown) => DiscoveryReadiness::Unknown,
            None => DiscoveryReadiness::Legacy,
        };
        use CapabilityScope::*;
        let declared = CapabilityStatus::declared;
        Ok(ToolResult {
            success: true,
            output: ToolOutput::json(json!({
                "channel": channel,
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
