# Fork-only upstream technical diagnostics

Exact reviewed integrated source and exact upstream Rust 1.100.1 on ordinary
GitHub-hosted Linux x86_64. One branch-creation trigger; five staged diagnostics, initially only lint and check
with bounded jobs/time and max two in parallel. These run upstream technical
scripts and feature surfaces without changing source, but are not the
repository's complete CI Required Gate or a Blacksmith-runner equivalent.

Lint uses the upstream wrapper and same dep-info for orphan checks; a
native-calls-only source gap must be reported, not silently exempted. The
workspace test and runtime concurrency stages precompile then execute real
tests in the same loopback-only network namespace with no external routes,
capabilities, credentials or provider/account environment. The Nextest
binary is from official immutable release 0.9.154, checked against its exact
published Linux x86_64 GNU archive digest. Resource limits can fail a stage;
no automatic retries or skipped-test success claims.

Included: strict lint/provider-dispatch, rustdoc and comment/source checks,
default and no-default locked compile checks, workspace Nextest and external
composition/hardware/firmware fixtures, exact parallel runtime script,
generated installer/SOP/OpenRPC and Nix Git-hash checks. Architecture Rust
tests are part of the workspace suite. User's earlier exact light gates are
separate evidence. Excluded here: license/security audit, Docker/container
builds/releases, paid/custom runners, Windows/macOS/32-bit and unrelated
plugin/service database matrices, actual account or provider sessions, native
calls binary distribution. Optional golden replay is not claimed.

Initial lint/check follow successful preceding merged ordinary and current Voice focused CI; the full native ABI3 and later workspace test/parallel/installer stages remain separate. No artifacts,
public releases, or changes to integration/master/feature PRs.
