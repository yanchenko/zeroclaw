#!/usr/bin/env bash
# Disposable ordinary Linux ARM64 runner only. No real account or provider.
set -euo pipefail
[[ "$(uname -s)-$(uname -m)" == Linux-aarch64 ]]
[[ "$GITHUB_REPOSITORY" == yanchenko/zeroclaw && "$GITHUB_REF" == refs/heads/diagnostic/native-gpt-h1 ]]
[[ "$GITHUB_EVENT_NAME" == push ]]
wrapper="$(cd "$1" && pwd)"
candidate="$(cd "$2" && pwd)"
[[ "$(git -C "$wrapper" rev-parse HEAD)" == "$WRAPPER_SHA" ]]
[[ "$WRAPPER_SHA" == 049c77ee9e50e29410876e691261a3131f70c9e7 ]]
[[ "$(git -C "$candidate" rev-parse HEAD)" == "$INTEGRATION_SHA" ]]
[[ -f "$candidate/Cargo.lock" ]]
export GIT_TERMINAL_PROMPT=0 GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=credential.helper GIT_CONFIG_VALUE_0=
export CARGO_HOME="$RUNNER_TEMP/native-cargo"
export CARGO_TARGET_DIR="$RUNNER_TEMP/wrapper-target"
export RUSTUP_TOOLCHAIN=1.96.0
export TGCALLS_BUILD_JOBS=2
harness="$RUNNER_TEMP/tgcalls-harness"
libdir="$RUNNER_TEMP/verified-shim"
mkdir -p "$CARGO_HOME" "$CARGO_TARGET_DIR" "$libdir"
isolate="$wrapper/scripts/run-isolated-linux.sh"
df -h "$RUNNER_TEMP"

# Repeat the exact upstream harness pin checks and the native source build.
# The cold shim target is deliberate; no fallback dependency or older ABI.
cd "$wrapper"
scripts/prepare-harness.sh "$harness"
scripts/build-native-candidate.sh "$harness" shim
source_lib="$harness/bazel-bin/local_tgcalls_native/libtgcalls_native_shim.so"
lib="$libdir/libtgcalls_native_shim.so"
cp "$source_lib" "$lib"
cmp "$source_lib" "$lib"
readelf -h "$lib" | grep -E 'Class:.*ELF64'
readelf -h "$lib" | grep -E 'Machine:.*AArch64'
readelf -h "$lib" | grep -E 'Type:.*DYN'
python3 scripts/check-exports.py "$lib"
sha256sum "$lib" | tee "$RUNNER_TEMP/shim.sha256"
printf 'ABI3 wrapper source: %s\n' "$WRAPPER_SHA"
stat --format='Native shim bytes: %s' "$lib"

# Directly execute compiled test binaries under the wrapper's exact isolated
# network namespace. Never pass checkout credentials, Cargo env or account
# data into the process. Check actual non-empty test outcomes.
export TGCALLS_NATIVE_LIB_DIR="$libdir"
extract_test_binaries() {
    python3 - "$1" "$CARGO_TARGET_DIR" <<'PY'
import json, pathlib, sys
root = pathlib.Path(sys.argv[2]).resolve(strict=True)
seen = set()
for line in open(sys.argv[1], encoding="utf-8"):
    item = json.loads(line)
    if item.get("reason") != "compiler-artifact" or not item.get("profile", {}).get("test"):
        continue
    raw = item.get("executable")
    if not raw:
        continue
    path = pathlib.Path(raw).resolve(strict=True)
    assert path.is_file() and path.is_relative_to(root)
    seen.add(path)
assert seen, "no compiled test executable"
for path in sorted(seen):
    print(path)
PY
}
wrapper_json="$RUNNER_TEMP/wrapper-tests.jsonl"
cargo +1.96.0 test --locked --offline --features native --test synthetic_duplex --no-run --message-format=json > "$wrapper_json"
extract_test_binaries "$wrapper_json" > "$RUNNER_TEMP/wrapper-exe.txt"
test "$(wc -l < "$RUNNER_TEMP/wrapper-exe.txt")" -eq 1
wrapper_exe="$(cat "$RUNNER_TEMP/wrapper-exe.txt")"
"$isolate" 60 "$wrapper_exe" --ignored --exact official_reference_engine_distinct_two_way_audio --nocapture 2>&1 | tee "$RUNNER_TEMP/wrapper-duplex.log"
grep -Eq 'test result: ok\. 1 passed; 0 failed;' "$RUNNER_TEMP/wrapper-duplex.log"
grep -Eq 'Native TX consumed exact final sequence: [1-9][0-9]*/[1-9][0-9]*' "$RUNNER_TEMP/wrapper-duplex.log"

# Only remove build caches belonging to this freshly prepared disposable
# harness after successful native verification. Keep the source checkout.
(cd "$harness" && ./build-input/bazel-pinned clean --expunge)
sha256sum -c "$RUNNER_TEMP/shim.sha256"
df -h "$RUNNER_TEMP"
# Ensure a conservative minimum before the integrated Rust build.
free_kib="$(df -Pk "$RUNNER_TEMP" | awk 'END {print $4}')"
test "$free_kib" -ge 5242880


# Exact H1 source, compiled on this ordinary runner, then executed only
# under the verified native wrapper's isolated network namespace.
cd "$candidate"
export CARGO_TARGET_DIR="$RUNNER_TEMP/integration-target"
mkdir -p "$CARGO_TARGET_DIR"
h1_json="$RUNNER_TEMP/h1-tests.jsonl"
if ! cargo +1.96.0 test --locked -p zeroclaw-telegram-account-native --features gpt-subscription-rtc,remember-credentials --lib --no-run --message-format=json > "$h1_json"; then
    python3 - "$h1_json" <<'PYDIAG'
import json,sys
for line in open(sys.argv[1], encoding="utf-8"):
    obj=json.loads(line)
    if obj.get("reason")=="compiler-message" and obj.get("message",{}).get("level")=="error":
        print(obj["message"].get("rendered") or obj["message"].get("message","compiler error"), file=sys.stderr)
PYDIAG
    exit 1
fi
extract_test_binaries "$h1_json" > "$RUNNER_TEMP/h1-exe.txt"
test "$(wc -l < "$RUNNER_TEMP/h1-exe.txt")" -eq 1
h1_exe="$(cat "$RUNNER_TEMP/h1-exe.txt")"
test_name=tgcalls_engine::tests::native_gpt_subscription_loopback_audio_delegation_and_revoke
"$isolate" 30 "$h1_exe" --list --ignored --exact "$test_name" | grep -Fx "$test_name: test"
"$isolate" 120 "$h1_exe" --ignored --exact "$test_name" --nocapture --test-threads=1 2>&1 | tee "$RUNNER_TEMP/h1.log"
grep -Eq 'test result: ok\. 1 passed; 0 failed;' "$RUNNER_TEMP/h1.log"
sha256sum -c "$RUNNER_TEMP/shim.sha256"
echo 'Real local native ABI3/RTC/audio and broker hooks synthetic H1 passed; no Telegram login, provider connection, publication or external account.' >> "$GITHUB_STEP_SUMMARY"
