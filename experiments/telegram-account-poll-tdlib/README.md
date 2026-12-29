# TDLib ordinary-account native poll contract (offline fixture)

Source-only follow-up to PR #19 (conversation-scoped interactive capabilities).
The existing Telegram Bot API adapter is the actual native poll path. The
ordinary Telegram-account adapter in PR #15 is owner-only/private-chat-only.
Official TDLib 1.8.73 says a human private chat cannot send a poll except a bot
chat or Saved Messages; neither is the enrolled distinct human owner. Therefore
the actual account readiness must stay **Blocked**; do not report Unsupported
and attempt generic text fallback. Production Channel integration is a
later cross-PR step. No group enrollment, runtime registration, generic send,
native TDLib, or root-workspace dependency is added here.

This independent non-publishable test package uses the same pinned generated
TDLib schema as PR15's experiment (tdlib-native exact commit
9f6c37960c2709a31c260ed06ac9dd60882d7b56, native feature disabled), and actual
PR19 PollRequest. A fabricated host-only, move-only group permit is used
to test typed SendMessage(InputMessagePoll) serialization and one artificial
local-pending / exact terminal-success metadata correlation. The fixture does
not own durable receipt state, TDLib Pending/@extra lifecycle, early updates,
timeouts, retries, or the actual account policy (PR15 owns those). It is not
proof that a real group permits polling. The native wrapper's strict bounded
selective receive/receipt path must be used in a real adapter, not this
synthetic JSON projection. Only known metadata is projected here, not voter
identities or content body.

The compiler only accepts simple anonymous regular polls, no adding options,
media, Premium emoji, posting as a different sender, reply markup, topics,
scheduling, paid options, or vote-triggered turns. Options are conservatively
2..=min(10, fresh platform limit) with single or all-option multiselect;
text is conservatively bounded in UTF-16 units to the documented character
limits. No native duration is inferred from the tool's interaction timeout.
An explicitly requested native duration is rejected; both platform timing
fields stay zero/unspecified.

Future integration requires Alex's explicit group-specific opt-in, exact
canonical signed group chat ID, trusted owner sender/alias and current same-client
verified Ready/account/group/membership/permission facts. Never infer group
from current private enrollment or a model recipient; the host must carry a
one-shot current-turn grant across pacing into actual native claim and recheck
before submission. Initially admit ordinary active basic groups or ordinary
nonforum, nonbroadcast, nondirect, unrestricted zero-paid supergroups only,
with normal nonexpiring membership and current basic-message/poll permission;
deny protected/ephemeral/unknown/other contexts. Scope proof and received
metadata expire/revoke together. The PR15 worker must handle exact local
pending and final send updates, early/malformed/ambiguous responses fail closed,
no duplicate replay, no text fallback after a native attempt. Vote handling and
other interactive features are separate decisions. No real account test here.

Test from this directory with: cargo test --locked --offline
