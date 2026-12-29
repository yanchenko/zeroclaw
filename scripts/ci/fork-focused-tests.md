# Fork-only focused CI

These checks exist only on the fork's ci/focused-tests branch, not on master
or the feature PRs. Updating an exact reviewed open Draft head in
.github/ci/focused-tests-heads.json by one non-force commit triggers only the
changed lanes (the first branch creation runs all three). The exact one-shot
PR19 retry marker is bound to the previous rate-limited verification job and
unchanged head; remove it on the following manifest update. Never merge this
diagnostic branch upstream. Each manifest SHA must match the exact Draft
head/branch/repo immediately before checkout/test. No arbitrary PR source
selection or pull_request_target. The existing read-only workflow token is
step-local to fixed GitHub PR verification (no redirects, no fallback); it is
not persisted or passed to compile/test steps. No write token, account secrets,
caches, paid or larger runners. Jobs are independent standard Ubuntu 24.04 runners (two
Cargo jobs each, bounded timeout, no debug/incremental artifacts retained).

PR15: account/durable dispatch, owner gate, exact nested lockfile default and
native-projection synthetic tests (no native TDLib library/account).
PR16: speech-to-speech broker and provider fixtures on the current head,
GPT-Live dispatcher/transport, explicit Grok contract filter, Gemini client.
All three require nonempty fixture results; no live endpoint use.
PR19: native Telegram/WhatsApp readiness, paced delivery, current-turn
orchestrator fixture, WhatsApp refusal, PollTool, kernel route binding, and the
isolated TDLib poll contract (own lockfile, no native feature or group access).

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
