# Proposal: Telegram user-account messaging and voice calls

**Status:** Draft for design review and experiments in a fork; not filed or accepted upstream.
**Related:** [#8780](https://github.com/zeroclaw-labs/zeroclaw/issues/8780), [#10406](https://github.com/zeroclaw-labs/zeroclaw/issues/10406), [#7944](https://github.com/zeroclaw-labs/zeroclaw/issues/7944).
**RFC trigger to discuss:** a new user-account trust boundary and native media capability; a bounded channel implementation alone may be an ordinary issue/PR under the [RFC process](../rfcs.md). The proposal does not change project governance.

## Problem

The existing Telegram Bot API channel supports messaging, but does not give an ordinary Telegram account a private, bidirectional phone-call interface. A user should be able to message or call one dedicated personal-agent contact, delegate work to the same ZeroClaw runtime, and continue the conversation in text. The contact is an agent-operated account, not an impersonation of a human.

## Proposal

Add an explicitly enabled user-account channel alongside, not instead of, the existing Telegram Bot API channel. Start with one enrolled ordinary account and one approved numeric owner peer, plain text, incoming and explicitly approved outgoing private voice calls, and sequential text/call context continuity. Delegate complicated tasks through the existing speech-to-speech broker and channel dispatcher. Gemini Live is the initial voice provider; a GPT-Live provider is a separate proposal and independently testable branch.

The complete transcript belongs to a bounded, access-controlled server history; the Telegram chat receives a concise outcome, not the entire transcript. Preserve a single canonical owner conversation and distinct exact call delivery targets. Expand supported attachments and formatting only after the text and call path is proven.

## Design

### Account, transport, and ownership

- Prefer the official TDLib JSON ABI for account messaging, identity, signaling, and lifecycle. Compare its actual supported platforms, build reproducibility, maintainership, licensing, resource cost, and behavior against Grammers and other candidate adapters using the same synthetic fixtures. Do not select solely by language or popularity.
- TDLib supplies private-call signaling and cryptographic setup, not the realtime audio engine. Assess official tgcalls support on Linux x86-64 versus an independently versioned external media adapter (e.g. NTgCalls). Keep the native worker isolated from the agent runtime through typed bounded commands and events. No arbitrary native RPC, inherited credential access, or new public HTTP listener. Native dependencies must pass the project's license and provenance gates before distribution; separation into a process does not by itself resolve license obligations.
- Existing Channel contract, agent dispatcher, history and permissions own the runtime. The adapter verifies the exact enrolled account, current authorization epoch, ordinary private peer and numeric owner identity. No username-based grants, wildcard pairing, group/secret-chat support, self/outgoing replay, or history scraping. Reject unapproved, forwarded, imported, protected, ephemeral and third-party content before dispatch or enrichment. Do not retrieve broader account history. Audit TDLib metadata response projections and unsolicited updates before claiming content is not read.
- Use distinct affirmative, revocable Chat and Voice grants. Incoming call acceptance and outgoing calls are explicit policy decisions; outgoing approval, quiet hours and limits are separate. Do not treat speech, messages, model output or a claimed identity as authorization. Capture trusted current authority at event receipt; invalidate on re-enrollment, logout, consent or peer changes. Stop/reload revokes admissions before asynchronous teardown. Never create a replacement native client while the previous one may still own its database/receiver.
- Durable ingress receipt before any runtime effect: canonical enrolled account generation plus exact private chat and message ID; use the existing runtime binding hooks with one authoritative history/agent route and exact registry identity. Fail closed if that route is absent or stale. Crash/ambiguous outcome is not grounds for replay. Typed outbound submission distinguishes local pending/quick ACK, final matching server success, failure, and unknown. No blind retry and no false delivery confirmation.

### Calls and media

- Reserve one immutable call generation before invoking any transport or provider. Distinguish the downstream Telegram call from the provider connection epoch; every callback, tool result, output offer, ACK, stop and teardown must match the correct generation. Reconnection does not authorize replay. Stale callbacks cannot mutate or terminate a replacement call.
- Validate the exact TDLib Ready payload (call identity, key length, protocol overlap, servers, flags and bounded config) before native calls. Use the media engine's documented already-exchanged-key flow; do not perform a second independent key exchange. Never log keys, signaling or PCM.
- Initial synthetic profile: native signed 16-bit mono PCM at 48 kHz, 480 samples per 10 ms; convert statefully to Gemini's 16 kHz capture and 24 kHz playback (320 and 480 samples per 20 ms respectively). Explicit anti-alias/anti-image filters, sequence/gap reset and bounded buffering. Reserve an entire outbound pair before claiming broker output, recheck age and epoch for each half, monotonic 10 ms cadence without catch-up. Exact native acknowledgement is distinct from a logical enqueue. Stop or interrupt invalidates unhanded playback; already handed device samples cannot be recalled. Capture remains independent. No claim of real device latency or physical barge-in from synthetic fixtures.
- Reuse the existing broker to send exact scoped consults through the actual dispatcher, receive replies under the same call generation, and bound startup/outage/idle/closing deadlines. Final acknowledgements are correlated to the originating connection. Unknown outcomes remain unknown; no automatic replay, and no stale audio after an epoch/reset boundary. Where provider output is not tagged by turn, use conservative handling and explicitly document what's unprovable.

### History and transcript

Use actual prior owner history and a trusted, immutable conversation binding. For the first milestone, sequential context transfer is sufficient: snapshot prior text into the exact call context, archive bounded actual transcript events on normal same-epoch completion, append a single derived call exchange to canonical owner history, then send one concise, typed text result. Next actual text dispatch must see the prior fact and a distinct final spoken fact once each; archive-only partials must not appear in the chat or later model prompt. Full event ordering is not a guarantee of spoken chronology. Reject incomplete, overflowed, revoked or mixed-epoch completion. A one-use completion token prevents repeated effects in the process; crash-atomic context/send is a further requirement, not implied by the prototype.

## Alternatives considered

- Bot API only: excellent for ordinary bot chat; cannot meet the ordinary-contact private voice-call goal.
- Pure Rust MTProto plus external media: potentially smaller packaging, but protocol and media integration/long-term maintenance must be measured rather than assumed.
- Official TDLib plus tgcalls: attractive protocol ownership and maintainership; native x86-64 media reproducibility remains an explicit gate.
- A sidecar plus a WASM adapter: may fit the runtime channel plugin direction; requires a narrowly reviewed host capability and no generic native FFI escape hatch. Avoid expanding the core solely for packaging convenience.
- A separate mobile client: unnecessary for the initial use case; native Telegram and its existing chat UI are the desired surface.

## Non-goals

No Bot API replacement, unsolicited contact discovery, multi-account automation, group calls, contact scraping, training or benchmarking on private chats, new web listener, general-purpose Telegram control surface, implicit subscriptions or model billing, arbitrary shell/tool authority, or automatic outbound calls. Rich media, interactive checklists, Business bot UI, concurrent shared history, and Codex-based orchestration are follow-ons.

## Risks and mitigations

- **Platform and privacy:** deployment requires review of [Telegram API terms](https://core.telegram.org/api/terms) and [content licensing and AI scraping terms](https://telegram.org/tos/content-licensing), applicable exception(s), scoped informed continuing revocable consent and provider data handling. Account ownership or provider no-training settings alone do not establish permission. Keep credentials in existing secret mechanisms; no real account identifiers, keys, data, or native binaries in source or fixtures.
- **Native library:** validate pinned version/ABI, provenance, license and dependencies; bounded process teardown; no trust in callback pointers outside their lifetime. No weakening the isolation if a native offline smoke fails.
- **Wrong recipient/replay:** immutable authority and generation, exact numeric allowlist and receipts, fail closed on unknown or missing registry, no retry after possibly accepted submission.
- **Media loss/latency:** bounded queues, explicit drop/gap/reset, monotonic deadlines, controlled ownership. Physical playback stop, connected native interoperability, and actual latency require separate measurements.
- **Failure/rollback:** disabled by default; revoke permissions, stop exact worker, disable channel and revert relevant feature commits. Existing Bot API and Gemini behavior remain unchanged when disabled.

## Rollout and evidence

1. Land small reviewable slices in the fork: account/authority + real dispatcher/SQLite fixtures; native ABI lifecycle and enrollment contract; broker generation safety; typed signaling and PCM; causal offline end-to-end context transfer. Keep external account and provider connections disabled.
2. Prove local synthetic fixtures: wrong owner, stale auth, duplicate/restart and ambiguous send, stop/reload, separate voice/outgoing consent, stale call and provider epoch, bounded parser/PCM/signals, sample counts and spectral thresholds, correct causal tool dispatch and audio response, final ACK, prior/follow-up context and no raw partials, revocation, same-call planned and abrupt provider rollover without duplicate agent work.
3. Only after specific license/platform/consent approval, test a dedicated account on an isolated Linux instance and an explicitly selected, authorized provider. Verify actual private text/media, incoming/outgoing call, two-way audio, teardown, cost and history; no public exposure.
4. Match [contribution rules](../how-to.md) and the PR template: focused actual tests, locked build of relevant features, formatting, lint and docs gates, privacy scan. New production routes must be opt-in; use existing source-of-truth ownership, no unused production stubs. Risk/security review, rollout and rollback evidence are required. Any earlier offline prototype evidence is historical only; all recreated code must be tested at its exact revision.

## Open decisions before upstream submission

- Official media backend and license-safe packaging on supported platforms.
- Exact TDLib enrollment storage, privacy projection, worker close behavior and selected connection-ID mapping.
- Runtime plugin/host contract, if this requires project-level native capability approval rather than ordinary channel work.
- Provider reconnection and transcript completeness, physical audio interruption, validated Telegram terms and explicit real-use consent.

Drafted with AI assistance; no maintainer review or upstream ratification is implied. A sponsoring contributor must review the final issue/PR and evidence before submission.
