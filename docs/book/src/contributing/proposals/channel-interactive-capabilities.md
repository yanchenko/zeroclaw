# Conversation-scoped interactive capabilities (draft)

Tracking: [fork issue #18](https://github.com/yanchenko/zeroclaw/issues/18). This is a fork-only design, not accepted upstream.

## Problem

Messaging channels differ in native interactive actions and permission at runtime. An agent should know what is actually possible in this conversation rather than infer from generic channel names or send arbitrary API payloads. Telegram Bot API and ordinary-account TDLib should use one semantic tool contract.

## Proposal

Extend existing `Channel` and the agent-facing derived readiness projection without creating a parallel catalog or a UI protocol. The installed adapter provides effective typed capability evidence for the current exact account/alias/chat, based on its implemented tools, pinned API schema, runtime health, chat type and rights, account/Premium state, and existing policy. Expose concise on-demand readiness and recheck permission at execution. Retain backwards-compatible default behavior for existing channels. Reuse `poll`, `send_poll`, paced send and correlated vote events; add missing semantic methods only when justified. Native rendering belongs to the channel. Do not expose raw TDLib requests to the model.

## Related upstream

[#9346](https://github.com/zeroclaw-labs/zeroclaw/issues/9346) unified catalog contract; [#8367](https://github.com/zeroclaw-labs/zeroclaw/issues/8367) derived agent readiness; [#10983](https://github.com/zeroclaw-labs/zeroclaw/issues/10983) shared native-poll hook; [#10987](https://github.com/zeroclaw-labs/zeroclaw/issues/10987) vote return; [#11050](https://github.com/zeroclaw-labs/zeroclaw/issues/11050) pacing; [#3698](https://github.com/zeroclaw-labs/zeroclaw/issues/3698) ask_user; [#8415](https://github.com/zeroclaw-labs/zeroclaw/issues/8415) rich messages. TDLib documents [chat permission](https://core.telegram.org/tdlib/docs/classtd_1_1td__api_1_1chat_permissions.html), [poll chat restrictions](https://core.telegram.org/tdlib/docs/classtd_1_1td__api_1_1input_message_poll.html), and [account properties](https://core.telegram.org/tdlib/docs/classtd_1_1td__api_1_1user.html).

## Non-goals and rollout

No separate A2UI rendering protocol, persistent duplicated catalog, raw native interface, permission bypass, or assumption that a supported schema operation is always authorized. Ordinary Telegram user-channel transport remains its own feature branch; integrate that real channel only once it is ready. First prove one native semantic action on the bot and test the shared readiness contract independently; extend other actions only using common contract. Preserve normal text fallback honestly, distinguish unsupported from denied. No live account or upstream submission now.

## Testing / compatibility

Cover default channel backwards compatibility, exact recipient and alias, current rights revoked before action, the four shared readiness states, bot group capability when permitted, bot native poll and correlated updates, and no false native success. Test ordinary-user private poll refusal against the actual account adapter when it is integrated; do not assume group authority or invent account readiness evidence. Run focused actual crate tests; later actual-account verification is separate. Default builds retain existing behavior except new truthful capability reporting. Rollback via revert isolated feature commits.

## Risks and alternatives

Static capability lists drift and lack per-chat policy. Direct UI protocol overfits Telegram. Agent-driven arbitrary API calls create authority risks. Use existing catalog/readiness/Channel sources, allowlist typed operations, check route and authorization before act. Any cross-cutting boundary change follows upstream RFC rules.

## First implementation slice

The pinned branch does not yet contain upstream's proposed browser-first
`capability_status` surface (#13643 is open). This branch adds only an
owner-defined async `Channel::native_poll_readiness` probe and a transient
current-turn projection alongside existing channel delivery metadata. It does
not register a competing tool, capability ID, or catalog. Once #8367's surface
lands, extend its typed query using this probe and the current turn's resolved
channel instance; retain safe reason codes and distinguish tool policy from
adapter evidence. No persistent cache. Each eligible turn may incur up to five seconds of owner-probe latency; this is a temporary projection until an on-demand status surface is available. A conversational poll on `telegram` or `telegram_account` is bound after modifying tool hooks to the host-owned alias and reply target of the resolved conversation after trusted inbound hooks, not the original pre-hook Bot API receipt. Missing or noncanonical Telegram account aliases yield unknown readiness and fail dispatch without guessing a singleton account; conflicting supplied destinations fail before dispatch. Generic explicit cross-delivery originating outside these conversations retains its pre-existing routing and is not covered by the current-conversation projection.

The Telegram Bot API adapter obtains current account identity, exact chat and
membership/permissions through bounded read-only GET semantics (POST requests
to `getMe`, `getChat` and `getChatMember`). It conservatively requires a
configured trusted group (or permitted DM peer) and denies unknown topic
readiness: the Bot API cannot safely verify topic open/existence state through
those probes. Bot account Premium is not applicable to polls. The platform's
`sendPoll` remains final authority; it rechecks the owner probe inside the
paced native send and checks the actual returned poll/chat identity. No
ambiguous delivery replay. The first slice creates an anonymous native poll
only; vote-triggered turns are rejected until correlated inbound handling is
implemented. Native duration is not inferred from text-fallback duration.
The WhatsApp Web adapter verifies the exact conversation shape, locally
applicable peer/group allowlist and a connected, logged-in client without
network or storage I/O. It rechecks these at native send, which is still
subject to server permission and may fail; Available means local eligibility,
not remote delivery or a server-rights guarantee. Ordinary permitted phone
numbers/phone JIDs and configured group JIDs remain eligible; unresolved LID
identity (including ambiguous phone/LID deny rules) is Unknown rather than an
allowlist bypass. Invalid or known-denied destinations are Blocked. Unknown
and Blocked never fall back to text. Static implementation alone is Unknown;
channels without a native implementation retain Unsupported/text fallback.

Ordinary-user TDLib integration is deferred. An enrolled distinct human
private peer cannot receive a native poll from an ordinary account; the
actual adapter must report Blocked when that identity is confirmed, Unknown
when readiness cannot be established. No group scope or native poll support
is granted by this branch. The shared PollTool tests cover refusal and no
fallback directly. Premium-dependent features, checklists, pinning, reactions,
and correlated votes remain separate follow-up owner probes.

### Conversation-scoped draft readiness

The partial-streaming follow-up uses the same four owner-derived readiness
states as polls (`ConversationCapabilityReadiness`; the existing poll type is
an alias). Existing channels retain their static draft support semantics. The
ordinary-account adapter reports Available only for its enabled Partial mode,
exact enrolled human owner, current verified Chat grant, and a bound,
unconsumed receipt. Unknown and Blocked never expose a partial response;
ordinary final delivery still requires its independent exact receipt. The
adapter rechecks the specific receipt and every native mutation, not just the
probe. See the [account stream boundary](./telegram-account-voice.md#one-message-partial-streaming).
