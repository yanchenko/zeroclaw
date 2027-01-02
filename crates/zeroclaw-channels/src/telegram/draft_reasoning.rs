//! Rendering and editing the reasoning slot of an existing Telegram draft.

use super::{
    BodyWithoutToken, LOG_TARGET, SendWithoutUrl, TELEGRAM_MAX_MESSAGE_LENGTH,
    TelegramChannel,
};
use zeroclaw_api::channel::Channel;
use zeroclaw_config::schema::StreamMode;

/// Character cap for the reasoning shown in a partial draft. Bounds the
/// blockquote so the in-progress answer always keeps room in the message.
pub(super) const TELEGRAM_REASONING_DRAFT_MAX_CHARS: usize = 600;

impl TelegramChannel {
    /// Truncate an HTML-escaped fragment to `budget` bytes without splitting a
    /// UTF-8 character or leaving a half-written `&entity;` behind for the Bot
    /// API HTML parser to reject.
    pub(super) fn truncate_escaped_html(escaped: &str, budget: usize) -> String {
        if escaped.len() <= budget {
            return escaped.to_string();
        }
        let mut end = 0;
        for (idx, ch) in escaped.char_indices() {
            let next = idx + ch.len_utf8();
            if next > budget {
                break;
            }
            end = next;
        }
        let mut out = escaped.split_at(end).0.to_string();
        if let Some((prefix, tail)) = out.rsplit_once('&')
            && !tail.contains(';')
        {
            out.truncate(prefix.len());
        }
        out
    }

    /// Render the mid-stream reasoning blockquote above the in-progress answer
    /// for a partial draft edit.
    ///
    /// Reasoning is draft-only chrome: `finalize_draft` rewrites the whole
    /// message with the final answer, so it never survives into the delivered
    /// reply. The answer is HTML-escaped rather than Markdown-converted, which
    /// keeps the draft's literal-Markdown look identical to `update_draft`'s
    /// plain-text edits. The reasoning is capped first, on the raw text, so
    /// escaping can never split an entity and the closing tag always survives
    /// the caller's whole-message truncation.
    pub(super) fn reasoning_draft_html(reasoning: &str, answer: &str) -> String {
        const OPEN: &str = "<blockquote expandable>";
        const CLOSE: &str = "</blockquote>";
        let reasoning = Self::escape_html(&crate::util::truncate_with_ellipsis(
            reasoning.trim_end(),
            TELEGRAM_REASONING_DRAFT_MAX_CHARS,
        ));
        let answer = Self::escape_html(answer);
        format!("{OPEN}{reasoning}{CLOSE}\n\n{answer}")
    }

    /// Render the draft's reasoning slot under the mode resolved for this edit.
    ///
    /// `full` keeps the raw reasoning blockquote. `status` publishes only the
    /// liveness thinking line: the runtime's own tick when the turn already runs
    /// in status mode, otherwise the canonical first-round line. The latter
    /// matters for a live switch from `full` to `status` mid-turn — the runtime
    /// keeps emitting raw reasoning deltas for the rest of the turn, so the
    /// renderer is the boundary that must stop disclosing it.
    pub(super) fn reasoning_draft_html_for_mode(
        mode: zeroclaw_config::schema::StreamReasoningMode,
        reasoning: &str,
        answer: &str,
    ) -> String {
        use zeroclaw_config::schema::StreamReasoningMode;
        match mode {
            StreamReasoningMode::Full => Self::reasoning_draft_html(reasoning, answer),
            StreamReasoningMode::Status => {
                let line = Self::reasoning_status_line(reasoning);
                format!(
                    "{}\n\n{}",
                    Self::escape_html(&line),
                    Self::escape_html(answer)
                )
            }
            StreamReasoningMode::Off => Self::escape_html(answer),
        }
    }

    /// Liveness-only line for `stream_reasoning = "status"`.
    fn reasoning_status_line(reasoning: &str) -> String {
        // The tick carries its trailing newline; the predicate requires it.
        if zeroclaw_runtime::agent::loop_::is_thinking_status_text(reasoning) {
            reasoning.trim_end().to_string()
        } else {
            zeroclaw_runtime::agent::loop_::thinking_status_text(0)
                .trim_end()
                .to_string()
        }
    }

    /// Canonical source: `[channels.telegram.<alias>].stream_reasoning`.
    ///
    /// Resolved live at use time rather than snapshotted into the handle, so a
    /// published config change reaches the draft without a channel rebuild
    /// (see AGENTS.md "Single Source Of Truth").
    pub(super) fn resolve_stream_reasoning(&self) -> zeroclaw_config::schema::StreamReasoningMode {
        self.persist
            .as_ref()
            .and_then(|config| {
                config
                    .live_handle()
                    .read()
                    .channels
                    .telegram
                    .get(&self.alias)
                    .map(|tg| tg.stream_reasoning)
            })
            .unwrap_or(zeroclaw_config::schema::StreamReasoningMode::Off)
    }

    /// Edit the partial draft with the in-progress answer plus the model's
    /// reasoning as a collapsed HTML blockquote above it.
    ///
    /// A rejected HTML payload falls back to the plain-text edit so a draft is
    /// never stranded. Both paths share the draft's per-chat edit pacing.
    pub(super) async fn update_draft_with_reasoning_impl(
        &self,
        recipient: &str,
        message_id: &str,
        answer: &str,
        reasoning: &str,
    ) -> anyhow::Result<()> {
        let mode = self.resolve_stream_reasoning();
        if self.stream_mode != StreamMode::Partial
            || mode == zeroclaw_config::schema::StreamReasoningMode::Off
            || reasoning.trim().is_empty()
        {
            return self.update_draft(recipient, message_id, answer).await;
        }

        let (chat_id, _) = Self::parse_reply_target(recipient);

        // Same per-chat pacing as `update_draft`: the reasoning edit spends the
        // draft's edit budget rather than bypassing it.
        {
            let last_edits = self.last_draft_edit.lock();
            if let Some(last_time) = last_edits.get(&chat_id) {
                let elapsed = u64::try_from(last_time.elapsed().as_millis()).unwrap_or(u64::MAX);
                if elapsed < self.draft_update_interval_ms {
                    return Ok(());
                }
            }
        }

        let message_id_parsed = match message_id.parse::<i64>() {
            Ok(id) => id,
            Err(_) => return Ok(()),
        };

        let html = Self::truncate_escaped_html(
            &Self::reasoning_draft_html_for_mode(mode, reasoning, answer),
            TELEGRAM_MAX_MESSAGE_LENGTH,
        );
        let body = serde_json::json!({
            "chat_id": chat_id,
            "message_id": message_id_parsed,
            "text": html,
            "parse_mode": "HTML",
        });

        let resp = self
            .http_client()
            .post(self.api_url("editMessageText"))
            .json(&body)
            .send_without_url()
            .await?;

        if resp.status().is_success() {
            self.last_draft_edit
                .lock()
                .insert(chat_id.clone(), std::time::Instant::now());
            return Ok(());
        }

        let status = resp.status();
        let err = resp
            .text_without_token(&self.bot_token)
            .await
            .unwrap_or_default();
        ::zeroclaw_log::record!(
            DEBUG,
            ::zeroclaw_log::Event::new(LOG_TARGET, ::zeroclaw_log::Action::Note)
                .with_attrs(::serde_json::json!({"error": err, "status": status.to_string()})),
            "editMessageText (reasoning draft) failed; falling back to plain text"
        );
        self.update_draft(recipient, message_id, answer).await
    }
}
