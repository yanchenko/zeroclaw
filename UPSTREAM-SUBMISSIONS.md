# Fork PR authoring and upstream submission lifecycle

This document applies only to the `yanchenko/zeroclaw` fork. It is maintained on `tracking/upstream-submissions`; never merge this tracking branch into product or upstream branches.

## Agent isolation and PR descriptions (all fork and upstream PRs)

This is mandatory for every new task and every new or substantively updated PR in
this project, including internal Draft PRs in the fork.

- Start a fresh agent with no inherited conversation context for each independent
  task or PR. Give it only the scoped requirements, exact source/base, relevant
  dependencies, project rules and acceptance checks. Reuse an agent only for
  a genuine continuation or correction of the same task/PR.
- Write the PR for its reviewers, not as an activity report. Use the repository's
  applicable template; keep only the reason, meaningful changes and scope,
  compatibility/security/rollback where relevant, reproducible checks and honest
  evidence gaps. Do not add invented sections such as "Unslop", internal review
  or skill names, agent handoffs, failed intermediate attempts, temporary test
  setup/cleanup, or process narration. Include a technical design decision only
  when it materially helps a reviewer understand the actual diff.
- Before any create, substantive title/body edit, or transition to Ready, have a
  separate fresh-context reviewer compare the proposed title/body against the exact current head/base,
  diff, applicable template, linked dependencies and actual CI evidence. Review
  the description independently of the implementation/review history. Reject
  mixed-task details, stale status, unsupported claims and unnecessary prose;
  fix them before publishing. Keep the applicable PR template and its required
  fields. Do not duplicate routine current-head CI status or links already
  visible in the PR Checks tab (including ordinary pending/green checks or
  check counts). State the actual test scope and actionable verification;
  for upstream submissions, do not list previous fork heads, old CI run/job
  links, intermediate verification history, or superseded infrastructure
  failures in the description. Keep that traceability in the fork review record. For visual evidence, upload the
  actual screenshots as GitHub PR attachments and embed the images inline in the
  upstream PR description. Do not use links to images, reports, or evidence files
  hosted in the contributor's fork or temporary branches: those refs may disappear.
  Keep fixture provenance and historical CI links in the fork review record; if
  a direct attachment cannot be uploaded, resolve that before submission rather
  than substituting a fork link.
  For before/after comparisons, crop both screenshots identically to the smallest
  meaningful region that shows the bug and its fix, without altering their
  content; place them side by side in a two-column Before / After table in the
  PR description. Keep enough surrounding context to understand the interaction.
  Describe the relevant reproducible regression behavior and actual extra
  browser/device or manual verification directly; include required visual
  evidence links and material current coverage gaps. Do not hide unresolved
  checks, infer a full gate
  from a fast check, or remove a template-required answer. Refresh the body
  only when its material evidence or scope changes, not merely because routine
  current-head CI finishes.
  CI evidence and links (including the upstream submission link and retirement
  evidence) are substantive edits. A reviewer may review just the affected
  evidence when the source and remaining wording are unchanged, but must return
  a new receipt for the complete final snapshot. This requires no extra build.
- The coordinator owns final wording and verification of the published body.
  This is a lightweight editorial gate, not an additional CI build or an
  arbitrary word cap. It must pass the receipt verifier below for all fork and
  upstream writes in scope; any missing review, unavailable live snapshot or
  mismatch is a stop condition, not something to silently skip. Upstream
  submissions also require the mechanical preflight described below.

### Independent editorial receipt (fork and upstream)

The coordinator captures the exact proposed UTF-8 title and body as separate
files, target repository, actual source head and destination base full SHAs,
exact refs (use the source owner-qualified head ref, e.g.
`yanchenko:fix/typing`, and target base ref, e.g. `master`), and intended
Draft Boolean. Fetch actual GitHub evidence and re-read mutable refs to avoid
mixed snapshots. Do not strip, normalize or add a newline to the title/body
between reviewing, verifying and publishing.

Assign a **separate fresh-context** reviewer with the author's actual task ID
and the exact snapshot, source diff, applicable template, dependencies and CI
evidence. The reviewer independently checks the actual materials, returns
NO-GO with concrete issues, or returns the complete version-1 receipt JSON
itself after reaching GO. Use `binding(...)` from
`preflight/editorial_receipt.py` to calculate the exact binding: it returns
`version`, `title_sha256`, `body_sha256`, `repository`, `head`, `base`,
`head_ref`, `base_ref`, and `draft`. For upstream, it also returns
`template_ref`, `template_sha256`, `metadata_sha256` (canonical JSON
with sorted keys, compact separators, UTF-8), and `risk`; supply the actual
live template bytes, metadata bytes, template SHA and risk to `binding`.
The reviewer adds `author_id`, its own `reviewer_id`, and `decision: "GO"`
to the returned binding. The IDs must be distinct, nonempty, and identify
actual separate tasks, not labels invented by the PR author.

The coordinator independently verifies the task-message sender/provenance
against the known assigned reviewer task and checks the receipt's author
against the actual author task. Preserve the reviewer-returned JSON unaltered
as a private temporary file. Never create a receipt on the author's or
reviewer's behalf, substitute a self-attestation, or accept an unverified
pasted ID. If provenance cannot be established, stop and obtain a fresh review.
Keep all receipt content and task identity/provenance private; never include
them in a public PR body, comment or product branch.

For every fork create, substantive edit, or Ready transition, independently
refresh the current inputs immediately before the write and run (omit
`--draft` for Ready/non-Draft):

```sh
python3 preflight/editorial_receipt.py \
  --title "$TITLE_FILE" --body "$BODY_FILE" \
  --repo yanchenko/zeroclaw --head "$HEAD_SHA" --base "$BASE_SHA" \
  --head-ref "$HEAD_REF" --base-ref "$BASE_REF" --draft \
  --author-id "$AUTHOR_TASK_ID" --reviewer-id "$VERIFIED_REVIEWER_TASK_ID" \
  --editorial-receipt "$EDITORIAL_RECEIPT_FILE"
```

For upstream, use the mechanical preflight below, which invokes this same
verifier. A receipt cannot be reused for a different destination, changed
title/body/refs/head/base, or Draft-to-Ready transition. On any mismatch or
nonzero exit, refresh the affected facts, obtain a new reviewer receipt and
verify again. After the actual GitHub write, read back title/body, head/base,
refs and Draft status; reconcile changes that raced the local verification.

This procedure is mandatory in the coordinator workflow, not a GitHub
server-side constraint. The local checker validates exact bindings and
distinct supplied IDs; it cannot authenticate those IDs, establish the
independence of a review by itself, or prevent deliberate local forgery or
a direct GitHub write outside the workflow. Authentication comes from the
actual task-message provenance checked by the coordinator.

## Shared asynchronous channel and WASM review

When a change alters a shared channel method, refresh loop, cancellation or
timeout, check all actual implementations, including opt-in WebAssembly
adapters. A future can own a guest store or an in-flight external operation;
dropping it is not necessarily equivalent to cancelling a native HTTP request.

- Check cancellation before admission, while holding the warm store, and while
  a guest export is pending. Verify instance restoration or the existing
  bounded timeout/trap recovery, no unintended reconfiguration, no stale
  work after stop, and no duplicate side effects. Preserve normal cancellation
  and per-recipient isolation for other adapters.
- Exercise the actual admitted guest call and the public lifecycle boundary
  where practical, including completed and interrupted calls. Assert observable
  state (configuration count, call ordering, and stop), not merely that a mock
  future was dropped. Keep the existing timeout and rebuild budget.
- Scope these checks to changes which can affect this boundary; don't require
  unrelated WASM tests for every PR. If a real opt-in capability cannot be
  exercised, record the coverage gap rather than assume no consumer exists.

Reference: [interrupted plugin typing follow-up from upstream #13922](https://github.com/zeroclaw-labs/zeroclaw/pull/13922#discussion_r5116321515).

## CI-first Rust validation on the Dot cloud computer

For ZeroClaw work on the Dot's cloud computer, **do not run local Rust
compilation or linking** (including `cargo build`, `cargo check`,
`cargo test`, `cargo clippy`, `rustc`, and wrappers that invoke them).
Use the fork's GitHub Actions runners for RED/GREEN and build evidence.
A warm local Cargo cache, a queued runner, or a suspected quick failure is
not an exception. A separately requested local runtime/device build is an
explicit, scoped exception, not the default for PR development.

- Prepare the smallest coherent source or test-only checkpoint, run cheap
  noncompiling checks (diff, source review, formatter check), then publish
  the exact reviewed commit as a normal fork branch/Draft under the rules
  above. Verify the actual CI resolver selects the intended test on the
  current head/base. An expected RED is not proven until the intended
  assertion fails, rather than a compiler or infrastructure failure.
- For subsequent GREEN and independent review, reuse the exact hosted
  result; do not duplicate a Rust build locally. If CI fails or does not
  select the test, inspect the logs and correct the checkpoint/selection
  within scope rather than retrying local compilation or bypassing checks.
- Lightweight frontend-only checks and browser verification remain allowed
  when needed; reuse existing generated OpenAPI artifacts rather than
  compiling the Rust generator locally. Do not store substantial worktrees,
  dependency installs, or build caches in RAM-backed `/tmp`; use disk-backed
  workspace storage, check available space, and remove only confirmed
  regenerable artifacts after publication/evidence preservation. Do not
  delete unpublished source or change user-device workflows.
- The coordinator must provide this rule to each new/resumed coding agent,
  and reject plans proposing unrequested local Rust builds before dispatch.
  This is a workflow safeguard, not an OS-enforced command ban.

## Fork PR readiness lifecycle

1. Keep new or resumed implementation PRs in Draft. **Before starting
   substantive work on an existing Ready PR** (code, tests, dependency
   restacking or another change invalidating its reviewed scope), convert it
   back to Draft, before pushing a changed revision. A factual description-only
   update that does not invalidate review need not change Draft status.
2. Move Draft to Ready for review only after the scoped implementation is
   complete, independent source review has no material unresolved findings,
   the current exact head/base has successful applicable fork fast CI, the
   independently checked title/body describes that revision and dependencies,
   and no required manual or live verification still depends on the user.
   For a stacked fork PR, require the prerequisite scope to be proven stable
   and its status/dependency explicit; it need not already be merged if the
   actual base and stack are valid. A green check on another revision, a
   pending/skipped check, or an unverified required user scenario is not a pass.
3. Ready means ready for review, not ready for merge. Start and monitor the
   complete Quality Gate for that exact head/base on becoming Ready (verify
   automatic dispatch; manually trigger the existing full-tier workflow if
   needed). Do not wait for the full gate before starting the readiness work on other
   independent PRs: prepare and validate them in parallel, promote each after
   its fast gate, and review full-gate outcomes together in a later pass.
   Limit concurrent work when Actions queues or shared resources become a
   bottleneck. Do not merge without the applicable full gate green and required
   approvals. If further substantive changes are needed, return to Draft
   before beginning work and repeat the readiness criteria on the new revision.
4. Apply these criteria to every open fork PR individually. Record specific
   holds rather than mass-changing statuses; do not manufacture unnecessary
   live tests or call paid providers without user authorization. The readiness
   decision belongs to the coordinator, with verified readback of status and
   actual CI. Do not merge merely because a PR has become Ready.

## Upstream commit history

Review the actual commit series before publishing each new upstream submission,
especially a long-lived prototype or a feature extracted from a larger stack.
The upstream merge style is squash-merge; a one-commit PR is not required.
Use the smallest meaningful reviewable history, not a fixed commit-count limit.

- Keep a short coherent series when individual commits help reviewers understand
  behavior, boundaries, migrations or a genuine regression test and its fix.
- Collapse experimental checkpoints, superseded implementations, repeated
  corrections, mechanical fixups and unrelated history into one Conventional
  Commit or a few self-contained commits that describe the final change.
  Review longer series deliberately; do not forward an internal work log merely
  because it exists.
- Preserve the original fork PR, test history and recoverable source. Prepare
  the clean upstream submission on a separate branch when history needs
  restructuring; do not rewrite an already published review branch merely for
  cosmetic consistency. Check the exact intended base, final diff/tree,
  authorship and applicable CI on the actual submitted revision before Ready.

## Mandatory pre-submission description check

Run this check for **every** new upstream PR, substantive upstream title/body
update, and Ready transition, including submissions through the GitHub connector.
It supplements
upstream's live [PR template](https://github.com/zeroclaw-labs/zeroclaw/blob/master/.github/pull_request_template.md),
[PR author workflow](https://github.com/zeroclaw-labs/zeroclaw/blob/master/.agents/skills/github-pr/SKILL.md)
and [review protocol](https://github.com/zeroclaw-labs/zeroclaw/blob/master/docs/book/src/contributing/pr-review-protocol.md).
It is an agent-enforced submission procedure, **not** a GitHub branch protection
or CI check. No new build or CI run is needed merely to review the body.

1. Fetch the current upstream master SHA and live PR template, the exact fork
   submission head, intended Draft and risk disposition, actual diff, linked
   issues/PRs, required CI status and relevant run receipts. For fork CI, verify
   the resolver's *target* head/base and fast/full tier, not the trusted
   workflow's own checkout SHA. For upstream CI on a test merge, verify the
   exact parents. Read the actual run conclusion, not the author's old prose.
   The upstream base ref must be `master` and the template revision must equal
   the captured master base SHA.
   Re-read mutable PR/branch heads and base after capturing metadata; discard
   and repeat a mixed snapshot. Do not treat a pending/skipped/missing run as a
   pass. Prior evidence may remain explicit historical evidence when relevant;
   describe current gaps honestly. Never claim fork fast CI is upstream/full CI.
2. Draft a concise English body against the current template for external
   reviewers, not a report of agent activity or internal implementation work.
   Include only information that helps assess the PR and its actual evidence.
   Independently review it against the actual diff and evidence: explain **why**, meaningful
   scope and unchanged behavior, genuinely useful A/B instructions, coverage
   and remaining gaps, security/compatibility/rollback, and correct linking
   verbs. Remove repeated explanations, unnecessary command dumps, and internal
   workflow/checkout problems that do not explain a real remaining evidence
   gap. Omit temporary test-environment setup and cleanup (for example, adding
   or removing a test-only chat grant) unless it is essential to reproduce the
   behavior, explain the tested scope, or disclose a material remaining risk.
   Keep material failure, privacy and limitation disclosures. There is no
   fixed word limit. Confirm screenshots or final-interface evidence when the
   upstream contract requires them. This editorial/source review cannot be
   delegated to a mechanical parser. Obtain the independent reviewer receipt
   above, including the live upstream template, canonical metadata and risk.
3. Run the read-only standard-library checker from this tracking branch. The
   exact title, working draft, live template, editorial receipt and metadata are
   temporary local files, not committed or published. The template snapshot under `preflight/fixtures/`
   is **test-only**, not an authoring template. Supply the current validated
   metadata as JSON containing:
   - `head`, `base`, `draft`, `template_ref` (the upstream SHA from which
     the template was read), `template_sha256` (SHA-256 of its exact bytes);
   - `runs`: each referenced run's `repo`, `run_id`, resolved full `head`
     and `base`, `tier` (`fast`, `full`, `upstream`), and actual
     `state` (`success`, `failure`, `pending`, `skipped`, `unavailable`).
     If a link names a specific job, also include its `job_id` and use that
     job's conclusion, not the aggregate run state. Omit unused runs; explicitly describe unavailable evidence. The
     checker trusts this independently retrieved snapshot; arbitrary JSON is
     not evidence. Use the connector or authenticated read-only GitHub CLI,
     whichever is available. Do not copy raw logs, credentials or private data.
   - `stacked_parent` only where the direct upstream prerequisite remains in
     the actual comparison: `number`, exact `head`, `state` (`open` or
     `merged`) and `compare` with `base`, `head`, actual GitHub comparison
     `status` and `merge_base`. The Draft body must identify the dependency
     and link its immutable incremental range. Refresh onto master after the
     parent merges rather than claiming the combined diff is independent.

   Example (omit `--draft` for a non-Draft submission):

   ```sh
   python3 preflight/pr_preflight.py \
     --title "$TITLE_FILE" --body "$BODY_FILE" --template "$LIVE_TEMPLATE_FILE" \
     --metadata "$LIVE_METADATA_FILE" --head "$HEAD_SHA" --base "$BASE_SHA" \
     --repo zeroclaw-labs/zeroclaw --head-ref "$HEAD_REF" --base-ref "$BASE_REF" \
     --template-ref "$TEMPLATE_SHA" --risk low --draft \
     --author-id "$AUTHOR_TASK_ID" --reviewer-id "$VERIFIED_REVIEWER_TASK_ID" \
     --editorial-receipt "$EDITORIAL_RECEIPT_FILE" > "$RECEIPT_FILE"
   ```

   Resolve blockers; consider advisory warnings, not rigid length targets.
   The old `--editorial-approved` Boolean is rejected. A successful mechanical
   receipt binds the exact independent receipt bytes and its checked title,
   body, repository, head/base and refs, template revision/hash, canonical
   metadata digest, Draft and risk. It does not make local inputs intrinsically
   trustworthy.
4. Immediately before the already authorized create/edit/Ready transition,
   re-fetch the live head/base/template and actual evidence metadata, and
   rerun the same command with the additional `--verify "$RECEIPT_FILE"`
   argument. The independent editorial receipt is required for both invocations;
   a prior mechanical receipt alone is never sufficient. If any reviewed
   input or the independent receipt changes, obtain fresh review and reissue
   the mechanical receipt. Submit only the reviewed title and body bytes, and
   read back the actual upstream PR title/body, head/base, refs and Draft
   disposition. The captured base may move on GitHub between calls; reconcile
   or re-review instead of assuming an atomic write. Apply the upstream title
   convention during independent review. No receipt, task identity, or
   preflight history belongs in the public description.
5. After submission, continue the existing tracking procedure below. Use the
   same gate for public description changes when material evidence changes.

To test the fork-only checker itself:
`(cd preflight && python3 -m unittest -v)`.
The fixtures preserve public typing PR descriptions and historical GitHub
resolver evidence; they are not fresh CI claims.

## Track submissions in GitHub

- Keep the existing fork PR as the review record. When opening its upstream PR, add **`Upstream: https://github.com/zeroclaw-labs/zeroclaw/pull/<number>`** to the fork PR description. If submission uses a separate clean branch, also record **`Upstream branch: <fork ref>`**. Keep the fork review head, upstream submission branch and necessary dependency refs available. Add the fork label **`submitted`** after verifying that the upstream PR really exists and the canonical `Upstream:` link is present. Apply this only to the fork review record, including Draft upstream submissions; never label planned or merely prepared submissions. The label records submission, not acceptance, merge or release. Preserve the existing labels and retain it for historical submitted PRs.
- For independently useful changes submitted directly upstream, link the existing fork PR first (or create a fork review record if none exists). Do not maintain a parallel status registry: GitHub supplies PR, branch and merge metadata.
- Keep the fork PR open and its source recoverable while upstream review is pending, including after upstream merge and before a stable release accepts the change. Record the exact upstream merge/squash commit and containing release when each is verified.
- A closed, unmerged upstream PR is not a merged change. Retain the fork work until a separate explicit decision proves it obsolete or superseded. Do not retire historical or unlinked refs in bulk.

## Build a local intermediate snapshot

1. Choose and record the exact upstream base commit (prefer a published stable release when practical). Use a local integration worktree/branch; do not publish the aggregate test branch.
2. For each fork PR, check that exact base, not just the upstream PR state. If the actual upstream merge/squash commit is an ancestor and its effective behavior survives later changes, skip the corresponding fork patch. If the base has an independently equivalent fix, verify the implementation and applicable tests before skipping. A patch-ID match or a green PR alone is not proof of equivalence.
3. If the selected base lacks the fix, include the needed patch even if upstream has already merged it on a later commit. Respect dependency order; avoid importing a whole stack if the base already contains parts of it.
4. Record included/skipped PRs with exact source SHAs and the selected base. Build and verify the source, and retain the previous working snapshot until the new one is validated. Do not silently discard fork-only refinements that upstream did not adopt.

## Retirement gate

Retire a submitted fork patch only when all of the following are verified:

- The linked upstream PR is **merged**, and the exact resulting merge/squash commit is known. Confirm the merged implementation includes all behavior that the fork still needs; unresolved fork-only work remains tracked separately.
- Upstream has **published a stable release** (not a draft or prerelease). Resolve its published tag to a commit and verify the exact merge/squash commit is an ancestor; for example, `git merge-base --is-ancestor <merge-sha> <release-tag>^{commit}`. A merge to master, release name ordering, candidate tag or release notes alone does not qualify.
- The current local intermediate build has moved to and been verified on that containing stable release (or a later stable release whose ancestry also contains the change). Confirm it no longer needs the fork patch and has not lost relevant behavior.
- Re-read current fork and upstream PRs, refs and SHAs. Confirm no open PR or retained active branch depends on the candidate head/base; identify unique commits or changes and preserve them. A squash does not preserve the original head's ancestry. Keep a recoverable local archive/tag or equivalent verified Git history with the exact source SHA before any deletion.
- Only then record **`Retired in: <stable release URL> (<merge SHA>)`** and the verified local source/build revision in the fork PR, close that fork PR, then delete only retired redundant fork branches with an expected-head check. If the head changed or any dependency, release, build or archive proof is missing, stop and retain the refs.

Regularly recheck the linked submissions and release containment. Notify only for meaningful state changes or blockers. No cleanup is implied by this document itself.
