//! Read-only, origin-scoped channel feature discovery.

use async_trait::async_trait;
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use zeroclaw_api::channel::ConversationCapabilityReadiness;
use zeroclaw_api::tool::{TelegramPollOrigin, Tool, ToolExecutionContext, ToolOutput, ToolResult};
use zeroclaw_config::policy::{SecurityPolicy, ToolOperation};

use crate::poll::ChannelMapHandle;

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
            Some(ConversationCapabilityReadiness::Available) => "available",
            Some(ConversationCapabilityReadiness::Unsupported) => "unsupported",
            Some(ConversationCapabilityReadiness::Blocked) => "blocked",
            Some(ConversationCapabilityReadiness::Unknown) => "unknown",
            None => "legacy",
        };
        Ok(ToolResult {
            success: true,
            output: ToolOutput::json(json!({
                "channel": channel,
                "native_poll": {
                    "implementation": declaration.native_poll,
                    "readiness": readiness,
                },
                "outbound_text": {"implementation": declaration.outbound_text},
                "final_text_reply": {"implementation": declaration.final_text_reply},
                "free_form_ask": {"implementation": declaration.free_form_ask},
            })),
            error: None,
        })
    }
}
