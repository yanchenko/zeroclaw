# Conversation-scoped interactive capabilities (draft)

Tracking: [fork issue #18](https://github.com/yanchenko/zeroclaw/issues/18). This is a fork-only design, not accepted upstream.

## Problem

Messaging channels differ in native interactive actions and permission at runtime. An agent should know what is actually possible in this conversation rather than infer from generic channel names or send arbitrary API payloads. Telegram Bot API and ordinary-account TDLib should use one semantic tool contract.

## Proposal

Extend existing `Channel` and the agent-facing derived readiness projection without creating a parallel catalog or a UI protocol. The installed adapter provides effective typed capability evidence for the current exact account/alias/chat, based on its implemented tools, pinned API schema, runtime health, chat type and rights, account/Premium state, and existing policy. Expose concise on-demand readiness and recheck permission at execution. Retain backwards-compatible default behavior for existing channels. Reuse `poll`, `send_poll`, paced send and correlated vote events; add missing semantic methods only when justified. Native rendering belongs to the channel. Do not expose raw TDLib requests to the model.

## Related upstream

[#9346](https://github.com/zeroclaw-labs/zeroclaw/issues/9346) unified catalog contract; [#8367](https://github.com/zeroclaw-labs/zeroclaw/issues/8367) derived agent readiness; [#10983](https://github.com/zeroclaw-labs/zeroclaw/issues/10983) shared native-poll hook; [#10987](https://github.com/zeroclaw-labs/zeroclaw/issues/10987) vote return; [#11050](https://github.com/zeroclaw-labs/zeroclaw/issues/11050) pacing; [#3698](https://github.com/zeroclaw-labs/zeroclaw/issues/3698) ask_user; [#8415](https://github.com/zeroclaw-labs/zeroclaw/issues/8415) rich messages. TDLib documents [chat permission](https://core.telegram.org/tdlib/docs/classtd_1_1td__api_1_1chat_permissions.html), [poll chat restrictions](https://core.telegram.org/tdlib/docs/classtd_1_1td__api_1_1input_message_poll.html), and [account properties](https://core.telegram.org/tdlib/docs/classtd_1_1td__api_1_1user.html).

## Non-goals and rollout

No separate A2UI rendering protocol, persistent duplicated catalog, raw native interface, permission bypass, or assumption that a supported schema operation is always authorized. Ordinary Telegram user-channel transport remains its own feature branch; model an interface/test adapter here and integrate the real channel only once that branch is ready. First prove one native semantic action on bot and fixture using repeatable offline tests; extend other actions only using common contract. Preserve normal text fallback honestly, distinguish unsupported from denied. No live account or upstream submission now.

## Testing / compatibility

Cover default channel backwards compatibility, exact recipient and alias, current rights revoked before action, unavailable native poll in ordinary user-to-user DMs, group capability when permitted, bot native poll and correlated updates, no false native success, preview/version/Premium changes. Run focused actual crate tests; later actual-account verification is separate. Default builds retain existing behavior except new truthful capability reporting. Rollback via revert isolated feature commits.

## Risks and alternatives

Static capability lists drift and lack per-chat policy. Direct UI protocol overfits Telegram. Agent-driven arbitrary API calls create authority risks. Use existing catalog/readiness/Channel sources, allowlist typed operations, check route and authorization before act. Any cross-cutting boundary change follows upstream RFC rules.
