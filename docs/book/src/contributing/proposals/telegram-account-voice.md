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

- Use the official TDLib JSON ABI as the primary account messaging, identity, signaling, and lifecycle interface. Retain independently evaluated alternatives only as fallbacks. Pin and review build reproducibility, maintainership, licensing, resource cost, and behavior against the same synthetic fixtures.
- TDLib supplies private-call signaling and cryptographic setup, not the realtime audio engine. Official TelegramMessenger/tgcalls is the primary realtime media backend; NTgCalls is a separately evaluated fallback only. For initial behavior validation, an isolated opt-in experimental adapter may link an explicitly installed native library directly. Keep a narrow transport interface to allow migration to a separately installed companion without changing account or Gemini runtime policy. Do not make the companion a prerequisite for the first offline prototype. Any direct native integration must preserve the applicable LGPL obligations, pinned provenance and notices; no combined binary distribution or dependency-policy exception before review. The proposed later companion uses narrow versioned inherited IPC, an explicitly configured verified executable, no auto-download, no arbitrary native RPC, inherited credential access, or public HTTP listener. Neither dynamic loading nor process separation by itself resolves license obligations. Any production native capability exception requires maintainer review under ADR-006.
- Existing Channel contract, agent dispatcher, history and permissions own the runtime. The adapter verifies the exact enrolled account, current authorization epoch, ordinary private peer and numeric owner identity. No username-based grants, wildcard pairing, group/secret-chat support, self/outgoing replay, or history scraping. Reject unapproved, forwarded, imported, protected, ephemeral and third-party content before dispatch or enrichment. Do not retrieve broader account history. Audit TDLib metadata response projections and unsolicited updates before claiming content is not read.
- Use distinct affirmative, revocable Chat and Voice grants. Incoming call acceptance and outgoing calls are explicit policy decisions; outgoing approval, quiet hours and limits are separate. Do not treat speech, messages, model output or a claimed identity as authorization. Capture trusted current authority at event receipt; invalidate on re-enrollment, logout, consent or peer changes. Stop/reload revokes admissions before asynchronous teardown. Never create a replacement native client while the previous one may still own its database/receiver.
- Durable ingress receipt before any runtime effect: canonical enrolled account generation plus exact private chat and message ID; use the existing runtime binding hooks with one authoritative history/agent route and exact registry identity. Fail closed if that route is absent or stale. Crash/ambiguous outcome is not grounds for replay. Typed outbound submission distinguishes local pending/quick ACK, final matching server success, failure, and unknown. No blind retry and no false delivery confirmation.

### Build and trust boundaries

| Configuration | Native dependencies | Behavior |
| --- | --- | --- |
| Ordinary/default build (including existing Bot API and Gemini broker) | None added | No registered user-account listener, configuration activation, native download or link. |
| Synthetic account core tests | Existing Rust dependencies and optional SQLite only | Actual Channel with bounded dedicated owner worker, typed transport capability and dispatcher/SQLite receipt hooks; no live data or native library required. |
| Opt-in foreground `channel-telegram-account` | Private workspace adapter pinned TDLib source, explicitly trusted local TDLib shared library only when launched | Canonical enrolled profile and exact owner route; explicit local authentication/consent. No daemon activation or arbitrary named send. Source tests do not load native libraries. |
| Opt-in native-calls adapter feature | Explicitly installed pinned ABI2 tgcalls-native shim | Scoped signaling and deadline-bearing media port; actual integrated broker route and native verification pending. Fail closed on absent/mismatched artifact, no bundled distribution before license review. |
| Optional isolated companion (future, after review) | Separately installed verified executable; core build remains native-free | Versioned local JSON-RPC control with bounded frames/correlation/deadlines and separately framed bounded binary PCM; inherited IPC only, fail closed on mismatch/disconnect, no automatic replay or download. |

The account adapter is an eventual alternative to the existing Bot API channel, not a copy of its HTTP implementation. Both should share the existing Channel semantic API and agent routing/tool behavior wherever real account, chat rights, platform and Premium capabilities permit. Ordinary-account parity for polls, choices, checklists, pinning, rich text and media belongs in a later capability discovery/interactive channel change (reuse existing native-poll, ask-user and choice hooks rather than arbitrary TDLib or an artificial Bot API keyboard); no new interactive feature is implied by the plain-text baseline.

The direct experiment and companion share a narrow typed control/data boundary, not an arbitrary RPC forwarding surface. A disconnect is a terminal/unknown outcome for affected call or submission; replacement processes receive fresh ownership and generation, never the previous account database while ownership is ambiguous. No feature name or package installation is promised by this draft.

The initial private-account channel reserves its exact namespace, refuses missing/ambiguous composite registry ownership and malformed aliases, accepts ordinary text only, and declines early controls until separately authorized. An existing modifying hook may change bounded text, not the identity or route envelope. Recheck current admitted authority before executing the hook and again before agent binding; revocation cannot retract work already admitted to the hook or agent. Ordinary channels' existing control and fallback semantics remain unchanged.

### One-message partial streaming

Final-only remains the default. The explicit ordinary-account profile may
choose `stream_mode = "partial"` to show guarded answer text while the model
works; `multi_message` is refused. Reuse the existing shared draft lifecycle
and [recipient readiness](./channel-interactive-capabilities.md#conversation-scoped-draft-readiness), not a new timer or raw RPC. The native Telegram composer-draft
API is not a peer-visible draft and must not be used for that effect.

An initial placeholder consumes the one exact bound receipt, just like a
normal final send. Only the correlated native terminal success can bind its
positive final server message ID; never its provisional local ID, another
recipient, an arbitrary message ID, or a model-provided target. Subsequent
progress and final answer edits use that same message through typed
`EditMessageText`, the shared safe HTML renderer, and disabled link previews.
Reasoning and tool/status events are not delivered. Installed outbound hooks
that could veto or rewrite the final answer disable this speculative account
preview; the normal final reply remains subject to those hooks. Intermediate
frames use the existing shared default draft cadence; finalization and cleanup
bypass it. An unchanged confirmed preview needs no duplicate edit. All mutations use the existing bounded
outbound queue and sole native owner. Read-only `GetMessageProperties` must
permit edit or delete, then the current identity/Chat grant/receipt and
cancellation/deadline are rechecked immediately before the native mutation.
Cancellation can revoke the exact confirmed draft for both parties only if
permitted; no speculative deletion or cleanup after consent revocation.

Unknown creation or edit outcomes remain unknown, never a second message or
retry. A cancellation or denial proven before the mutation handoff is rejected
without sealing the account; a still-authorized exact previously confirmed
draft may be cleaned up. Cancellation after possible native handoff is
conservatively Unknown and seals the account worker (a restart may be needed),
not permission to replay or delete an uncertain message. Stale, wrong-peer,
cancelled or expired receipts deny any further
mutation. The existing receipt TTL is not enlarged. Finalization failure uses
the shared no-resend contract and must not trigger the generic full-message
fallback. Offline fixtures exercise the actual actor/terminal reducer and
one-create/exact-ID mutation lifecycle; native live peer behavior requires a
separate explicitly authorized verification.


### Bounded inbound voice notes (separate from live calls)

The foreground ordinary-account profile may opt in with `voice_notes = true`
(default false). This requires an enabled shared media pipeline, audio
transcription and an actual configured transcription provider bound to the
owner agent. This is not GPT Live: a remote transcriber can receive the
recording and incur its own charges. No provider, empty/failed transcription,
or installed inbound hooks that cannot process deferred speech means no model
turn. Existing text-only profiles retain their normal route.

Only an ordinary unforwarded saveable private note from the exact verified
owner, with empty caption, declared `audio/ogg` and bounded file metadata, is
eligible. The 300-second limit is sender-declared TDLib duration, not verified
decoded playback length; actual retrieved bytes are limited to 2 MiB and must
start with an Ogg Opus identification header. Unknown size with no bounded
estimate, other media and captions on inbound voice notes remain
unsupported. No network file retrieval before durable receipt admission and
exact runtime binding. Typed TDLib `DownloadFile` and `ReadFilePart` use the
one captured file ID and positive byte bounds; only a completed exact file
reply and matching read length can materialize the note. No arbitrary local
path/remote URL, waveform, existing speech-recognition result or raw audio
logging. TDLib owns its own cache; cancelling a request does not prove
deletion or retract previously transmitted bytes. Revocation or turn
cancellation cancels the exact active retrieval/transcription as far as
possible and discards late results. The same shared transcription manager
processes the audio bytes, and only intelligible nonempty text enters the
normal agent turn, within the existing 16 KiB owner text limit. Live voice-note interoperability is not established by
offline fixture tests.

### Bounded inbound static photos

Set the ordinary-account profile's separate `photos = true` (default off) to
accept static JPEG photo messages through the same exact deferred ingress and
file retrieval lane as voice notes. The configured shared image media pipeline
must be enabled with image description and the currently bound primary provider
must declare vision support; a merely possible fallback is insufficient.
Plain bounded captions are allowed; sender-authored media references are
neutralized before the approved image is appended. Installed policy hooks
that could inspect or rewrite only the caption disable this deferred path.

The sole selected TDLib `photoSize` is the largest eligible variant with
positive dimensions up to 2048×2048 and a positive known/bounded estimated
file size at most 2 MiB. No live photo video, secret/spoiler photos, stickers,
albums, forward/import/ephemeral content, minithumbnail or neighboring file
retrieval. The existing shared JPEG header probe must confirm bounded
positive decoded-header dimensions, actual JPEG magic and a complete SOF
segment; it is not a full decoder. The existing provider-side image decoder
and byte/pixel budgets still apply. As with notes, download/read begins only
after durable owner admission, exact agent binding and a usable pipeline;
revocation or cancellation discards stale data and cancels the active turn.
Already handed off provider requests cannot be recalled.

Use the same existing typed image pipeline for the current model request.
Only the existing redacted image-history representation and caption are
retained in canonical durable history and memory; the original image is not
reloaded on a follow-up. No new file store, model route or general access to
Telegram attachments. Explicit opt-in `audio_files = true` permits ordinary
`messageAudio` MP3 messages (bounded size/duration, exact MIME and existing
byte sniffing, no captions) only for transcription through the owning
agent's configured media pipeline. The pinned existing MP3 sniffer recognizes
ID3-tagged or FF FB-header MP3; some otherwise valid untagged MPEG variants
are refused conservatively. Sniffing is not compressed-audio decoding;
the transcriber remains responsible for decoding. A failed or empty
transcription does not run the model. No music analysis, other audio-container
acceptance, or filename-based routing is inferred. Inbound documents and
specialized outbound photo/audio-file messages remain separate work.
Offline fixture tests are not proof of interoperability with a live Telegram
account or external model provider.

### One outbound document on an exact final reply

Set the ordinary-account profile's separate `outbound_documents = true`
(default off) with stream mode Off. The selected agent must have the existing
`send_via` file-read permissions and a peer group with `attachments_enabled`
for the exact enrolled owner's private chat. The verified TDLib chat must
also currently declare `can_send_documents`. Missing permission is unknown,
denial is blocked, and neither permits staging. The existing live permission
projection invalidates the document attempt before native handoff or terminal
completion; ordinary text remains governed by its original gate.

Within an eligible verified turn, `send_via` may stage exactly one workspace
file without a body, addressed to the unchanged owner reply (not an immediate
or generic send). Reuse its bounded approved file bytes; the ordinary account
accepts at most 2 MiB, a safe portable basename, no inline markers, and a
nonempty caption fitting the same trimmed UTF-16 media-caption limit as
Telegram Bot API. Long captions, drafts, mixed routing and installed outbound
hooks are refused, not split into additional messages. The native owner
constructs exactly one typed TDLib `InputMessageDocument`, with automatic
content-type detection disabled and no thumbnail; no alternate file path,
URL, retry or second text message. A private temporary snapshot lives through
the correlated local/terminal send reducer. An ambiguous handoff seals the
submission and retains its temporary snapshot until native close/owner
teardown; normal completion releases it. This only governs the application's
own snapshot, not any copy already handed to TDLib's cache or Telegram.
Offline typed fixtures exercise this path, not live document delivery.

### One outbound voice-note final reply

Set the separate ordinary-account profile's `outbound_voice_notes = true`
(default off) with stream mode Off and an explicitly configured, enabled
`[tts]` provider selected by the exact channel-owning agent. These options
and the TTS manager are captured when the channel activates; restart or
replace that channel generation to apply configuration changes. This is TTS
rather than GPT Live or a live Telegram call; the configured provider may
charge for synthesis. An explicitly voice-only peer group or turn-local
`send_via` voice modality for the existing reply selects this path. A
different target, generic send, draft, attachment, quiet/error reply or
unavailable voice provider does not permit it. Ordinary text remains its
existing default, and no text or alternate-provider fallback is sent when
an explicitly requested voice-only reply cannot be delivered.

Both the exact verified private chat's `can_send_voice_notes` permission
and the enrolled owner's `userFullInfo.has_restricted_voice_and_video_note_messages`
privacy setting must explicitly permit it. Full-info metadata is a bounded
one-shot correlated owner query after basic identity verification, not a
second login or a text startup dependency. A scoped native update replaces
that evidence; missing or denied evidence refuses speech.

Reserve the same one-shot bound owner receipt before contacting the existing
agent TTS manager. The shared voice-reply prose policy and one existing
synthesis request/Opus encoder are reused, with bounded text and receipt
lifetime; no draft speculation,
new encoder, external provider fallback, or retry. Expiry of the original
30-second receipt, turn cancellation or privacy revocation cancels any still
running local synthesis and invalidates the reserved/queued voice result.
A provider request already handed off cannot be retracted and may still
incur provider charges. The ordinary account accepts at most 2 MiB of
Ogg/Opus (the accepted audio size, not a network response buffering limit;
the existing provider may allocate more before validation), with declared mono
identification and a measured positive container playback duration up to
300 seconds; other formats, stereo/unknown duration and oversize bytes are
rejected, not silently converted again. This container probe is not a full
audio decode or integrity check.

One typed TDLib `InputMessageVoiceNote` uses the same native submission
correlation and private temporary upload snapshot as documents. No caption,
self-destruct, supplied waveform, second message or retry. Empty waveform
means no waveform was generated by ZeroClaw. The existing bounded native
terminal wait remains unchanged; slow media upload can be unconfirmed, and
the receipt is never replayed. Offline configured-provider/typed account
fixtures are not live Telegram upload or provider account verification.

### Current interactive scope

The ordinary-account channel accepts only the verified owner's private
conversation and delivers its exact bound final reply. It does not support
immediate generic sends, mid-turn `ask_user` prompts or native choice
requests; unsupported prompts are errors, not user dismissals. This does not
remove the current final-reply document or voice-note path. Native polls are
blocked for ordinary human-private chats (TDLib permits private polls only
with bots or in Saved Messages), even with Premium.

Native TDLib offers regular reactions and pinning, but these are not exposed:
account-level changes cannot yet distinguish a manually chosen reaction or
pin from a turn-owned mutation. Premium checklists require their own shared
capability and scoped creation/update contract. Inline bot keyboards and
HTML widgets are not ordinary-account capabilities. Groups and topics need
a separate explicit enrollment/trust contract rather than widening the
verified private-owner route. None of these follow-ons is advertised as
available by this profile.

### Calls and media

- Reserve one immutable call generation before invoking any transport or provider. Distinguish the downstream Telegram call from the provider connection epoch; every callback, tool result, output offer, ACK, stop and teardown must match the correct generation. Reconnection does not authorize replay. Stale callbacks cannot mutate or terminate a replacement call.
- Validate the exact TDLib Ready payload (call identity, 256-byte negotiated key, direction, protocol overlap, endpoints including 16-byte reflector peer tag, WebRTC servers, flags and bounded config) before native calls. Official tgcalls negotiates actual versions and layer via Instance::Meta Versions/MaxLayer/Create(version, Descriptor); do not inherit fallback-engine C ABI or layer assumptions. Use the already-exchanged key, not a second independent exchange. Bound receiveSignalingData and callbacks with immutable generation; copy borrowed data before returning. Await exact asynchronous stop completion or abandon the isolated companion after a deadline, retaining callback context until proven quiescent. The preferredRelayId / TDLib discardCall connection-ID mapping requires verification. Never log keys, signaling or PCM.
- Provider-neutral PCM: Gemini mono signed 16-bit capture at 16 kHz (320 samples/20 ms), playback at 24 kHz (480 samples/20 ms). Official tgcalls FakeAudioDeviceModule supports configurable 1/2 channels and 8/16/32/44.1/48 kHz; initially test 48 kHz 10 ms (480 frames), mono if the actual call engine supports it, stereo otherwise with explicit downmix and output duplication. Validate channels, rate, sample count, pointer-copy lifetime, and exact byte size (renderer bytes_per_sample is 2 × channels). Its scheduled Recorder::Record/Renderer::Render contract pulls audio; satisfy one exact requested frame from bounded nonblocking queue or silence underflow, rather than two independent push schedulers. Recheck age/epoch on each actual pull, no catch-up, no callback reentry/blocking. Use stateful anti-alias/anti-image filters and gap reset. Reserve complete output capacity before logical claim; exact native acknowledgement differs from logical enqueue. Stop/interrupt invalidates unhanded playback; already handed samples cannot be recalled. Capture remains independent. No claim of native latency or physical interruption from fixtures.
- Reuse the existing broker to send exact scoped consults through the actual dispatcher, receive replies under the same call generation, and bound startup/outage/idle/closing deadlines. Final acknowledgements are correlated to the originating connection. Unknown outcomes remain unknown; no automatic replay, and no stale audio after an epoch/reset boundary. Where provider output is not tagged by turn, use conservative handling and explicitly document what's unprovable.

### History and transcript

Use actual prior owner history and a trusted, immutable conversation binding. For the first milestone, sequential context transfer is sufficient: snapshot prior text into the exact call context, archive bounded actual transcript events on normal same-epoch completion, append a single derived call exchange to canonical owner history, then send one concise, typed text result. Next actual text dispatch must see the prior fact and a distinct final spoken fact once each; archive-only partials must not appear in the chat or later model prompt. Full event ordering is not a guarantee of spoken chronology. Reject incomplete, overflowed, revoked or mixed-epoch completion. A one-use completion token prevents repeated effects in the process; crash-atomic context/send is a further requirement, not implied by the prototype.

Initial continuity implementation: the existing channel conversation owner provides a bounded snapshot of completed text exchanges before a registered call connects. Only the exact bound agent consultation sees this snapshot as transient historical user-context; it is not saved in the call transcript, treated as present caller speech, or injected into the privileged broker persona. The direct Gemini voice model is not silently prefilled on arbitrary configured models; the optional provider-specific initial-history protocol is deferred. The normal-completion archive consumes the exact current account call generation after an explicit provider end_session with a written terminal ACK, no unsettled consult or lost ACK, and bounded provider-reported final transcript fragments for both roles. Already queued playout may finish during the terminal ACK wait; no new capture/model output is admitted by the broker, and remote stop or revocation still wins. Missing finals, interruption, overflow, or uncertain completion are not archived. The current Gemini transport may skip malformed wire frames; this archive represents bounded observed provider-reported finals, not evidence of a complete wire transcript. The existing history owner appends one derived exchange only when its existing store supports atomic exchange append (or memory-only history); non-atomic persisted history is deliberately not archived. A claimed write with unknown outcome is not retried. This proves neither remote audibility nor crash-atomic chat summary delivery; summary send is deferred.

## Alternatives considered

- Bot API only: excellent for ordinary bot chat; cannot meet the ordinary-contact private voice-call goal.
- Pure Rust MTProto plus external media: potentially smaller packaging, but protocol and media integration/long-term maintenance must be measured rather than assumed.
- Official TDLib plus tgcalls: selected primary. Native Linux x86-64 reproducibility is still a gate; macOS ARM64 requires the matching Telegram-iOS superproject/Bazel 9.2.0 and substantial dependencies, not an automatic build. Start with isolated Meta::Versions/MaxLayer and controlled FakeAudioDeviceModule dummy callbacks without Meta::Create/ICE. NTgCalls remains the fallback if separately approved and verified.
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

- Reproducible official tgcalls build and independently licensed companion packaging; verify callback scheduling, async stop, actual native interoperability and selected relay-ID mapping.
- Exact TDLib enrollment storage, privacy projection, worker close behavior and selected connection-ID mapping.
- Runtime plugin/host contract, if this requires project-level native capability approval rather than ordinary channel work.
- Provider reconnection and transcript completeness, physical audio interruption, validated Telegram terms and explicit real-use consent.

Drafted with AI assistance; no maintainer review or upstream ratification is implied. A sponsoring contributor must review the final issue/PR and evidence before submission.
