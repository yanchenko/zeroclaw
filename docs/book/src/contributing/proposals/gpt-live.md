# Proposal: GPT-Live speech provider with native client delegation

**Status:** Draft for design review and experiments in a fork; not accepted upstream.
**Related:** [#8780](https://github.com/zeroclaw-labs/zeroclaw/issues/8780), [#10406](https://github.com/zeroclaw-labs/zeroclaw/issues/10406), [#7943](https://github.com/zeroclaw-labs/zeroclaw/issues/7943), [#7944](https://github.com/zeroclaw-labs/zeroclaw/issues/7944).
**RFC trigger:** Provider-neutral realtime voice lifecycle changes may require a durable cross-subsystem contract; ordinary provider additions can follow the [RFC process](../rfcs.md).

## Problem and proposal

Keep a realtime speech broker separate from the existing agent runtime while
allowing multiple native audio providers. Preserve the Gemini default, agent
memory, tools, permissions, and Channel/dispatcher ownership. A voice model
must not gain the agent's raw tool registry or create a second agent loop.
The transport that admits the call is independent of provider selection.

## Experimental implementation

The owned broker in `speech_to_speech.rs` reserves one exact registered
listener and call generation, and uses bounded, provider-neutral media and
delegation receipts. Capture is mono PCM16 at 16 kHz in 20 ms frames; playback
is mono PCM16 at 24 kHz in 20 ms frames. The source timestamp limits capture
age through assembly and provider write, and interrupt, teardown or authority
loss invalidates queued work. Cancellation cannot retract a write already
offered or samples already handed to the audio device.

- Gemini retains the existing single-connection Session and its two broker
  functions, `consult_agent` and `end_session`.
- The opt-in `gpt-subscription-rtc` feature implements an actual WebRTC peer
  with Opus audio and bounded ordered data channel. Native frameless
  client-delegation uses observed input transcript items, never provider-
  generated handoff text as user authority. The exact settled reply becomes
  a `delegation.context.append` for that delegation, not a Gemini tool call.
- Grok is an independent opt-in `grok-subscription-ws` provider. Its
  `grok-voice-3.0` protocol uses PCM JSON and the same two broker functions
  as Gemini. A response continuation requires exact local native consumption,
  not simply a drained application queue or proof of remote playback.

Every delegation is bound to the current owner, session, exact receipt,
runtime history and reply target. A repeated provider delegation ID cannot
execute twice within a call. A replacement call does not inherit an old
call's pending receipt or write. No automatic reconnect or fallback provider
is introduced. Unknown send outcomes are not replayed; backend action
cancellation cannot undo an already executed action.

### Authorization and billing

The public [GPT Live guide](https://developers.openai.com/api/docs/guides/live)
and [client delegation guide](https://developers.openai.com/api/docs/guides/live-delegation)
describe a documented project API. The initial offline project-WebSocket
prototype was removed after transferring its relevant security and routing
regressions to the actual managed peer and owned broker. The schema retains
the original provider eligibility options for compatibility; neither a
configured project API key nor a standalone subscription selection activates
a project transport.

The managed-account foreground experiment uses an explicitly selected existing
local `openai-codex` profile, exact eligible subscription configuration and
a fresh bounded SDP exchange per separately admitted call. Refusal fails
closed, without imported CLI/consumer credentials, API key fallback or
automatic retry. The public [Sign in with ChatGPT preview](https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations)
does not establish generic audio entitlement. Successful experimental calls
in a consenting owner's environment do not establish public support,
subscription inclusion for other accounts, or provider billing guarantees.
Standalone voice aliases remain parked until a transport owns the call.

The [Grok speech guide](https://docs.grok.com/developers/model-capabilities/audio/speech-to-speech)
documents API-key or ephemeral client-token access. The experimental connector
selects only an exact managed xAI OAuth profile and requires explicit local
entitlement attestation before activation. Provider refusal does not authorize
another credential or fallback. Actual Grok subscription entitlement and live
endpoint behavior have not been independently established.

### Bounded transport and privacy

The Grok transport uses a shared strict `websocket_upgrade_guard.rs` guard before
the WebSocket decoder: a 16 KiB header cap, HTTP/1.1 101, canonical required
headers and no unsolicited extensions or framing. The downstream dependency
checks actual nonce-derived acceptance. A bounded handshake deadline and bounded
frame/aggregate-message input protect the active connection. The driver
does not replay uncertain writes.

The managed GPT peer and Grok protocol share duplicate-key JSON decoding;
provider-specific event semantics remain separate. Bounded transcript,
identifier, reply and queue limits are local safety limits, not provider
service limits. Logs must not contain credentials, transcripts, raw audio,
provider identifiers or arbitrary provider errors.

## Verification and rollout

- Actual registered owned broker and canonical dispatcher tests cover strict
  owner routing before hooks, rewritten IDs/aliases, revocation after
  admission, two consultations in one history, exact replies, replay and stale
  call generations. Gemini and ordinary-channel hook coverage is retained.
- The actual managed frameless protocol tests exercise observed-only
  delegation, duplicate JSON/identity, aggregate text bounds, overlapping
  delegations and UTF-8 safe output chunks. Local WebRTC/media tests separately
  validate peer behavior.
- Actual GrokSession in-memory TLS/WebSocket tests use synthetic credentials
  and audio. They verify trusted host certificates, actual nonce validation,
  malformed and oversized upgrades, frame and aggregate bounds, control
  frames, write/read cancellation and TRACE confidentiality. These tests do not
  open an external network connection.
- Native fixtures and targeted consenting-owner calls are separate evidence;
  physical hearing, complete transcripts, guaranteed latency and general
  subscription entitlement are not established by synthetic tests.

Keep default-off configuration and no implicit downgrade. Before upstream
submission, use the [contribution rules](../how-to.md), independent review and
exact-head compile/test/CI evidence. Agreement on supported authorization,
cost, native distribution/license constraints and provider behavior is still
required. No upstream acceptance is implied.

## Alternatives

Keep Gemini only; duplicate the agent loop in a voice adapter; use a separate
project-paid API; or invoke another assistant by shell/CLI. The duplicate
runtime and shell routes lose existing ownership, permissions and exact
receipt correlation. The explicitly opted-in native provider adapter is the
current experimental design; a paid project transport is outside this slice.
