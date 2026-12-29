#!/usr/bin/env bash
# Disposable ordinary Linux ARM64 runner only. No real account or provider.
set -euo pipefail
[[ "$(uname -s)-$(uname -m)" == Linux-aarch64 ]]
[[ "$GITHUB_REPOSITORY" == yanchenko/zeroclaw && "$GITHUB_REF" == refs/heads/ci/native-integration ]]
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

# Real ABI3 linked into the integrated workspace; all ZeroClaw test bodies
# are review-approved synthetic fixtures. No --ignored on this side.
cd "$candidate"
export CARGO_TARGET_DIR="$RUNNER_TEMP/integration-target"
mkdir -p "$CARGO_TARGET_DIR"
run_test() {
    local label="$1" filter="$2" json binaries log exe
    shift 2
    json="$RUNNER_TEMP/$label.jsonl"
    binaries="$RUNNER_TEMP/$label.binaries"
    log="$RUNNER_TEMP/$label.log"
    printf '\nIntegrated test: %s / %s\n' "$INTEGRATION_SHA" "$label"
    if ! cargo +1.96.0 test --locked --no-run --message-format=json "$@" > "$json"; then
        python3 - "$json" <<'PYDIAG'
import json,sys
for line in open(sys.argv[1], encoding="utf-8"):
    obj=json.loads(line)
    if obj.get("reason")=="compiler-message" and obj.get("message",{}).get("level")=="error":
        print(obj["message"].get("rendered") or obj["message"].get("message","compiler error"), file=sys.stderr)
PYDIAG
        exit 1
    fi
    extract_test_binaries "$json" > "$binaries"
    while IFS= read -r exe; do
        if [[ -n "$filter" ]]; then
            "$isolate" 180 "$exe" "$filter" --test-threads=2
        else
            "$isolate" 180 "$exe" --test-threads=2
        fi
    done < "$binaries" | tee "$log"
    grep -Eq 'test result: ok\. [1-9][0-9]* passed;' "$log"
}
require_test_results() {
    local label="$1" name
    shift
    for name in "$@"; do
        grep -Eq "^test ([A-Za-z0-9_]+::)*$name \\.\\.\\. ok$" "$RUNNER_TEMP/$label.log" || {
            echo "missing required passing fixture: $label / $name" >&2
            exit 1
        }
    done
}
run_test native-calls '' -p zeroclaw-telegram-account-native --features native-calls --lib --tests
require_test_results native-calls \
    native_queue_age_and_elapsed_pop_share_one_capture_deadline \
    transient_playback_contention_does_not_authorize_or_end_current_epoch \
    existing_session_requires_parameters_ack_and_ready_in_either_order \
    existing_session_never_retries_or_treats_required_login_as_ready \
    deliberate_login_never_prompts_early_or_replays_and_waits_for_exact_ack \
    local_login_input_is_one_shot_and_cancelled_answers_cannot_escape \
    existing_session_inputs_require_private_existing_absolute_paths \
    native_tx_progress_requires_contiguous_acceptance_and_bounded_consumption \
    native_grok_registration_requires_explicit_eligible_entitlement_without_fallback \
    native_call_header_does_not_decode_ready_key_or_servers \
    native_ready_maps_official_reflector_ids_and_bounded_negotiation \
    graceful_shutdown_requires_both_exact_observations_in_either_order \
    outgoing_early_metadata_binds_only_exact_local_receipt_and_never_replays_ready
run_test telegram-dispatch telegram_account -p zeroclaw-channels --no-default-features --features channel-telegram-account,channel-speech-to-speech,gpt-subscription-rtc,grok-subscription-ws --lib
require_test_results telegram-dispatch \
    actual_ordinary_account_native_poll_is_blocked_only_for_verified_scope \
    telegram_account_native_registration_owns_exact_speech_broker_handle \
    telegram_account_native_registration_uses_exact_real_dispatcher_route \
    account_native_incoming_call_requires_voice_and_deduplicates_exact_offer \
    account_outgoing_call_reserves_before_create_and_binds_only_once \
    account_normal_voice_end_archives_exact_final_transcript_once
channel_args=(-p zeroclaw-channels --no-default-features --features channel-telegram-account,channel-speech-to-speech,gpt-subscription-rtc,grok-subscription-ws --lib)
run_test owned-media owned_media "${channel_args[@]}"
require_test_results owned-media \
    owned_media_registered_listener_reserves_before_connect_and_revokes_exact_call \
    owned_media_uses_actual_session_for_capture_playback_and_exact_reply \
    owned_media_prior_text_snapshot_is_exact_and_transient
run_test pcm48k gpt_live_pcm48k "${channel_args[@]}"
require_test_results pcm48k \
    gpt_live_pcm48k_capture_preserves_earliest_transport_deadline \
    gpt_live_pcm48k_capture_expired_half_is_never_restamped \
    gpt_live_pcm48k_capture_pairs_only_adjacent_slots_and_revocation_closes \
    gpt_live_pcm48k_interruption_invalidates_unhanded_frame_and_cached_half
run_test tracked-playback tracked_playback_ "${channel_args[@]}"
require_test_results tracked-playback tracked_playback_requires_actual_native_watermark_and_no_plain_turn_override
run_test rtc-local gpt_subscription_rtc "${channel_args[@]}"
require_test_results rtc-local gpt_subscription_frameless_driver_real_data_channel_delegation
run_test grok-local grok_subscription_ws "${channel_args[@]}"
require_test_results grok-local grok_subscription_actual_websocket_pcm_and_exact_tool_reply grok_owned_tracked_turn_waits_for_exact_receipt_before_drain
run_test media-dispatch owned_gemini_media_dispatcher "${channel_args[@]}"
require_test_results media-dispatch owned_gemini_media_dispatcher_relays_exact_agent_result
run_test telegram-config ordinary_telegram_account -p zeroclaw-config --lib
require_test_results telegram-config ordinary_telegram_account_is_canonical_but_not_daemon_started
run_test foreground-profile foreground_profile -p zeroclaw --no-default-features --features channel-telegram-account-calls,gpt-subscription-rtc,grok-subscription-ws --lib
require_test_results foreground-profile foreground_profile_requires_one_exact_enabled_owner_and_no_other_channel
cargo +1.96.0 check --locked -p zeroclaw --no-default-features --features channel-telegram-account-calls,gpt-subscription-rtc,grok-subscription-ws --bin zeroclaw
sha256sum -c "$RUNNER_TEMP/shim.sha256"
echo 'Verified real wrapper ABI3 and integrated synthetic fixtures; no actual Telegram login/call, provider connection, artifact upload or release.' >> "$GITHUB_STEP_SUMMARY"
