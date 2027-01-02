use super::{
    MediaGroupBatch, MediaGroupKey, MediaGroupScope, PendingMediaGroup,
    TELEGRAM_IDLE_POLL_TIMEOUT_SECS, TELEGRAM_MEDIA_GROUP_SETTLE_DELAY,
    TELEGRAM_PENDING_MEDIA_GROUP_POLL_TIMEOUT_SECS, TelegramChannel, UnsupportedMember,
};
use std::time::Instant;

impl TelegramChannel {
    pub(super) fn extract_media_group_key(update: &serde_json::Value) -> Option<MediaGroupKey> {
        let message = update.get("message")?;
        let chat_id = message
            .get("chat")
            .and_then(|chat| chat.get("id"))
            .and_then(serde_json::Value::as_i64)?;
        let media_group_id = message
            .get("media_group_id")
            .and_then(serde_json::Value::as_str)?
            .to_string();
        Some((chat_id, media_group_id))
    }

    fn is_supported_media_group_update(update: &serde_json::Value) -> bool {
        update
            .get("message")
            .and_then(Self::parse_attachment_metadata)
            .is_some()
    }

    fn is_context_only_media_group_update(update: &serde_json::Value) -> bool {
        update
            .get("message")
            .and_then(|message| message.get("video"))
            .is_some()
    }

    pub(super) fn should_defer_media_group_update(
        pending: &std::collections::HashMap<MediaGroupKey, PendingMediaGroup>,
        update: &serde_json::Value,
    ) -> bool {
        let Some(key) = Self::extract_media_group_key(update) else {
            return false;
        };
        Self::is_supported_media_group_update(update) || pending.contains_key(&key)
    }

    fn is_duplicate_media_group_member(
        existing: &serde_json::Value,
        candidate: &serde_json::Value,
    ) -> bool {
        let same_update_id = Self::update_id(existing)
            .zip(Self::update_id(candidate))
            .is_some_and(|(existing, candidate)| existing == candidate);
        let same_message_id = Self::update_message_id(existing)
            .zip(Self::update_message_id(candidate))
            .is_some_and(|(existing, candidate)| existing == candidate);
        same_update_id || same_message_id
    }

    /// Record the caption and security scope of an album member that will
    /// never be downloaded. Deduplicated by `message_id` so a member repeated
    /// across polls cannot duplicate its context in the aggregate.
    fn retain_unsupported_member(
        group: &mut PendingMediaGroup,
        update: &serde_json::Value,
    ) -> bool {
        let Some(update_id) = Self::update_id(update) else {
            return false;
        };
        let Some(message_id) = Self::update_message_id(update) else {
            return false;
        };
        if group
            .unsupported
            .iter()
            .any(|member| member.message_id == message_id)
        {
            return false;
        }
        // A member already retained as materializable must never be
        // double-counted as text-only.
        if group
            .updates
            .iter()
            .any(|existing| Self::is_duplicate_media_group_member(existing, update))
        {
            return false;
        }
        let caption = update
            .get("message")
            .and_then(|message| message.get("caption"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        let scope = update
            .get("message")
            .map(Self::media_group_scope)
            .unwrap_or_default();
        group.unsupported.push(UnsupportedMember {
            update_id,
            message_id,
            caption,
            scope,
        });
        true
    }

    pub(super) fn buffer_media_group_update(
        pending: &mut std::collections::HashMap<MediaGroupKey, PendingMediaGroup>,
        update: &serde_json::Value,
        now: Instant,
        poll_generation: u64,
    ) -> bool {
        let Some(key) = Self::extract_media_group_key(update) else {
            return false;
        };

        // Videos are context-only members of photo/video albums: retain them
        // even when one arrives before the first materializable sibling. The
        // existing listener-local map remains the single owner of transient
        // album state. Grouped audio keeps its independent parser behavior.
        if !Self::is_supported_media_group_update(update) {
            if !Self::is_context_only_media_group_update(update) {
                return true;
            }

            let group = pending.entry(key).or_insert_with(|| PendingMediaGroup {
                updates: Vec::new(),
                unsupported: Vec::new(),
                last_seen: now,
                last_seen_poll_generation: poll_generation,
                saturated_page_blocked: false,
            });
            if Self::retain_unsupported_member(group, update) {
                group.last_seen = now;
                group.last_seen_poll_generation = poll_generation;
            }
            return true;
        }

        let group = pending.entry(key).or_insert_with(|| PendingMediaGroup {
            updates: Vec::new(),
            unsupported: Vec::new(),
            last_seen: now,
            last_seen_poll_generation: poll_generation,
            saturated_page_blocked: false,
        });
        if group
            .updates
            .iter()
            .any(|existing| Self::is_duplicate_media_group_member(existing, update))
        {
            return true;
        }

        group.updates.push(update.clone());
        group.last_seen = now;
        group.last_seen_poll_generation = poll_generation;
        true
    }

    pub(super) fn take_settled_media_groups(
        pending: &mut std::collections::HashMap<MediaGroupKey, PendingMediaGroup>,
        now: Instant,
        completed_poll_generation: u64,
    ) -> Vec<MediaGroupBatch> {
        Self::take_media_groups_matching(pending, |_, group| {
            !group.saturated_page_blocked
                && now.saturating_duration_since(group.last_seen)
                    >= TELEGRAM_MEDIA_GROUP_SETTLE_DELAY
                && group.last_seen_poll_generation < completed_poll_generation
        })
    }

    pub(super) fn take_prior_media_groups_for_update(
        pending: &mut std::collections::HashMap<MediaGroupKey, PendingMediaGroup>,
        update: &serde_json::Value,
        now: Instant,
        completed_poll_generation: u64,
    ) -> Vec<MediaGroupBatch> {
        let Some(message) = update.get("message") else {
            return Vec::new();
        };
        let Some(chat_id) = message
            .get("chat")
            .and_then(|chat| chat.get("id"))
            .and_then(serde_json::Value::as_i64)
        else {
            return Vec::new();
        };
        let Some(message_id) = message
            .get("message_id")
            .and_then(serde_json::Value::as_i64)
        else {
            return Vec::new();
        };
        let Some(update_id) = Self::update_id(update) else {
            return Vec::new();
        };

        Self::take_media_groups_matching(pending, |key, group| {
            !group.saturated_page_blocked
                && key.0 == chat_id
                && !group.updates.is_empty()
                && now.saturating_duration_since(group.last_seen)
                    >= TELEGRAM_MEDIA_GROUP_SETTLE_DELAY
                && group.last_seen_poll_generation < completed_poll_generation
                && group.updates.iter().all(|member| {
                    Self::update_id(member).is_some_and(|id| id < update_id)
                        && Self::update_message_id(member).is_some_and(|id| id < message_id)
                })
                // Retained text-only members carry their own ordering identity,
                // so a later unsupported sibling must hold the group pending
                // just like a later materializable one.
                && group
                    .unsupported
                    .iter()
                    .all(|member| member.update_id < update_id && member.message_id < message_id)
        })
    }

    pub(super) fn take_media_groups_matching(
        pending: &mut std::collections::HashMap<MediaGroupKey, PendingMediaGroup>,
        mut should_take: impl FnMut(&MediaGroupKey, &PendingMediaGroup) -> bool,
    ) -> Vec<MediaGroupBatch> {
        let mut matching_keys: Vec<(MediaGroupKey, i64)> = pending
            .iter()
            .filter(|(key, group)| !group.saturated_page_blocked && should_take(key, group))
            .map(|(key, group)| {
                let earliest_update_id = group
                    .updates
                    .iter()
                    .filter_map(Self::update_id)
                    .chain(group.unsupported.iter().map(|member| member.update_id))
                    .min()
                    .unwrap_or(i64::MAX);
                (key.clone(), earliest_update_id)
            })
            .collect();
        matching_keys.sort_by(|(left_key, left_id), (right_key, right_id)| {
            left_id.cmp(right_id).then_with(|| left_key.cmp(right_key))
        });

        matching_keys
            .into_iter()
            .filter_map(|(key, _)| pending.remove_entry(&key))
            .map(|(key, mut group)| {
                group
                    .updates
                    .sort_by_key(|update| Self::update_message_id(update).unwrap_or(i64::MAX));
                MediaGroupBatch {
                    key,
                    updates: group.updates,
                    unsupported: group.unsupported,
                    last_seen: group.last_seen,
                    last_seen_poll_generation: group.last_seen_poll_generation,
                    saturated_page_blocked: group.saturated_page_blocked,
                }
            })
            .collect()
    }

    pub(super) fn media_group_poll_timeout_secs(
        pending: &std::collections::HashMap<MediaGroupKey, PendingMediaGroup>,
    ) -> u64 {
        if pending.is_empty() {
            TELEGRAM_IDLE_POLL_TIMEOUT_SECS
        } else {
            TELEGRAM_PENDING_MEDIA_GROUP_POLL_TIMEOUT_SECS
        }
    }

    fn media_group_sender_scope(message: &serde_json::Value) -> Option<String> {
        if let Some(id) = message
            .get("from")
            .and_then(|from| from.get("id"))
            .and_then(serde_json::Value::as_i64)
        {
            return Some(format!("user:{id}"));
        }
        if let Some(id) = message
            .get("sender_chat")
            .and_then(|chat| chat.get("id"))
            .and_then(serde_json::Value::as_i64)
        {
            return Some(format!("chat:{id}"));
        }
        message
            .get("from")
            .and_then(|from| from.get("username"))
            .and_then(serde_json::Value::as_str)
            .map(Self::normalize_identity)
            .filter(|username| !username.is_empty())
            .map(|username| format!("username:{username}"))
    }

    pub(super) fn media_group_scope(message: &serde_json::Value) -> MediaGroupScope {
        MediaGroupScope {
            chat_id: message
                .get("chat")
                .and_then(|chat| chat.get("id"))
                .and_then(serde_json::Value::as_i64),
            media_group_id: message
                .get("media_group_id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            thread_id: message
                .get("message_thread_id")
                .and_then(serde_json::Value::as_i64),
            sender: Self::media_group_sender_scope(message),
        }
    }

    pub(super) fn media_group_scopes_match(
        anchor: &MediaGroupScope,
        candidate: &MediaGroupScope,
    ) -> bool {
        anchor.chat_id.is_some()
            && anchor.media_group_id.is_some()
            && anchor.sender.is_some()
            && anchor == candidate
    }

    pub(super) fn media_group_members_share_scope(
        anchor: &serde_json::Value,
        candidate: &serde_json::Value,
    ) -> bool {
        Self::media_group_scopes_match(
            &Self::media_group_scope(anchor),
            &Self::media_group_scope(candidate),
        )
    }
}
