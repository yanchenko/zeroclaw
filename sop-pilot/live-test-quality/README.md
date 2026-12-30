# Live test-quality audit — manual runbook

## Status

Source-backed live-shape pilot, first fixed agent-recovery scope, twelve actual docs/test/production blobs (max 2 MB). The host validator's 12/12 tests passed against exact local 21873db6; inventory in tests is synthetic. The live SOP template passed static shape/scope checks. No current upstream snapshot acquisition, provider calls, live SOP run, implementation/review/publish, GitHub writes, or cron activation is claimed. The pinned fixture's origin is not canonical upstream.

## Host preparation

Use a dedicated bare read-only-source mirror outside active checkouts:

```sh
git init --bare <mirror>
git -C <mirror> remote add origin https://github.com/zeroclaw-labs/zeroclaw.git
git -C <mirror> fetch --no-tags origin refs/heads/master:refs/remotes/origin/master
git ls-remote https://github.com/zeroclaw-labs/zeroclaw.git refs/heads/master
```

Compare the independent official SHA to the mirror ref. If changed, re-fetch or stop. Record UTC observed_at; no credentials in args/logs. Operator acquires complete fresh read-only inventory from GitHub API: all open PRs in yanchenko/zeroclaw (state=open&per_page=100, all pages), then all changed-file pages for every PR (pulls/{number}/files?per_page=100, include previous_filename for renames), compare returned file count with PR changed_files where available. Cap 100 PRs/500 paths per PR. Any uncertain pagination, request, permission or rate limit means complete=false and no run. Host-produced JSON:
```json
{"repo":"yanchenko/zeroclaw","complete":true,"observed_at":"<UTC>","prs":[{"number":1,"title":"...","head_sha":"<40hex>","paths":["..."]}]}
```
An empty list is valid only after complete successful inventory. Before publishing, search upstream candidate-specific issues and PRs; label bounded search, stop if uncertain. The validator does not perform the live inventory collection itself.

```sh
mkdir -p <host-snapshots>
python3 -B sop-pilot/live_snapshot.py prepare <mirror> <sha> <observed-at> <inventory.json> <host-snapshots>
```
Host copies same complete immutable snapshot into three separate fresh role workspaces as snapshots/<snapshot_id>/ with read-only mode. Never overwrite while run active/parked. Manifest published last denotes complete; no trigger if missing. Don't expose working repo, credentials, user memory, other snapshots.

## Isolated installation and real manual run

Compatible binary on Dot cloud, separate config/daemon and aliases qa-live-audit, qa-live-triage, qa-live-handoff. Reuse fixture README's actual [sop] step_schema_enforce=true, step_scope_enforce=true, step_mandatory_tools=[], persist_runs=true, approval_mode out_of_band_required; qa-implementation policy requires verified owner's paired-token subject. Three aliases enabled, only configured existing model provider, no channels, skill/knowledge/MCP bundles, prior workspace MEMORY.md, auto_recall=false. Risk level readonly, workspace_only=true, allowed_tools=["file_read"], allowed_commands=[], no shell_env_passthrough, no allow_write. Runtime profile alias allows agentic=true, max_tool_iterations=16, max_execution_tree_iterations=16, max_actions_per_hour=48; bind each alias to it; explicit model/host timeout, prompt's 200-line limit is not hard runtime enforcement. Read-only shell rejected by actual kernel; file_list not registered; manifest is discovery.

Copy SOP directory into isolated sops_dir only. Run zeroclaw sop validate live-test-quality, sop show, sop graph with --format adjacency. Verify switch/gate/tools. From authenticated isolated gateway use POST /api/sops/live-test-quality/run with payload JSON string and active-run dedup key:
```json
{"payload":"{\"snapshot_id\":\"...\",\"base_sha\":\"...\",\"scope\":\"agent-recovery\"}","dedup_key":"qa:<snapshot_id>"}
```
Never put bearer token in history. Record returned run_id, separate step sessions/receipts and only file_read. Positive audit may stop or park at owner gate based actual proof; no fabricated finding. Invalid evidence or denied approval stops without writes. Gate approval only returns proposal. Verify output unchanged vs triage receipt and trusted approval status/owner in SOP history, never infer approval from model output.

## Implementation, independent review, and publication (separate manual handoffs)

On actual approved handoff reobserve official master SHA and full fresh inventory. Operator runs:
```sh
python3 -B sop-pilot/live_snapshot.py verify <proposal.json> <host-manifest.json> <fresh-inventory.json> <new-upstream-sha> <new-observed-at>
```
If master differs, stop and prepare new snapshot. Exactly one test path; separate scoped implementation worktree, no GitHub credentials. Candidate IDs and planned_checks are test identifiers only, not commands. Fixed builder invokes Cargo argv cargo test --locked -p zeroclaw --test integration <test-id> -- --exact after --list discovery. Require nonzero executed count and success for retained test at base and resulting commit, fmt/diff check, no arbitrary model commands, no fake RED for pure test cleanup. Record exact base/head, raw diff, test identifiers/counts/exit status/log hashes and touched path; abort unrelated edits. Independent read-only reviewer with clean scope gets original request, manifest and actual diff/test receipts, not developer reasoning. Reject lost unique contract/unproven claims. Separate explicit owner publication gate bound to exact reviewed head; fresh official base and fork PR inventory/overlap + upstream search before publication. Then isolated publisher own fork-only credential may create one new branch via non-force push and one Draft PR targeting fork master; verify remote head/Draft/base, reconcile ambiguous side effects instead of blind retry. No upstream write/merge/reviewer requests. Keep manual handoffs until actual wrapper, exact-head tests and real independent review are proven.

## Weekly activation later

External host periodic job prepares immutable source snapshot AND inventory before authenticated manual SOP request. Durable week/snapshot receipt and lock prevent duplicate submission across daemon restarts (dedup_key active-only). First prove fixed-scope manual run, then rotate additional bounded scopes. Do not enable ZeroClaw cron to reuse static files or claim reliable missed-trigger recovery; hold is not durable deferred queue on this revision. No schedule activated.

## Verification on 30 December 2026

- Operator-side snapshot tests: 12/12; public fork inventory collector tests: 10/10 (fixtures, no network in tests).
- Actual read-only public GitHub inventory succeeded: 30 open fork PRs, 270 unique changed paths per PR summed, no overlap with the two scoped test files. No writes.
- Independently observed official upstream master was `21873db6e76ec43ad8bb5e5b5f177b20592e1461`; captured 12 Git blobs, 1,375,554 bytes. This is a point-in-time observation; the host must refresh master and inventory before each run.
- Downloaded official release v0.9.1 (Linux x86_64 GNU), verified SHA-256 `970e2fe0f2edb7d3fe5bb76b23540e37e69f13fd20f910996003ad3615b1d6e8`, and kept binary/config isolated. Actual released CLI (`zeroclaw 0.9.1 (3dfe4a2)`) validated live-test-quality and rendered edges 1→2, 2→4(proceed), 2→3(stop), trigger→1. This release differs from the pinned engine test commit; no daemon or model was invoked.
- To acquire a fresh actual inventory from the public fork, run `python3 -B sop-pilot/live_inventory.py > <inventory.json>` and require exit 0 and complete=true. It checks all pages and rejects changes to listed heads/bases during collection; includes old paths from renames. Where the PR list omits changed_files, count_verified is false; pagination still determines completeness within the enforced cap.
- Remaining prerequisite for actual manual agent pilot: configure a user-authorized model/provider in the isolated installation and verify independent role workspaces/approval policy; no model credential is present and no provider or GitHub publication was invoked. Do not copy a personal/Mac secret into this sandbox implicitly. Scheduler remains disabled.
