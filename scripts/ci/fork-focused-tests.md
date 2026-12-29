# Fork-only focused CI

These checks exist only on the fork's ci/focused-tests branch, not on master
or the feature PRs. Updating an exact reviewed open Draft head in
.github/ci/focused-tests-heads.json by one non-force commit triggers only the
changed lanes (the first branch creation runs all three). The exact one-shot
PR19 retry marker was bound to the rate-limited verification job and
unchanged head; it has been consumed and removed. Never merge this
diagnostic branch upstream. Each manifest SHA must match the exact Draft
head/branch/repo immediately before checkout/test. No arbitrary PR source
selection or pull_request_target. The existing read-only workflow token is
step-local to fixed GitHub PR verification (no redirects, no fallback); it is
not persisted or passed to compile/test steps. No write token, account secrets,
caches, paid or larger runners. Jobs are independent standard Ubuntu 24.04 runners (two
Cargo jobs each, bounded timeout, no debug/incremental artifacts retained).

PR15: account/durable dispatch, owner gate, relocated workspace crate with
no-default-features and native-projection synthetic tests, config and foreground
fixtures, locked explicit opt-in root binary compile (no native library/account
or native-calls feature).
PR16: speech-to-speech broker and provider fixtures on the current head,
GPT-Live dispatcher/transport including the exact native provider broker,
explicit Grok contract filter, Gemini client, both opt-in local WebRTC/Opus and
WebSocket fixtures, frameless delegation, tracked playback and subscription
config. RTC uses only loopback candidates, no ICE servers; WebSocket fixtures
are local. All lanes require nonempty and named fixture results where specified.
No live endpoint, authentication or actual provider calls.
PR19: native Telegram/WhatsApp readiness, paced delivery, current-turn
orchestrator fixture, WhatsApp refusal, PollTool, kernel route binding.

Locked compilation may fetch dependencies, then tests run in a network
namespace with only loopback/no default routes, dropped capabilities,
no-new-privileges, and an empty credential environment/home.
Each test filter must actually pass at least one test. No ignored/live
test activation. Links to the exact diagnostic run/job are the evidence;
these are not automatic required PR checks and cannot certify a different SHA.

Existing upstream Quality Gate uses Blacksmith runners and had no completed
Rust jobs on the fork Draft heads; Semgrep/title success is not Rust testing.
Do not change upstream workflows or default/master. Retire this branch-only
lane if the fork gets equivalent upstream feature-aware CI.
