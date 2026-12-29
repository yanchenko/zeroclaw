#!/usr/bin/env bash
# Fork-only Linux standard-runner technical diagnostics; not full Required Gate.
set -euo pipefail
stage="$1"
candidate="$(cd "$2" && pwd)"
[[ "$GITHUB_REPOSITORY" == yanchenko/zeroclaw && "$GITHUB_REF" == refs/heads/ci/upstream-technical ]]
[[ "$GITHUB_EVENT_NAME" == push && "$(uname -m)" == x86_64 ]]
[[ "$(git -C "$candidate" rev-parse HEAD)" == "$INTEGRATION_SHA" ]]
[[ "$BASE_SHA" == 3f6bd552c0fcb2c586527abbb1d7c2acf864a2dc ]]
cd "$candidate"
test -f Cargo.lock
mkdir -p web/dist && touch web/dist/.gitkeep
export CARGO_HOME="$RUNNER_TEMP/technical-cargo"
export CARGO_TARGET_DIR="$RUNNER_TEMP/technical-target"
export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export RUSTUP_TOOLCHAIN=1.100.1
export PATH="$CARGO_HOME/bin:$PATH"
export GIT_TERMINAL_PROMPT=0
mkdir -p "$CARGO_HOME/bin" "$CARGO_TARGET_DIR"
test_home="$(mktemp -d "$RUNNER_TEMP/technical-home.XXXXXX")"
test_tmp="$(mktemp -d "$RUNNER_TEMP/technical-tmp.XXXXXX")"
rustc --version | grep -E '^rustc 1\.100\.1 '
rustfmt --version
cargo clippy --version
printf 'Integration %s; upstream technical stage %s\n' "$INTEGRATION_SHA" "$stage"

# Dependency acquisition and no-run compilation use the disposable runner's
# normal network. Actual tests run offline with no egress, account environment
# or elevated privileges, while retaining the exact compiled target paths.
offline() {
    sudo unshare --net --fork --kill-child -- bash -euc '
        ip link set lo up
        [[ "$(ip -o link show | wc -l)" -eq 1 ]]
        ip link show lo >/dev/null
        [[ -z "$(ip -4 route show default)" && -z "$(ip -6 route show default)" ]]
        uid="$1"; gid="$2"; shift 2
        exec setpriv --reuid "$uid" --regid "$gid" --clear-groups --no-new-privs --bounding-set=-all --inh-caps=-all --ambient-caps=-all /usr/bin/env -i "$@"
    ' bash "$(id -u)" "$(id -g)" \
        HOME="$test_home" TMPDIR="$test_tmp" PATH="$PATH" \
        RUSTUP_HOME="$RUSTUP_HOME" RUSTUP_TOOLCHAIN="$RUSTUP_TOOLCHAIN" \
        CARGO_HOME="$CARGO_HOME" CARGO_TARGET_DIR="$CARGO_TARGET_DIR" CARGO_NET_OFFLINE=true \
        CARGO_BUILD_JOBS="$CARGO_BUILD_JOBS" CARGO_INCREMENTAL="$CARGO_INCREMENTAL" \
        CARGO_PROFILE_DEV_DEBUG="$CARGO_PROFILE_DEV_DEBUG" CARGO_PROFILE_TEST_DEBUG="$CARGO_PROFILE_TEST_DEBUG" \
        CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER="${CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER:-clang}" \
        CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="${CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS:--C link-arg=-fuse-ld=lld}" \
        ZEROCLAW_PARALLEL_TEST_SCOPE="${ZEROCLAW_PARALLEL_TEST_SCOPE:-all}" \
        CI=true "$@"
}
install_nextest() {
    local archive="$RUNNER_TEMP/cargo-nextest-0.9.154.tar.gz"
    curl --fail --location --retry 2 --proto '=https' --max-time 180 \
        https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-0.9.154/cargo-nextest-0.9.154-x86_64-unknown-linux-gnu.tar.gz \
        -o "$archive"
    printf '%s  %s\n' 4168dffaa1d41dd9490c7027e4f59fe654d0a139cebcc96bf418d42c7c4b0e31 "$archive" | sha256sum -c -
    tar -xzf "$archive" -C "$CARGO_HOME/bin" cargo-nextest
    test -x "$CARGO_HOME/bin/cargo-nextest"
    cargo nextest --version | grep -E '^cargo-nextest 0\.9\.154($| )'
}
linker() {
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=clang
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS='-C link-arg=-fuse-ld=lld'
}
case "$stage" in
    lint)
        cargo fmt --all -- --check
        bash scripts/ci/run_clippy.test.sh
        bash scripts/ci/run_clippy.sh --scope workspace --summary-title "Lint diagnostics" --log-name cargo-clippy.log
        # Same target dir/dep-info as upstream lint. No blanket native exclusion.
        python3 scripts/ci/orphan_rust_sources_gate_test.py
        orphan_status=0
        python3 scripts/ci/orphan_rust_sources_gate.py || orphan_status=$?
        # Keep the orphan failure visible, but independent technical checks
        # should still produce evidence on the same exact source.
        bash scripts/ci/rust_quality_gate.sh --strict
        cargo doc --locked --no-deps --workspace --exclude zeroclaw-desktop
        bash scripts/ci/comment_hygiene_gate.test.sh
        bash scripts/ci/comment_hygiene_gate.sh
        bash scripts/ci/container_build_inputs_gate.test.sh
        bash scripts/ci/container_build_inputs_gate.sh
        bash scripts/dev/act-local.test.sh
        test "$orphan_status" -eq 0
        ;;
    check)
        RUSTFLAGS='-D warnings' cargo check --locked --workspace --exclude zeroclaw-desktop --no-default-features
        RUSTFLAGS='-D warnings' cargo check --locked --workspace --exclude zeroclaw-desktop --all-targets
        ;;
    workspace-test)
        linker
        install_nextest
        # Preserve the actual firmware script, with dependencies prepared.
        cargo fetch --locked --manifest-path firmware/zeroclaw-fw-protocol/Cargo.toml
        cargo test --locked --manifest-path firmware/zeroclaw-fw-protocol/Cargo.toml --no-run
        offline bash scripts/ci/firmware_protocol_gate.sh
        cargo nextest run --locked --workspace --exclude zeroclaw-desktop --no-run
        offline cargo nextest run --locked --workspace --exclude zeroclaw-desktop
        cargo test --locked -p runtime-composition-consumer --no-run
        offline cargo test --locked -p runtime-composition-consumer
        cargo nextest run --locked --no-fail-fast -p zeroclaw-hardware --features hardware --lib --no-run
        offline cargo nextest run --locked --no-fail-fast -p zeroclaw-hardware --features hardware --lib
        ;;
    parallel-runtime)
        linker
        bash scripts/ci/parallel_runtime_test_scope.test.sh
        bash scripts/ci/ensure_ci_base.sh "$BASE_SHA"
        changed="$RUNNER_TEMP/changed-runtime-files"
        git diff --name-only "$BASE_SHA" HEAD > "$changed"
        export ZEROCLAW_PARALLEL_TEST_SCOPE="$(bash scripts/ci/parallel_runtime_test_scope.sh < "$changed")"
        case "$ZEROCLAW_PARALLEL_TEST_SCOPE" in
            channels) crates=(zeroclaw-channels) ;;
            all) crates=(zeroclaw-kernel zeroclaw-runtime zeroclaw-channels) ;;
            *) echo "unexpected parallel runtime scope" >&2; exit 1 ;;
        esac
        for crate in "${crates[@]}"; do
            cargo test --locked --quiet -p "$crate" --lib --no-run
        done
        # Keep the actual official 3 runs / 16 threads / 300s default script.
        offline bash scripts/ci/parallel_runtime_test_gate.sh
        ;;
    installer)
        cargo generate installers --check
        cargo generate sop-syntax --check
        cargo generate openrpc --check
        value="$(cargo generate features --selection all)"
        test -n "$value"
        printf 'Canonical all-feature selection: %s\n' "$value"
        python3 scripts/ci/list_git_dep_keys_test.py
        python3 scripts/ci/list_git_dep_keys.py --check-hashes nix/hashes.json
        ;;
    *) echo "unknown technical stage" >&2; exit 2 ;;
esac
