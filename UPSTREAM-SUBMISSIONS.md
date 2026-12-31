# Fork upstream submission lifecycle

This document applies only to the `yanchenko/zeroclaw` fork. It is maintained on `tracking/upstream-submissions`; never merge this tracking branch into product or upstream branches.

## Track submissions in GitHub

- Keep the existing fork PR as the review record. When opening its upstream PR, add **`Upstream: https://github.com/zeroclaw-labs/zeroclaw/pull/<number>`** to the fork PR description. If submission uses a separate clean branch, also record **`Upstream branch: <fork ref>`**. Keep the fork review head, upstream submission branch and necessary dependency refs available.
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
