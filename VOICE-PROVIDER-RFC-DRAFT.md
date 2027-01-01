# RFC: Extensible speech-to-speech providers and owned media sessions

> **Draft for fork review.** AI-assisted; the human sponsor must review the final proposal and confirm responsibility before upstream submission.

### Which RFC trigger does this meet?

Ownership and contract changes across the speech-to-speech broker, provider adapters, runtime dispatch and media-owning channels. Individual providers, channels and bounded fixes remain ordinary implementation PRs.

### Problem

[Accepted RFC #8780](https://github.com/zeroclaw-labs/zeroclaw/issues/8780) and [tracker #10406](https://github.com/zeroclaw-labs/zeroclaw/issues/10406) establish Gemini Live as an optional conversational broker. The realtime model conducts the conversation; the bound ZeroClaw agent handles tools, policy, approvals and memory. A common backend interface was deferred until a second provider exists.

We want three things:

- Choose Gemini Live, OpenAI GPT-Live or Grok Voice for a conversation with the same agent.
- Support ChatGPT/GPT-Live and Grok subscription-connected voice alongside official API-key modes. The cost of sustained personal voice conversations motivates subscription access; provider entitlement and allowed interfaces still need to be verified.
- Make and receive realtime voice calls through a configured Telegram Account, alongside its ordinary text conversations.

The current standalone broker has no user-facing audio transport. Adding each provider inside the Telegram host would couple provider credentials and protocols to Telegram signaling, consent and media ownership. Separate brokers would duplicate session lifecycle, dispatch, history and cancellation.

### Proposal

Extend the existing broker with an owned-media boundary and named provider profiles. Add official API-key backends first, with shared session handling justified by the second working provider. Deliver GPT-Live and Grok subscription-connected integrations in two subsequent PRs using that same broker, each subject to verified authorized access. Then bind Telegram Account calls to a selected profile, reusing the agent runtime.

### Design

```text
Media host (e.g. Telegram Account)
  capture/playback, verified peer, call consent
       | bounded PCM, ownership receipt, cancellation
       v
Speech-to-speech broker
  named provider -> provider-specific session
  consult         -> normal agent dispatch
  end             -> session control
       |
       v
Bound agent: policy, tools, approvals, history, reply
```

**Session ownership.** The admitted host supplies bounded audio endpoints and an opaque, nonforgeable receipt tied to a call generation. Check freshness at write and dispatch boundaries. Manual stop, provider disconnect, idle timeout, model-initiated close and consent revocation end the owned session and cancel its in-flight consult. Late frames, replies and terminal events cannot affect a replacement call; uncertain writes are not replayed. Preserve standalone Gemini reconnect/resumption behavior.

**Broker contract.** Keep the two logical operations from #8780: agent consultation and session termination (`consult_agent` and `end_session` in Gemini). Each adapter maps these to its native protocol. The agent retains policy, tools, approval and exact session/history routing behind normal channel dispatch. The admitted channel/profile, sender and recipient must still match after inbound transformations; deliver the result only to that live session. Keep the broker persona independent of the agent's instructions and transcripts linked to the correct session and peer.

**Provider boundary.** Gemini and a second working backend justify one owned-session supervisor for cancellation, write admission, normalized media/delegation events and exact replies. Keep common PCM and admission types provider-neutral. Adapters handle their own session setup, authentication, wire events, codec/rate conversion and capability mapping. They consume neutral ownership and cancellation primitives; Telegram grants and another provider's internals stay outside the adapter. Keep legacy Gemini reconnecting behavior separate from the one-shot owned connection.

**Configuration.** Follow the existing model/TTS/transcription provider pattern. Expose implemented, validated settings in **Speech-to-Speech Providers**:

```toml
[providers.speech_to_speech.gemini_live.default]
api_key = "YOUR_GEMINI_KEY"
model_kind = "native_audio"
# Optional model, voice, temperature; language for half-cascade only.
```

The host selects a typed reference such as `gemini_live.default` after admission. Validate profile, credentials and feature availability before connecting; reuse encrypted secret storage, environment overrides, redaction and schema validation. Keep existing `channels.speech_to_speech.<alias>` configuration valid. Fail closed when a provider transport cannot honor the configured endpoint, proxy or TLS policy.

Official API-key and subscription-connected credentials are separate, explicitly selectable modes. Both subscription integrations are target deliverables; runtime activation remains opt-in. Require verified permitted access, entitlement and a maintainable supported protocol for each; never bypass provider restrictions. Authentication or quota failure cannot silently switch to a billed key, another profile or another provider. Official API-key paths work independently of subscriptions.

**Build features.** Each of the five integration modes has an independent opt-in Cargo feature. Enabling a mode enables the shared speech-to-speech core and its own provider/transport dependencies, not another mode. Features are additive. The existing `channel-speech-to-speech` feature remains a Gemini compatibility alias. If no mode is compiled, omit Speech-to-Speech Providers from settings; otherwise offer only compiled modes. Reject creation or selection of an uncompiled mode without deleting its stored profiles.

**Telegram Account.** The adapter owns TDLib/tgcalls signaling and media, verified private-call admission and exact profile consent. Recheck its live grant before provider setup and handoff; cancel on withdrawal. Add default-off Voice permission independently of Chat, so text remains available without a voice provider. Keep Telegram Bot unchanged. Compile Telegram Account text support independently of native calls (`tgcalls`) and speech-to-speech providers. The separate call feature enables the native media transport and shared broker, not a specific provider; a call requires a compiled, configured provider mode.

### Implementation proposed for review

Treat the Gemini work as the existing broker's foundation. Introduce a common supervisor together with the first additional working provider and a normal-dispatch fixture, rather than landing an abstract backend interface first.

The phases below describe the required target fork stack and proposed review slices, with current source references. They do not establish upstream approval or subscription entitlement. The [voice roadmap](https://github.com/yanchenko/zeroclaw/blob/tracking/telegram-feature-parity/VOICE-PROVIDER-ROADMAP.md) and [Telegram parity matrix](https://github.com/yanchenko/zeroclaw/blob/tracking/telegram-feature-parity/TELEGRAM-FEATURE-PARITY.md) track the detailed source and CI ledger.

| Phase | Scope | Fork work and acceptance gate |
|---|---|---|
| 1 | Gemini attachment lifecycle | [#23](https://github.com/yanchenko/zeroclaw/pull/23): rapid successive calls and cleanup under backpressure. Five baseline regressions failed (28 passed) in the [RED run](https://github.com/yanchenko/zeroclaw/actions/runs/53102970484/job/164439942370); test-only [#109](https://github.com/yanchenko/zeroclaw/pull/109) closed unmerged. #23: [33/33 scoped](https://github.com/yanchenko/zeroclaw/actions/runs/53067950749) and [Full green](https://github.com/yanchenko/zeroclaw/actions/runs/53073278228) on `ci/base`. |
| 2 | Owned Gemini connection, bounded host PCM, exact broker routing | Draft [#110](https://github.com/yanchenko/zeroclaw/pull/110) at [`3c2fccc`](https://github.com/yanchenko/zeroclaw/commit/3c2fcccba172f5c5eb9fd457056c47cc7342aff8), [Fast green](https://github.com/yanchenko/zeroclaw/actions/runs/53104917986). Consolidates [#22](https://github.com/yanchenko/zeroclaw/pull/22), [#27](https://github.com/yanchenko/zeroclaw/pull/27) and [#26](https://github.com/yanchenko/zeroclaw/pull/26). Test host-driven consult, cancellation and exact routing including supported hook mutation. |
| 3 | Named Gemini configuration and host binding | Draft [#111](https://github.com/yanchenko/zeroclaw/pull/111) at [`1349516f`](https://github.com/yanchenko/zeroclaw/commit/1349516f88986c49fa3144288c346245b87f7c93), synchronized to [#110](https://github.com/yanchenko/zeroclaw/commit/3c2fcccba172f5c5eb9fd457056c47cc7342aff8) (Fast pending). From [#41](https://github.com/yanchenko/zeroclaw/pull/41): selected setup, secret round trip and broker/host fixture. |
| 4 | OpenAI GPT-Live official API | Draft [#114](https://github.com/yanchenko/zeroclaw/pull/114) at [`6fa5877f`](https://github.com/yanchenko/zeroclaw/commit/6fa5877fd25b6e8477ec885c35c52b9baab5b7c6), hosted checks pending. Donors [#36](https://github.com/yanchenko/zeroclaw/pull/36), [#37](https://github.com/yanchenko/zeroclaw/pull/37), [#38](https://github.com/yanchenko/zeroclaw/pull/38), provider portion of [#88](https://github.com/yanchenko/zeroclaw/pull/88). Establish shared supervision and native client delegation through the actual agent dispatcher. |
| 5 | Grok Voice official API | [#40](https://github.com/yanchenko/zeroclaw/pull/40), [#42](https://github.com/yanchenko/zeroclaw/pull/42), provider portion of [#87](https://github.com/yanchenko/zeroclaw/pull/87). Reuse the supervisor; validate xAI wire, audio and credentials. |
| 6 | ChatGPT/GPT-Live subscription-connected mode | Candidates [#38](https://github.com/yanchenko/zeroclaw/pull/38), [#70](https://github.com/yanchenko/zeroclaw/pull/70), [#78](https://github.com/yanchenko/zeroclaw/pull/78). Separate PR; verify permission, entitlement, billing and protocol, with explicit auth mode and no paid fallback. |
| 7 | Grok subscription-connected mode | Candidates [#42](https://github.com/yanchenko/zeroclaw/pull/42), [#78](https://github.com/yanchenko/zeroclaw/pull/78). Separate PR on the same broker; independently verify its permitted access and authentication. |
| 8+ | Telegram Account call binding | Native admission/signaling [#43](https://github.com/yanchenko/zeroclaw/pull/43), [#44](https://github.com/yanchenko/zeroclaw/pull/44), media [#46](https://github.com/yanchenko/zeroclaw/pull/46), route/profile and consent [#48](https://github.com/yanchenko/zeroclaw/pull/48), [#53](https://github.com/yanchenko/zeroclaw/pull/53), [#78](https://github.com/yanchenko/zeroclaw/pull/78) and native portions of [#87](https://github.com/yanchenko/zeroclaw/pull/87)/[#88](https://github.com/yanchenko/zeroclaw/pull/88). Compose on the applicable provider stack. Outgoing calls ([#47](https://github.com/yanchenko/zeroclaw/pull/47)) and in-call context can have separate reviews. |

The table is a current snapshot; later phases remain source candidates until their replacement PRs are published. Refresh links and status after restacking. Retain old references and dependent branches until replacements, exact-head CI and downstream dependencies are verified.

### Provider contracts and validation

- **Gemini Live:** existing model-kind behavior and legacy setup/resumption; named profile selection, protected key round trip, owned host fixture.
- **OpenAI GPT-Live:** official WebRTC [session creation](https://developers.openai.com/api/reference/resources/live/methods/create) (`POST /v1/live/sessions`), [client delegation](https://developers.openai.com/api/docs/guides/live-delegation?delegation-mode=client) and [session lifecycle](https://developers.openai.com/api/docs/guides/live-conversations), not the older Realtime API. `session.delegation.created` provides correlation metadata rather than task text. Use authorized application context and observed transcripts; return results by the same delegation ID. Test setup/SDP, native delegation, audio and `session.close` with terminal confirmation or bounded failure.
- **Grok Voice:** official bearer API-key [speech-to-speech WebSocket](https://docs.grok.com/developers/model-capabilities/audio/speech-to-speech) (current example: `wss://api.grok.com/v1/realtime?model=grok-voice-latest`). Confirm the actual endpoint, model and voice capabilities before exposure; exercise PCM conversion, tracked playback and provider-specific events.
- **GPT-Live and Grok subscriptions:** validate permitted access, actual entitlement, billing semantics and supported interfaces independently. Exercise selected account authentication, expiry/revocation, unavailable entitlement and no paid fallback. An undocumented or unverified path is a blocker, not evidence of support.

Use shared semantic scenarios through the production dispatcher and actual adapters with fake wire/media endpoints: exact admission, route mutation, call replacement, revocation, late output, backpressure, cancellation, error handling, and credential-mode rejection. Keep protocol-specific tests where the transports differ. Material regressions need a failing baseline and passing fix; include reachable lifecycle transitions rather than invented scenarios. Run hosted checks on exact reviewed heads: no-voice default, each mode alone, all modes together, both subscription modes together and the legacy Gemini alias. Verify dependency isolation, settings visibility and persisted disabled profiles. Check that Telegram Account text builds without tgcalls or voice providers, and its optional call transport works with independently selected providers. Preserve standalone Gemini and existing text/STT/TTS behavior. Live claims require separately authorized tests: bidirectional audible calls, provider delegation and final shutdown. Mock wire and CI evidence do not establish provider entitlement or live parity.

### Alternatives considered

- **Independent broker per provider or embedded in Telegram:** quick prototypes, but duplicate lifecycle and routing or bind provider review to native Telegram dependencies.
- **Reuse [voicehost #7943](https://github.com/zeroclaw-labs/zeroclaw/issues/7943):** external ASR/TTS hosts use its text-oriented contract; native realtime models need audio-to-audio turn-taking. [#7944](https://github.com/zeroclaw-labs/zeroclaw/issues/7944) tracks satellite clients, a separate boundary.
- **Generalize all STT/TTS and realtime audio now:** premature. Share only the owned-session behavior demonstrated by working speech-to-speech providers.
- **Keep Gemini-only:** compatible fallback if the second backend cannot meet the contract or the common code provides insufficient value.

### Non-goals

Browser/local-microphone/satellite clients, wake-word or plugin streaming architecture; direct realtime-model tools or provider-managed Responses routing; group/video calls or general Telegram feature parity; new transcript storage, post-call summaries or unrelated UI changes.

### Risks, compatibility and rollout

| Risk | Requirement |
|---|---|
| Stale call effects or cross-peer disclosure | Exact owner and route receipts; bounded media and cancellation. Test replacement and late effects. Cancellation cannot undo an already committed external action. |
| Credential leakage or unexpected charges | Protected named secrets, explicit auth mode/destination and proxy/TLS checks, no silent fallback. |
| Provider visibility and history | Startup/configuration privacy disclosure for audio, transcripts, prompts, resumption data, provider retention/data-use and billing. Emit session-active open/close privacy events; reuse correctly scoped history. |
| Dependency and compatibility burden | Isolate adapter dependencies, preserve legacy configuration and feature-disabled builds. |

No breaking change intended. Keep new providers and Voice activation opt-in. Submit small PRs in dependency order against current upstream, with exact validation. Roll back by disabling the affected mode or reverting its owning slice; preserve existing configuration and text service. Both subscription integrations are required target deliverables, but each is gated by verified permitted access; an unresolved provider restriction blocks that deliverable without blocking the official API path.

### Decision and revisit surface

Accept or revise the host/provider ownership contract, named provider selection and provider-first order as an extension of #8780/#10406. Review the narrow Gemini slices on their merits; agree on common supervision once a second backend works. Reconcile the finished fork stack with this RFC after independent review. If the shared layer fails to deliver the stated use cases, revise it. If subscription access cannot be verified, record the unmet target and resolve or revisit it explicitly; do not represent it as supported. If Core considers the ownership change a bounded extension, continue through an ordinary design issue.

### Data hygiene checks

- [x] Placeholder credentials; no user identifiers, transcripts or account data.
- [ ] Human sponsor confirms the final proposal and evidence before filing upstream.
