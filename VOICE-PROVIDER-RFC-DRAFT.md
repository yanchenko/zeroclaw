# RFC: Extensible speech-to-speech providers and owned media sessions

> **Working draft — fork review only; not accepted upstream.** Drafted with AI assistance. The human sponsor must confirm responsibility for the proposal and its review before it is filed upstream.

### Which RFC trigger does this meet?

A cross-cutting change to the ownership contract between the existing speech-to-speech broker, providers, runtime dispatch and media-owning channels. Individual provider/channel additions and bounded bug fixes are ordinary PRs. If Core considers this a bounded extension, continue as an ordinary design issue.

### Problem

[Accepted RFC #8780](https://github.com/zeroclaw-labs/zeroclaw/issues/8780) and [implementation tracker #10406](https://github.com/zeroclaw-labs/zeroclaw/issues/10406) define Gemini Live as an optional speech-to-speech broker. The realtime model conducts the audio conversation; the normal ZeroClaw agent retains tools, policy, approvals, identity and memory. That decision deferred a general multi-backend abstraction until there is a second real backend. Its historical reference to OpenAI Realtime is context, not the proposed OpenAI wire contract.

Two concrete use cases motivate the next step:

- An operator should be able to choose Gemini Live, OpenAI GPT-Live, or Grok Voice for a continuous audio conversation with the same ZeroClaw agent, without replacing the agent or configuring the same provider separately for every audio transport.
- A verified user should be able to call a configured ordinary Telegram Account, have a realtime voice conversation, and consult the same agent that handles their text messages. A native telephone call needs independent admission, signaling and media ownership. Telegram Bot API voice notes and their STT/TTS path are not telephone calls.

Today the standalone broker is not connected to a user-facing audio transport. Adding each new provider inside a Telegram-specific native host would entangle provider protocols and credentials with Telegram consent and call lifecycle. Reimplementing the broker for each provider or channel risks diverging tool policy, routing, history, cancellation and billing semantics.

The fork has experimental owned-media clients and working provider candidates, but these are not evidence of upstream acceptance or a tested integrated product. The purpose of this RFC is to decide which shared contract deserves to exist and which implementation must remain provider- or transport-specific.

### Proposal

Extend the existing speech-to-speech broker instead of creating another agent runtime:

1. Establish an owned, transport-neutral, bounded PCM media session that an independently admitted host can attach to the broker.
2. Add a named speech-to-speech provider configuration namespace using ZeroClaw's typed provider references and protected secret storage. A profile configures a provider; it does not enable a channel or authorize a call.
3. Add OpenAI GPT-Live and xAI Grok Voice official API-key backends one at a time. Introduce a common owned-session supervisor and neutral write-admission primitive only with a real second backend. Do not expose unsupported choices.
4. Evaluate optional subscription-connected modes separately, after the official API paths; each must have an explicit and supported authentication contract.
5. Bind the ordinary Telegram Account call transport to one selected named provider in a subsequent, independently reviewed channel integration. Text-only Account operation and Telegram Bot behavior remain independent of voice activation.

None of these changes grants the realtime model direct access to the ZeroClaw tool registry, creates a new kind of agent turn, or replaces the existing cascaded voice interfaces.

### Design sketch

```text
Admitted host (e.g. Telegram Account native call, later)
  owns capture/playback, peer identity, consent and call lease
       |
       | bounded PCM + exact revocable media ownership
       v
Existing speech-to-speech broker
  selected typed provider profile -> provider-specific realtime session
  consult_agent(prompt) -> standard ZeroClaw channel dispatch
  end_session          -> session control
       |
       v
Existing bound agent: policy, tools, approvals, session/history and reply
```

**Media ownership.** An independently admitted host supplies bounded audio endpoints and an opaque, nonforgeable ownership receipt bound to the specific call and its cancellation. Registration and attachment are exact to the owner and call generation; freshness is checked at the side-effect boundary, not just when queuing work. A stale close, answer or frame cannot affect a replacement session. Authoritative manual stop, model-initiated end-session control, idle timeout, provider disconnect and authorization revocation close owned media and cancel its admitted consult; uncertain writes are not replayed. Test backpressure, bounded shutdown, interruption and provider-native turn-taking. Cancellation cannot undo committed effects. Preserve existing standalone Gemini reconnect/resumption behavior on its legacy path.

**Broker and runtime.** Retain the accepted semantic boundary: `consult_agent` (ordinary agent turn) and `end_session` (session control) are the only bridge operations. Providers express these through their supported native protocol, not necessarily literal function calls. Reuse standard dispatch, approvals, tools and exact transcript/session linkage through the bound agent's existing history policy. Reuse session-active open/close privacy events; do not conflate history across Telegram peers or create a new store. The registered channel/profile, identity and recipient remain authoritative after supported inbound transformations; missing or mismatched ownership fails closed instead of choosing a default agent. A result returns only to the exact live call. Keep broker persona resolution independent of the agent's instructions.

**Shared supervisor, provider adapters.** The second working backend must establish the genuinely shared owned-media supervisor: normalize provider lifecycle, audio/transcript, delegation and terminal events; manage shared ownership, write freshness, cancellation and exact replies once. Shared PCM packets and the admission primitive must not import Gemini-specific types. The dependency direction is host admission → neutral broker/supervisor → provider adapter; adapters consume opaque neutral receipts, cancellation and media primitives, never Telegram grants or another provider's internals. Keep legacy Gemini reconnecting behavior separate from this one-shot owned path. Individual adapters own authorization, session setup, wire messages, codec/rate conversion and provider-specific event/capability mapping, not duplicate supervisor/dispatch loops.

**Provider configuration.** Follow the model/TTS/transcription named-provider convention. Add **Speech-to-Speech Providers** in the existing configuration renderer; expose family-specific settings only when implemented and validated. For example, the proposed Gemini slice uses:

```toml
[providers.speech_to_speech.gemini_live.personal]
api_key = "YOUR_GEMINI_KEY"
model_kind = "native_audio"
# Optional model, voice, temperature; language for half-cascade only.
```

A trusted host resolves the typed reference `gemini_live.personal`; invalid aliases, missing credentials, disabled features or unavailable backend capabilities produce actionable errors before media/network use. Existing `channels.speech_to_speech.<alias>` remains supported. Do not silently migrate or delete legacy configurations. Reuse existing encrypted secret handling, schema validation, environment overrides and redaction. A provider reference is not a permission grant. Keep the configured endpoint, credential mode, proxy and TLS policy exact: if a transport cannot honor an applicable proxy policy, fail closed and document the limitation. Provider selection in Telegram is a reference, not a duplicate credential form.

**Authorization and credential modes.** Start with explicitly provisioned official API credentials for the named provider. A subscription/OAuth profile is a different mode: use it only when the supported authentication, protocol, entitlement and maintenance contract has been established. A subscription login is not proof that GPT-Live or another provider's audio API is included. Never silently fall back to an API key, another profile or another provider after an authentication, quota or connection failure. Distinguish official public API support from experimental or unsupported consumer-product integrations; omit the latter if permission, stable service interfaces or maintenance cannot be established.

**Telegram boundary.** Native ordinary-account signaling, peer verification, call consent, TDLib/tgcalls, media conversion and call teardown belong to the Telegram adapter, not to the providers. Admission of a verified private call and the exact selected profile must precede provider setup; recheck the live grant at handoff and cancel when it is withdrawn. Initially keep an explicit default-off Voice capability separate from Chat, including independent enrollment and runtime binding. A user should be able to send text without configuring or granting voice. Calls from other peers, group calls, video, and voice-control expansion are out of scope for the first integration.

### First implementation proposed for Core review

Retain the independent Gemini correctness work where it has value on the current upstream contract, and review the owned-media increment driven by concrete host use. The first backend-generalization PR must include a real OpenAI GPT-Live API-key adapter and a working production dispatch fixture; no provider-less abstraction PR is required. If Core prefers, keep the initial Gemini work within #8780/#10406 and review only the shared extension here.

The following order is a proposed review series, not a requirement that every stage be one PR. Existing fork PRs are reference implementations, not upstream approval. The full source inventory and exact-head CI ledger live in the [voice roadmap](https://github.com/yanchenko/zeroclaw/blob/tracking/telegram-feature-parity/VOICE-PROVIDER-ROADMAP.md) and [Telegram feature parity](https://github.com/yanchenko/zeroclaw/blob/tracking/telegram-feature-parity/TELEGRAM-FEATURE-PARITY.md).

| Phase | Scope / dependency | Current fork evidence and exit condition |
|---|---|---|
| 1 | Gemini attachment/lifecycle hardening | [#23](https://github.com/yanchenko/zeroclaw/pull/23). Prevent an earlier detached or cancelled call affecting a subsequent call, including delayed cleanup under backpressure. Current upstream transport is inert; rapid successive native Telegram calls are the motivating reachable case. Scoped green recorded; [test-only RED #109](https://github.com/yanchenko/zeroclaw/pull/109) must independently confirm the baseline failure. No live upstream incident is claimed. |
| 2 | Owned Gemini connection, bounded host PCM and exact broker routing; on 1 | Draft [#110](https://github.com/yanchenko/zeroclaw/pull/110) at [`79933f08`](https://github.com/yanchenko/zeroclaw/commit/79933f08dc0ebddbafbd60c6dea34de4f0fb99a2), with source from [#22](https://github.com/yanchenko/zeroclaw/pull/22), [#27](https://github.com/yanchenko/zeroclaw/pull/27), [#26](https://github.com/yanchenko/zeroclaw/pull/26). One admitted host session can delegate and receive an exact reply using Gemini; cancellation reaches the admitted in-flight turn. [#26](https://github.com/yanchenko/zeroclaw/pull/26) is folded into this boundary rather than presented as an independently proven user-facing misroute. Exact route and supported hook mutation tests; exact-head CI pending. |
| 3 | Named Gemini configuration wired to actual host consumer; on 2 | Draft [#111](https://github.com/yanchenko/zeroclaw/pull/111), base #110, head [`29a091ad`](https://github.com/yanchenko/zeroclaw/commit/29a091ad610533f4a45508ab06b3e54ae9bf0e20) (CI pending), source from [#41](https://github.com/yanchenko/zeroclaw/pull/41). Only Gemini is selectable; config/secret round trip and real broker/host fixture, not a standalone microphone feature. |
| 4 | OpenAI GPT-Live official API path; on 3 | Source from [#36](https://github.com/yanchenko/zeroclaw/pull/36), [#37](https://github.com/yanchenko/zeroclaw/pull/37), [#38](https://github.com/yanchenko/zeroclaw/pull/38) and provider-only part of [#88](https://github.com/yanchenko/zeroclaw/pull/88). Demonstrate the second backend with a neutral admission primitive and one shared owned-session supervisor, while preserving provider wire/codec differences. |
| 5 | Grok Voice official API path; on 4 | Source from [#40](https://github.com/yanchenko/zeroclaw/pull/40), [#42](https://github.com/yanchenko/zeroclaw/pull/42) and provider-only part of [#87](https://github.com/yanchenko/zeroclaw/pull/87). Reuse the established broker while preserving xAI-specific wire, format and authentication behavior. |
| 6–7 | Optional OpenAI and Grok subscription-connected modes | Source candidates [#38](https://github.com/yanchenko/zeroclaw/pull/38), [#70](https://github.com/yanchenko/zeroclaw/pull/70), [#78](https://github.com/yanchenko/zeroclaw/pull/78) and [#42](https://github.com/yanchenko/zeroclaw/pull/42), [#78](https://github.com/yanchenko/zeroclaw/pull/78). Separate admission decisions and validation for each; no assumption of official support, billing equivalence, entitlement or automatic fallback. These are not prerequisites for official API operation. |
| 8+ | Telegram Account call binding, after the applicable provider slices | Native call admission/signaling [#43](https://github.com/yanchenko/zeroclaw/pull/43), [#44](https://github.com/yanchenko/zeroclaw/pull/44), media [#46](https://github.com/yanchenko/zeroclaw/pull/46) (superseding [#45](https://github.com/yanchenko/zeroclaw/pull/45)), native call route/profile and consent [#48](https://github.com/yanchenko/zeroclaw/pull/48), [#53](https://github.com/yanchenko/zeroclaw/pull/53), [#78](https://github.com/yanchenko/zeroclaw/pull/78) plus native-only parts of [#87](https://github.com/yanchenko/zeroclaw/pull/87), [#88](https://github.com/yanchenko/zeroclaw/pull/88). Rebase and validate on provider-only ancestry. Owner outgoing calls ([#47](https://github.com/yanchenko/zeroclaw/pull/47)), context during calls, transcripts and optional recap remain separately reviewable. |

Retain legacy fork source references and dependent branches until reviewed replacement trees, applicable CI, and downstream dependencies are verified. No need to import the entire historical prototype or submit a large mixed stack. Fork-specific CI infrastructure is not a product dependency.

### Backend hypotheses and validation plan

| Backend | Proposed supported scope | Evidence required before acceptance |
|---|---|---|
| Gemini Live | Current broker and owned connection, named Gemini config, existing model-kind behavior. | Existing regression suite; two named profiles with exact selected setup; real broker/host PCM fixture; verify prior standalone behavior, wire setup and cancellation. |
| OpenAI GPT-Live | Official API-key path, WebRTC `POST /v1/live/sessions`, with client delegation to the existing agent. | Fake-wire session setup/SDP, delegation/transcript context, audio and termination/cancellation; production dispatch and mode rejection; separately authorized live-call validation before claiming parity. |
| Grok Voice | Explicit bearer API-key [speech-to-speech WebSocket](https://docs.grok.com/developers/model-capabilities/audio/speech-to-speech). | Same semantic scenarios on its actual wire adapter; PCM conversion, tracked playback/consumption, disconnect and late events. Revalidate #87's endpoint/model alias and supported settings against current docs before exposing them; independently authorized live call before claiming parity. |
| Subscription modes | Optional, separately scoped; only if legitimate, supported and maintainable. | Provider documentation or confirmed authorization/entitlement basis, protocol stability and licensing review, explicit billing mode, expired/revoked authorization, no paid fallback, separately authorized live tests. |

The official OpenAI contract is [Live session creation](https://developers.openai.com/api/reference/resources/live/methods/create), [GPT-Live client delegation](https://developers.openai.com/api/docs/guides/live-delegation?delegation-mode=client) and [session lifecycle](https://developers.openai.com/api/docs/guides/live-conversations), not the older Realtime API. Select client delegation, not a provider-managed Responses backend. Native `session.delegation.created` carries an ID/timestamp but not task text; correlate it to observed transcript and authorized application context. The adapter maps logical consult/end authority to provider-native messages, including `session.close` and terminal confirmation or bounded failure, without inventing Gemini function calls. Recheck the exact provider protocol and eligibility before submission. Grok's current example uses `wss://api.grok.com/v1/realtime?model=grok-voice-latest`; treat this as a protocol reference, not a fixed forever endpoint or a claim about subscription access.

Share semantic scenarios where behavior is identical; retain protocol-specific tests for wire formats, handoffs and side effects. Use production dispatcher, actual adapter paths and fake provider/media endpoints to exercise admission, routing, cancellation, replacement, backpressure and error handling without external credentials. Negative regressions must represent reachable contract/state transitions; synthetic malformed input tests are useful only where they exercise a real decoding or admission boundary. Confirm failing baseline and passing corrected tests for material regressions. Build with relevant features enabled and disabled; run scoped and applicable full hosted CI on exact reviewed commits before upstream submission. Mocked wire/CI success alone does not demonstrate a provider entitlement, live call, hearing or product readiness. Record those gaps instead of extrapolating from an old prototype.

### Alternatives considered

- **Separate broker/channel per provider:** quicker for an isolated demo but duplicates ownership, dispatch/reply, persona and cancellation logic, and ties settings to the caller transport.
- **Provider transport inside Telegram Account:** makes the first use case work but couples provider review to TDLib/tgcalls and forces future media hosts to extract the same boundary again.
- **Reuse `voicehost` as the realtime provider layer:** [#7943](https://github.com/zeroclaw-labs/zeroclaw/issues/7943) is a sibling contract for an external host that owns ASR/TTS/audio while ZeroClaw handles text; it does not preserve native audio-to-audio provider turn-taking. Likewise [#7944](https://github.com/zeroclaw-labs/zeroclaw/issues/7944) tracks satellite/browser clients, not this provider boundary.
- **Unify STT/TTS and realtime providers under a speculative generic voice API now:** deferred. Cascaded voice and realtime native voice have different capabilities and lifecycle; first share only the contract required by real backends.
- **Only support Gemini:** valid baseline if there is no second backend evidence, but it does not meet the operator's provider-choice use case. Keep the Gemini-only implementation compatible and defer extension if the second backend cannot satisfy the shared contract.

### Non-goals

- A browser, local microphone or satellite client, wake-word engine, new voicehost protocol, plugin/WIT streaming architecture, direct realtime-model tools, provider-managed Responses backend, or another agent runtime.
- General Telegram feature parity, group/video calls, Bot API ordinary-account calls, new broad provider entitlement grants or automatic paid fallback.
- Mandatory new transcript persistence, a transcript database, post-call summaries or unrelated channel/UI redesign. These can have separate requirements and consent.
- Uniform provider capabilities, model defaults, voice catalogs, pricing, latency or subscription availability where the providers differ.

### Risks and mitigations

| Risk | Mitigation |
|---|---|
| Incorrect session/agent ownership, stale side effects or cross-call audio/context disclosure | Exact registered call/route and current consent at admission and handoff; one owned generation; bounded queues; cancellation of admitted work and suppression of stale output. Exercise rapid replacement, blocked writes, revocation and late events at real boundaries. |
| Credential leakage, unexpected charges or unsupported subscription access | Named protected credentials, explicit auth mode and destination; no fallback; real eligibility checks; provider-specific usage/billing/availability disclosure and fail-closed proxy handling. |
| Audio, transcript and prompt privacy | Disclose at startup/configuration the provider-visible audio, transcripts, prompts and resumption data, provider retention/data-use terms and transcription/token charges. Reuse voice-duplex session-active open/close events and the exact bound agent's existing history policy; no new transcript storage by default. |
| Dependency and compatibility burden | Keep realtime providers feature-gated and disabled by default. Keep Rust/platform-specific dependencies isolated to the required adapters; prove feature-disabled builds and legacy Gemini/text/STT/TTS behavior. |
| Abstracting ahead of evidence or submitting intertwined PRs | Require a real second backend before accepting common provider abstraction; split provider and transport dependencies and independently review each exact head against this proposal. Drop or revise any slice whose benefit cannot be demonstrated. |

### Breaking change?

No breaking change is intended. The existing Gemini-only and standalone channel configuration, default feature state, regular text channels and provider configurations remain valid. A named speech-to-speech profile is additive and inert until an authorized host selects it.

### Rollout, rollback and decision/revisit surface

Ship behind existing or narrowly scoped opt-in feature flags, with no new voice activation or credential selection by default. Review the phases in dependency order; upstream submissions should be small, target current upstream, cite the accepted decision when applicable, and report exact validation evidence. Roll back by disabling the affected mode/feature and reverting the owning PR in dependency order; do not destroy existing configuration or invalidate unrelated text service. Subscription modes may stay deferred indefinitely without blocking supported official API modes.

**Decision requested:** accept or revise the owned-media/broker separation, typed provider selection, authorization invariants and incremental provider-first review order. Confirm how this extension relates to #8780/#10406 rather than assuming their acceptance extends to multiple backends. Decide which first slice is useful to review independently and whether subscription candidates belong in separate future proposals.

Before requesting a Core decision, finish and independently review the fork restructuring, reconcile actual implementation against this RFC, record unresolved trade-offs, verify public protocol documentation and CI evidence, and prepare a stable proposal snapshot. This draft does not assert what maintainers will accept. Prototype or partial fork work is evidence to examine, not authority for the decision. Revisit or withdraw shared architecture changes if a second backend cannot meet the same contract or if the common layer adds complexity without enabling the stated use case.

### Data hygiene checks

- [x] No credentials, real user identifiers, private transcripts or account data in the example.
- [x] Neutral project-focused language, placeholders and public project/source links.
- [ ] Human sponsor confirms accountability and reviews the final proposal and evidence before filing.
