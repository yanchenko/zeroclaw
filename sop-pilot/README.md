# Weekly test-quality SOP pilot and rollout

## Status

Manual read-only fixture pilot v0.2.0. No cron, credentials, source mutation, branch, tests, push or PR execution by SOP. Static validation checks pinned source 21873db6, typed step schemas and representative branches; it does not prove Rust engine execution or real model/provider integration. This is a first gate for the intended weekly factory, not the final automation.

## Generate fixture and check

From parent scratch directory, using the existing repository with the pinned object:

```sh
python3 sop-pilot/pilot_fixture.py zeroclaw-upstream-prep-grok-wire check
python3 sop-pilot/pilot_fixture.py zeroclaw-upstream-prep-grok-wire emit --case duplicate > sop-pilot/fixtures/duplicate.json
python3 sop-pilot/pilot_fixture.py zeroclaw-upstream-prep-grok-wire emit --case incomplete > sop-pilot/fixtures/incomplete.json
```

The generator only reads git objects and emits JSON. Positive fixture contains exact line-numbered source and blob refs of the weak unknown-tool smoke test and stronger same-path regression plus helper/production boundary. Incomplete fixture deliberately omits weaker test; do not invent missing evidence. Both are pinned fixtures, not a claim of latest master or duplicate PR search. The retained test command has full `integration::agent_robustness::agent_handles_nonexistent_tool_gracefully` test name; nonzero actual test count is required later. Static output expects positive 1→2→4/approval, incomplete 1→2→3/terminal, missing required fields rejected, both validation and duplicate-check statuses `not_run`. No actual Rust test or code mutation happens.

## Run actual engine only in isolated install

Provision `qa-audit`, `qa-triage`, `qa-handoff` separately, each enabled with a verified available model provider in the isolated install (none supplied here). No channels/skills/MCP bundles, fresh agent workspaces, no shared memory grants or prior workspace MEMORY.md, `auto_recall=false` and preferably memory backend none. Copy the same chosen fixture to each alias workspace at `fixture/evidence.json`; keep read-only. Only `file_read` allowed; never enable shell, file_write, git, network tools. Set the actual supported keys (partial config to merge into an otherwise valid isolated install, not a complete provider config):

```toml
[sop]
sops_dir = "shared/sops"
step_schema_enforce = true
step_scope_enforce = true
step_mandatory_tools = []
persist_runs = true
approval_mode = "out_of_band_required"
approval_timeout_action = "escalate"

[risk_profiles.qa-fixture]
level = "readonly"
workspace_only = true
allowed_tools = ["file_read"]
allowed_commands = []
shell_env_passthrough = []

[risk_profiles.qa-fixture.sandbox_policy]
allow_write = []

[agents.qa-audit]
enabled = true
risk_profile = "qa-fixture"
channels = []
[agents.qa-audit.memory]
auto_recall = false

[agents.qa-triage]
enabled = true
risk_profile = "qa-fixture"
channels = []
[agents.qa-triage.memory]
auto_recall = false

[agents.qa-handoff]
enabled = true
risk_profile = "qa-fixture"
channels = []
[agents.qa-handoff.memory]
auto_recall = false
```

Select each agent's actual configured model_provider, no guessed credentials. For an approval test define `[sop.approval.groups.qa-owner] members=["http:<verified paired-token subject>"]` using an actual verified owner and `[sop.approval.policies.qa-handoff] required_group="qa-owner"` and `quorum=1`. Placeholder identities never authorize anyone. The policy is solely for handoff, not publication. No auto-approval. Secrets are installation-wide, not safely isolated by role; do not place any write credentials in this pilot install.

Copy only SOP directory to isolated install `shared/sops/weekly-test-quality`; do not use live service. With exact compatible binary, `ZEROCLAW_CONFIG_DIR=<isolated> zeroclaw sop validate weekly-test-quality`, then `sop show weekly-test-quality` and `sop graph weekly-test-quality --format adjacency` (same config env). Expected graph 1→2, explicit switch 2→4/3, terminals 3 and 4, explicit confirmation on 4. No `sop run` CLI. Actual headless run through isolated dashboard manual trigger, not an ambient chat turn. Inspect `sop pending` and `sop logs <run-id> --json`. Positive must show qa-audit read fixture, qa-triage independently read it, exact base/evidence preserved, then pending gate; deny must cancel without step4; separate approve test must produce same read-only plan, no side effects. Incomplete case ends at step3 without gate. Malformed output and disabled alias fail closed. Inspect real tool receipts: each step only file_read, no hidden writes or network. Distinct per-step session is implemented but owner memory may still be shared, hence clean workspaces/no recall. None of these runtime checks executed yet.

## Next stage: real weekly factory (not activated)

After runtime fixture proof, author a separate live template using supported execute steps, typed previous-output contracts, agent aliases, switch/when/next and confirmation. The external operator supplies/installs deterministic scoped command wrappers (ordinary shell tool, not unimplemented shell.exec, git.status, git.diff, notify.channel capabilities). The wrappers are not present in this pilot and should be validated before deployment.

1. **Snapshot / source owner**: constrained public-upstream fetch to a new isolated snapshot, pin exact official master SHA and verify origin, read AGENTS/testing/user-boundary docs, choose one bounded module scope by UTC ISO-week rotation. Read-only evidence artifact / manifest plus exact SHA provided to audit/triage roles. Never use unpushed feature branches. qa-snapshot would be a host-installed validated fixed-purpose executable invoked by ordinary shell allowed_commands; no arbitrary shell, no credentials, OS network allowlist outside ZeroClaw (sandbox_policy has no network fields). If not provisioned, operator prepares snapshot manually and SOP stops on missing/stale evidence.
2. **Audit + independent triage**: read-only roles file_read/file_list over immutable source snapshot via explicit workspace access (read only), bounded at most two modules + two related suite files + 20 candidate pairs/30min. Carry whole structured finding, original refs, retained unique checks and candidate commands forward. Check equivalent own-fork drafts through approved read-only inventory, not assumed absent; stop on no proof or stale inventory. Same observable result via different security/transport path is not a duplicate.
3. **Implementation gate**: after independent source-backed triage, owner explicitly approves one concern before any branch/worktree creation. A separate qa-implement profile can call only reviewed worktree/apply/test wrapper in its isolated write workspace (ordinary shell, optionally scoped file_write). Wrapper validates exact base/dedicated branch and source scope; verifies baseline with smallest tests, reproduces genuine defect where needed, retains unique negative coverage, applies minimal patch, runs nonzero relevant candidate tests and formatting, captures real commands/logs/shas. Commit only after actual checks; no push, no full/heavy run without separate capacity. Missing tools/failed tests stop. TDD: no fake RED for pure redundant-test deletion.
4. **Independent exact-commit review**: separate read-only reviewer receives complete candidate record from previous step (base/head/worktree/finding/retained checks/commands/results), reads actual diff and output, rejects unrelated edits or unproven claims. No hidden history or reviewer writes.
5. **Owner-gated Draft PR handoff**: after review, carry all evidence including exact head/base and verified fork base to operator. A distinct approved publish process/install (credentials scoped to own fork, not shared install) revalidates head, duplicate PR and target; then may push only reviewed branch without force, create one fork-only Draft PR, verify remote head and draft target. No upstream post, no merge, no automatic ambiguous side-effect retries. Keep as handoff until operator/provider/worktree guardrails and real hosted validation succeed.

When this live template passes manual real boundary checks, add `[[triggers]] type="cron" expression="0 9 * * MON"` (Monday 09:00 UTC) to that live template, not the fixture. Daemon maintenance tick must be enabled and installed with configured owners. max_concurrent=1, admission_policy="hold", max_pending_approvals=1 avoid overlap including parked approvals; deferred/missed cron events are not a durable queue. No production automatic scheduling or PR creation is enabled by this pilot.
