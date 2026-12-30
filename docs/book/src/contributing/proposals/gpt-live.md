# Proposal: GPT-Live speech provider with native client delegation

**Status:** Draft for design review and experiments in a fork; not filed or accepted upstream.
**Related:** [#8780](https://github.com/zeroclaw-labs/zeroclaw/issues/8780), [#10406](https://github.com/zeroclaw-labs/zeroclaw/issues/10406), [#7943](https://github.com/zeroclaw-labs/zeroclaw/issues/7943), [#7944](https://github.com/zeroclaw-labs/zeroclaw/issues/7944).
**RFC trigger to discuss:** provider-neutral realtime voice lifecycle may require a durable cross-subsystem contract if it changes established broker ownership. An ordinary new provider can proceed through an issue/PR under the [RFC process](../rfcs.md).

## Problem

ZeroClaw's realtime Gemini broker delegates complicated work to its established agent runtime. Users should be able to select another documented realtime speech model without rewriting agent memory, tools, permissions, or channel routing. A natural voice conversation needs interruption, cancellation and delegation while longer tasks continue in the background.

## Proposal

Add an independently tested, optional GPT-Live speech provider for the existing speech-to-speech broker. Preserve Gemini as the existing default and preserve the existing Channel/dispatcher and canonical runtime contracts. This work does not depend on a Telegram user-account implementation; any future Telegram or other audio transport selects a voice provider separately.

The initial contract is an offline deterministic test of documented wire events and exact delegation routing, with no API credentials, real model calls, or paid fallback. Actual voice entitlement and billing are separate from use of a textual agent backend.

## Design

### Provider and authentication

- Examine the current broker, provider/session transport, config schema and routing ownership before introducing a new seam. Keep provider-specific event parsing and lifecycle in the adapter, and use the existing agent runtime for work. Do not revive deleted gateway voice-duplex APIs or create a second dispatcher.
- Use the documented [GPT-Live guide](https://developers.openai.com/api/docs/guides/live), [client delegation](https://developers.openai.com/api/docs/guides/live-delegation), and [primary WebSocket reference](https://developers.openai.com/api/reference/resources/live/primary-websocket). Hermes' public [voice mode](https://github.com/NousResearch/hermes-agent/blob/main/apps/docs/content/en/user-guide/features/voice-mode.md) is a useful architecture reference: native realtime voice, complex work dispatched to the existing backend agent. Its implementation is not evidence that a different application is authorized to use the same authentication path.
- Documented project API access and duration billing must be explicitly selected and approved separately from any backend model spend. [Sign in with ChatGPT](https://developers.openai.com/siwc/token-sharing-open-source) describes eligible textual inference and Codex use, not a confirmed subscription-entitled GPT-Live integration. Do not assume a ChatGPT subscription covers these voice calls. Until supported documentation explicitly permits it, subscription voice mode is unavailable and must fail closed. Never use undocumented endpoints, copy consumer session tokens, or silently switch to separately billed API usage.
- Start with a fake transport implementing the public primary WebSocket contract to exercise parsing and dispatch without credentials; evaluate documented WebRTC/media controls separately for real deployment. Avoid hard-coding a service limit that may change by model and API version. Keep the provider default-off and use secret references and generated configuration surfaces, never raw credentials in diagnostics or tests.

### Session, media, and delegation

- Reserve an immutable call generation before any credential resolution or provider connection. Track exact physical session and epoch separately from downstream call identity. Every admitted delegation, result, acknowledgement, output offer, interruption and close must be scoped to this generation. Stale tasks cannot write into a replacement call; ambiguous accepted writes are not replayed. Bound parser input, decoded audio, transcript fragments, delegation table, control/media queues and lifetimes.
- Initial test profile: documented 24 kHz mono PCM16-LE both directions; use exact frame validation and a bounded ingress/output path. Reject malformed or duplicate JSON keys, invalid base64, impossible timestamps and oversized inputs. Reuse broker media ownership, with exact local playback epoch, reset, bounded drop/expiry and no catch-up. Keep capture independent of playback.
- Provider transcript deltas are incremental observed fragments, not a guaranteed complete turn or exact spoken order. A native delegation event identifies the delegation and timing; derive the bounded task context from actual observed transcript and trusted current request. No manufactured task text, user identity or arbitrary tool authority.
- Create one ordinary backend agent work admission per exact delegation ID and call generation, dispatch through the actual ZeroClaw agent route with its normal tool approvals, and route only the resulting concise response to the exact live delegation using the documented commentary mechanism. Track matching client-event acknowledgements separately from what the user actually heard; represent unknown delivery honestly. Local cancellation and steering change task revision; an already executed backend action cannot be undone by cancel. Only verified progress may be shared, not private reasoning or secrets.
- Do not model GPT-Live events as Gemini-specific tool calls or assume Gemini turn-complete/interrupt semantics. The public WebSocket audio stream may lack reliable turn identity; if an interruption or reconnect cannot safely attribute old versus new output, discard/close the session conservatively instead of claiming physical playback recall or replaying work. Actual native media flushing, timing and resumption require live verification.

## Alternatives considered

- Keep Gemini only: minimal complexity but no alternate native speech provider.
- Reimplement agent loop inside voice transport: duplicates permissions, memory and dispatch and risks divergence; rejected.
- Raw shell/CLI calls to a different assistant: lose exact session ownership, causal native delegation, and tool approval routing; rejected as the main integration.
- WebRTC first: attractive for supported realtime media, but heavier than an offline public WebSocket wire contract for the initial engineering checkpoint. Choose a real transport only after supported-auth and lifecycle review.
- Direct consumer subscription endpoint reuse: not an authorized or documented implementation path; rejected.

## Non-goals

No Telegram integration dependency, new agent or tool orchestration system, automatic account enrollment, consumer-session scraping, unsupported subscription auth, hidden model fallback, unapproved spending, UI overhaul, promise of complete transcripts, or physical barge-in guarantee from fake tests.

## Risks and mitigations

- **Authentication and cost:** fail closed when entitlement is unknown; separate opt-in authorization and cost controls for project API. No API calls in ordinary tests or default behavior.
- **Replay and stale replies:** exact generation/session/delegation/revision; one-use admission; matching ACK acceptance only; no replay on interruption, reconnect or unknown transport state.
- **Prompt injection and data:** existing runtime tool policy and sender identity own authorization. Bound transcript and result sizes; no secrets, real identities, raw voice data or private reasoning in logs or fixtures. Provider transfer needs explicit consent at the relevant boundary.
- **Transport/model evolution:** validate pinned documented event shapes, explicit unsupported-state errors, independent contract tests; keep existing Gemini tests/behavior unchanged.
- **Rollback:** feature disabled by default. Switch to existing configured Gemini path intentionally; do not silently fall back. Revert the provider feature commits if needed; no breaking shared history/config migration in the first slice.

## Rollout and evidence

1. Offline provider contract: actual fake setup, mic wire, bounded transcript/delegation parsing, duplicate/stale/oversize/rejected inputs, one exact result and ACK, output, cancellation and no implicit billing. No registered live route.
2. Real ZeroClaw broker integration with deterministic fake transport and actual dispatcher/fake model, exact history and scoped reply, causal provider output after actual response wire; session expiry, queue pressure, old-generation and cancellation/ACK unknown negatives. Test feature disabled and existing Gemini regression.
3. Review configuration, permissions, routing ownership, transport selection and rollback. Only if documented auth supports the selected mode and user explicitly approves real cost/access, conduct a bounded live call. Explicitly verify billing/entitlement, real media, tool delegation and interruption with actual user-boundary evidence.
4. Use [contribution rules](../how-to.md), focused regression and required exact-head CI, locked minimal app check, fmt/clippy, docs/link checks and privacy scan. Do not claim historical offline prototype tests as evidence on recreated code. Separate PRs for provider contract, integration and any new project-level capability; no unrelated Telegram changes.

## Offline contract checkpoint

The test-only module `crates/zeroclaw-channels/src/speech_to_speech/gpt_live_contract.rs`
owns the documented primary-WebSocket startup, resolved audio/model/delegation
profile checks (including expiry, explicit store=false, terminal active snapshot,
known close reason and nonnegative whole-second usage), bounded JSON/transcript/PCM
decoding, call/session/delegation
correlation, exact commentary acknowledgement and local cancellation. Client
delegations must not reference a Responses response or video frames. The
fixture exercises causal microphone-command, transcript, delegation, result,
acknowledgement and output events. It has no socket or authentication capability.
Neither subscription voice nor paid API mode is selectable here.

The current Gemini broker is unchanged. The next separate integration uses a
real channel dispatcher with fake transport and model, and requires exact
`SendMessage::in_reply_to` correlation in addition to the stable call reply
target. The provider contract alone does not prove dispatcher admission,
transport writes, continuous media pacing, real transcript completeness, or
physical playback. The byte/count caps are intentionally conservative local
fixture limits, not advertised provider limits or production tuning.

## Offline channel/dispatcher checkpoint (G2)

The test-only sibling `speech_to_speech/gpt_live_call.rs` consumes the G1
protocol through a bounded in-process wire. One owner, one call generation and
one delegation are admitted; actual `Channel::admit_inbound`,
`inbound_runtime_bound` and `send_final` enforce exact message, owner, history
and reply correlation. Runtime binding uses the ingress receipt's projected
route identity, not its deliberately empty body. Later hook-transformed content
and IDs are not validated by that receipt; this checkpoint uses no hooks.
The real dispatcher test uses a configured synthetic
owner and a fake model, not a second agent runtime. Provider transcript fragments
are quoted as untrusted ordinary message content, not interpreted as controls.
There is no registered network or production channel, authorization flow,
billing, account connection, native PCM sink, reconnection or paid fallback.

Wire queue acceptance is not socket write confirmation. A matching Live
commentary ACK means timeline acceptance, not playback. Saturated transport,
deadline, cancellation, revocation and unconfirmed reply terminate the
synthetic call without replay. Graceful close discards unclaimed queued media;
it does not recall media already handed to an output consumer. The incoming
raw-size check is at dequeue because this is a trusted fixture producer; a
real transport must cap messages before allocation/enqueue. Expiry is bounded by a fixture-injected trusted
Unix clock and monotonic local deadline; future real adapters must provide
actual trusted local time. Previously admitted runtime work is not magically
recalled by closing a voice session. Same-call dispatcher history is tested;
this is not a durable shared Telegram/text archive or a claim of complete
transcripts. Late fragments beyond the previous delegation timeline boundary
are not used to retroactively reconstruct earlier prompts.

## Production configuration capability (G3)

The existing `SpeechToSpeechConfig.backend` now recognizes `gpt_live`.
The default remains Gemini. GPT Live requires an explicit authorization
selection; `chat_gpt_plan` is recognized only to report unsupported public API
authorization, with no token interchange. Project API eligibility requires
`gpt_live_auth = "project_api"`, `gpt_live_allow_paid_project_api = true`,
a configured project key and the exact pinned `gpt-live-1.2` native audio
profile. Eligibility does not prove key validity or permission to use it.
The production `ProjectApiHandshake` supplies the fixed documented endpoint,
a sensitive authorization header and the message bound for a future trusted
transport; it performs no socket operation. Neither mode registers a live
channel until transport and account/call authority have been reviewed.
An explicit GPT Live alias never falls back to Gemini. There are no separate
subscription tokens, automatic retries or paid fallback configuration.

## Exact speech alias routing (G4)

A speech broker message requires the canonical channel name and nonempty
configured alias, resolving to an exact handle of the same name and alias.
Dot-qualified composite registry keys and colon-qualified room names are
not inbound channel names. A missing, malformed, or unowned voice route is
rejected by the dispatcher
before admission, approval gates, hooks, or model execution, including the
legacy single-agent context. Other channel families retain their existing
lookup semantics. This is an ingress routing guard, not proof of post-hook
message identity, call authority, or a live GPT Live route.

TDD regression-only checkpoint on base `59740c2`: the two new alias routing
and actual dispatcher tests failed as expected; 19 existing tests passed.
A second regression-only checkpoint retaining the first fix exposed the
dot-qualified bypass: all 21 prior tests passed, exactly the two new
dot-qualified lookup/dispatcher tests failed as expected. The final guard
reserves both qualifier forms. No live provider or credentials were involved.

## Bounded public project API WebSocket proof (G5)

The original test-only proof used an explicitly eligible synthetic project API
handshake and fixed public TLS WebSocket request, without submitting it.
The original dev-only WebSocket dependency fixtures enforced
256 KiB frame and message bounds before accepting payloads, then only accept
bounded text. G1 remains responsible for validating JSON and interpreting
protocol events. The test socket owner drops its stream on errors, timeout
or polled-operation cancellation; partial writes are not reused or replayed.
Transport write completion is not commentary acceptance or playback.

The original offline raw-duplex fixtures exercised actual RFC6455 frame exchange,
early oversized-header rejection, aggregate fragmented input, binary/closed
frames, ping handling and partial-write/read cancellation. First RED on
base ee3cc0f: 23 prior tests passed and four new transport tests failed the
intentionally unimplemented test-only scaffold as expected.

Independent dependency review blocked a production connector: pinned
tungstenite 0.29 handshake/client.rs logs serialized request bytes at TRACE
(including Authorization despite a sensitive-header marker); frame/mod.rs
and protocol/mod.rs can log frame payloads/close reasons, and
tokio-tungstenite lib.rs logs raw errors. Global or temporary log-level
changes are not a safety boundary. Production code therefore retains the
nonconnecting G3 descriptor; a compile-fail API check guards against exposing
an unaudited connector. The original unsafe socket fixture has been retired in favor of the guarded
tokio-websockets proof below, with no additional production WebSocket feature
or credential path. No real project
API connection, authentication or charges were attempted.

Before GPT-Live call-driver integration, select or audit a nonlogging TLS/RFC6455
transport which protects credentials, provider audio/text and errors even
under verbose runtime logging. The driver must preserve full duplex without
cancelling a pending read merely to process outgoing commands: the fixture
adapter intentionally treats operation cancellation as terminal. Call
authorization, exact generation/receipt binding, media pacing and actual
live validation remain separate from this offline transport proof.

## Bounded strict upgrade guard (G6a)

The pinned alternative tokio-websockets 0.13.3 was inspected against its
Cargo.lock package checksum. It has no direct logging calls or logging
dependency, checks individual frame length before allocation and aggregate
continuation length before append, and performs one connection without
redirect. However, its HTTP response decoder has no cumulative byte cap
and does not validate several necessary upgrade response headers. The
initial guard is therefore an offline fixture only.

BoundedUpgradeIo retains at most 16 KiB of upgrade input before exposing
any bytes to the downstream decoder, using a fixed 4 KiB read scratch.
It requires HTTP/1.1 status 101, CRLF (no folded headers), exactly one
valid Upgrade, Connection and canonical 20-byte accept value, and rejects
unrequested protocol/extensions and content/transfer framing. It does
not prove the nonce challenge: the subsequent audited WebSocket handshake
must independently compare the actual nonce-derived accept hash (including
a wrong-nonce regression). Bytes after the header delimiter are preserved;
a limit/protocol/truncated-EOF fault drops the underlying stream, with no
subsequent read/write/flush. A trusted caller must enforce an absolute
handshake deadline. No actual network connector or credential-bearing
stream is enabled.

TDD on base b354850: 29 existing tests passed and four new guard
tests failed as expected under the pass-through scaffold. The corrected
test-only guard preserves these assertions and adds a positive exact-byte
limit and request/read-ahead test. The production logging blocker remains
until the pinned replacement, guarded TLS handshake, sentinel capture and
concurrent media driver are independently validated.

## Guarded WebSocket transport consolidation

The offline actual nonce and synthetic TLS tests use a single exclusive
tokio-websockets stream owner with bounded text, frame and aggregate-message
length, sanitized transport failures and terminal operation cancellation.
The original tungstenite fixture is removed. Unique oversize-header, fragment,
binary, ping/close and partial-operation cancellation checks target the same
guarded implementation; shared tungstenite dependencies used by unrelated
channels are not changed. The cryptographic client RNG uses the locked rand
backend. This wiring is still test-only and does not authorize or activate
project API or subscription voice.

## Owned Gemini media boundary

An explicitly admitted transport may create an immutable owned Gemini channel
handle and register that exact instance with its dispatcher owner. The existing
broker loop accepts a single-connection Gemini Session, admits one exact
consultation receipt, and relays only the matching settled response. Capture
is 20 ms mono PCM16 at 16 kHz; output is pulled as 20 ms mono PCM16 at 24 kHz.
The bounded capture queue rejects expired or revoked frames at the provider
write boundary; playback is cleared on interruption, termination, revocation or
a stalled consumer. A bounded future playout queue is not a total response or
call-duration limit. No automatic provider reconnect is enabled for this path.
Queued final replies and tool acknowledgements check the exact owner token and
deadline at write claim; cancellation cannot retract already offered writes or
samples handed to native code. Transport admission, resampling and native
callback ownership remain with the caller. Legacy configured Gemini listeners
remain parked; GPT-Live and Grok are not registered automatically.

The real dispatcher and Gemini Session are exercised with a synthetic provider
transport and simulated PCM endpoint; exact-head compile/test outcomes, native
media interoperability, physical interruption and real authorized provider
connectivity require separate evidence.

## Open decisions before upstream submission

- Supported real voice authorization and billing path, including whether official subscription entitlement becomes available.
- Exact transport/provider-neutral contract accepted by maintainers; use existing architecture when possible.
- Session resumption, transcript semantics and safe playback reset under actual provider behavior.
- Real cost, latency and compatibility evidence on the selected supported model and endpoint.

Drafted with AI assistance; no maintainer review or upstream ratification is implied. A sponsoring contributor must review the final issue/PR and evidence before submission.

## Grok Voice offline protocol experiment

The third speech provider is an independent wire adapter behind the existing
broker boundary. Gemini and Grok use the same two broker function declarations;
GPT Live uses its separate native client-delegation protocol. No model receives
the agent's raw tool registry. Duplicate-key JSON decoding is shared between
the two offline JSON contract fixtures, but provider event/state semantics remain
separate.

The Grok experiment pins the documented `grok-voice-3.0` model and represents
PCM16 JSON audio (16 kHz input, 24 kHz output), session setup, one outstanding
consult, result handoff and a single continuation only after matching response
completion and local playback drain from the same local generation. Invalid
inbound events, including overlapping calls, unknown or retired call identifiers,
malformed or oversized payloads, and invalid response state, close the fixture
rather than continuing or replaying work. Stale local completion, output-handoff
or playback-drain callbacks are rejected without changing a valid active
replacement generation.
The fixture deliberately requires explicit response and event identifiers and
exact setup echo; the public guide's tool example does not show all such fields,
so actual endpoint compatibility is not yet established. Interruption recovery,
multi-tool batches, actual audio-device integration and transport are deferred.

The public [Grok speech guide](https://docs.grok.com/developers/model-capabilities/audio/speech-to-speech)
and [Voice API](https://docs.grok.com/developers/rest-api-reference/inference/voice#realtime)
describe API-key or short-lived client-token authentication. The opt-in
`grok-subscription-ws` feature implements a bounded WebSocket transport and
one-shot credential mint using only an explicitly selected managed xAI OAuth
profile. Actual voice entitlement under that grant is not established; refusal
fails closed, with no API-key fallback or credential migration. Production
route registration and the physical playback-drain boundary remain separate.
Synthetic output handoff is not actual provider delivery evidence.

## Experimental subscription peer boundary

The opt-in `gpt-subscription-rtc` build feature adds an actual WebRTC peer
with Opus audio (16 kHz capture, 24 kHz playback), a bounded ordered data
channel and the native frameless client-delegation dialect. The externally
admitted call uses the same owned broker and canonical ZeroClaw dispatcher.
One generation owns the peer and provider writes; cancellation ends the
peer and ambiguous writes are not replayed. Local peer tests are not proof
of provider entitlement, usage accounting, or physical-device interruption.

The provider connector accepts a single independently entitled SDP exchange
from its trusted caller. There is no registered standalone subscription login
or automatic network activation. The existing `openai-codex` OAuth profile
is not itself evidence of a voice grant. The official open-source
[Sign in with ChatGPT preview](https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations)
does not support audio input. The public Codex managed-client voice
implementation belongs to Codex's own authenticated product/thread lifecycle;
it is not an independently authorized ZeroClaw voice grant. The open
[Codex issue #53003](https://github.com/openai/codex/issues/53003) reports
a third-party app-owned plan token that succeeds for text but is denied for
Live WebRTC. Therefore the standalone subscription route remains blocked
on an eligible grant interface, not on the media transport. No copied
credentials, Codex product impersonation, undocumented token exchange,
API key fallback or separate billed request is used.
