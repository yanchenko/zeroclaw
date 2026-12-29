#!/usr/bin/env bash
# Reviewed control-branch script; the feature checkout is never a shell command.
set -euo pipefail
lane="$1"
candidate="$2"
[[ "$lane" == telegram || "$lane" == voice || "$lane" == capabilities ]]
cd "$candidate"
[[ -f Cargo.lock ]]
[[ "$(git rev-parse HEAD)" == "$PR_SHA" ]]
mkdir -p web/dist && touch web/dist/.gitkeep
export CARGO_HOME="$RUNNER_TEMP/focused-cargo"
export CARGO_TARGET_DIR="$RUNNER_TEMP/focused-target"
export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
mkdir -p "$CARGO_HOME" "$CARGO_TARGET_DIR"
test_home="$(mktemp -d "$RUNNER_TEMP/focused-home.XXXXXX")"
test_tmp="$(mktemp -d "$RUNNER_TEMP/focused-tmp.XXXXXX")"
# Build exact locked test targets first (registry/git dependency access only).
# Then run with an empty account home/env and a network namespace containing
# only loopback: wiremock and local socket fixtures work; no provider/account
# calls or paid service use. No fallback if namespace isolation fails.
run_test() {
    local label="$1" log
    shift
    log="$(mktemp "$RUNNER_TEMP/$label.XXXXXX")"
    printf 'Lane %s / PR %s / %s / %s\n' "$lane" "$PR_NUMBER" "$PR_SHA" "$label"
    cargo +1.96.0 test --locked --no-run "$@"
    sudo unshare --net -- bash -euc '
        ip link set lo up
        [[ "$(ip -o link show | wc -l)" -eq 1 ]]
        ip link show lo >/dev/null
        [[ -z "$(ip -4 route show default)" && -z "$(ip -6 route show default)" ]]
        uid="$1"; gid="$2"; shift 2
        exec setpriv --reuid "$uid" --regid "$gid" --clear-groups --no-new-privs --bounding-set=-all --inh-caps=-all --ambient-caps=-all /usr/bin/env -i "$@"
    ' bash "$(id -u)" "$(id -g)" \
        HOME="$test_home" TMPDIR="$test_tmp" PATH="$PATH" \
        RUSTUP_HOME="$RUSTUP_HOME" CARGO_HOME="$CARGO_HOME" CARGO_TARGET_DIR="$CARGO_TARGET_DIR" \
        CARGO_BUILD_JOBS="$CARGO_BUILD_JOBS" CARGO_INCREMENTAL="$CARGO_INCREMENTAL" \
        CARGO_PROFILE_DEV_DEBUG="$CARGO_PROFILE_DEV_DEBUG" CARGO_PROFILE_TEST_DEBUG="$CARGO_PROFILE_TEST_DEBUG" \
        CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER="$CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER" \
        CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="$CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS" \
        CI=true cargo +1.96.0 test --locked --offline "$@" | tee "$log"
    # Cargo returns success for an empty filter; reject that false green.
    grep -Eq 'test result: ok\. [1-9][0-9]* passed;' "$log"
    local fixture
    case "$label" in
        gpt-live)
            grep -Eq '^test ([A-Za-z0-9_]+::)*owned_native_voice_uses_canonical_dispatcher_and_provider_delegation \.\.\. ok$' "$log"
            grep -Eq '^test ([A-Za-z0-9_]+::)*gpt_live_configured_alias_never_falls_back_to_gemini \.\.\. ok$' "$log"
            ;;
        gpt-subscription-rtc)
            for fixture in gpt_subscription_rtc_actual_loopback_opus_and_control \
                gpt_subscription_rtc_refusal_and_revoked_owner_do_not_retry \
                gpt_subscription_rtc_dropped_write_seals_generation \
                gpt_subscription_frameless_driver_real_data_channel_delegation \
                gpt_frameless_delegation_requires_observed_user_input_and_exact_reply \
                gpt_frameless_discards_old_undelegated_turn_and_late_completion; do
                grep -Eq "^test ([A-Za-z0-9_]+::)*$fixture \\.\\.\\. ok$" "$log"
            done
            ;;
        grok-subscription-ws)
            for fixture in grok_subscription_grant_rejects_ambiguous_expired_or_oversized \
                grok_subscription_profile_is_exact_local_oauth_no_fallback \
                grok_subscription_actual_websocket_pcm_and_exact_tool_reply \
                grok_subscription_cancel_after_tool_write_before_drain_never_continues \
                grok_owned_tracked_turn_waits_for_exact_receipt_before_drain \
                grok_owned_dropped_marker_revokes_without_drain \
                grok_owned_expired_queued_event_never_reaches_broker; do
                grep -Eq "^test ([A-Za-z0-9_]+::)*$fixture \\.\\.\\. ok$" "$log"
            done
            ;;
        tracked-playback)
            for fixture in tracked_playback_fence_follows_padding_and_second_half_then_native_receipt \
                tracked_playback_empty_tail_still_needs_native_fence \
                tracked_playback_invalidates_fence_on_reset_interrupt_foreign_and_revocation \
                tracked_playback_dropped_offer_before_native_enqueue_never_confirms \
                tracked_playback_requires_actual_native_watermark_and_no_plain_turn_override \
                tracked_playback_queue_clear_and_overlapping_fence_fail_closed \
                tracked_playback_refuses_fence_after_dropped_half_and_legacy_does_not_ack; do
                grep -Eq "^test ([A-Za-z0-9_]+::)*$fixture \\.\\.\\. ok$" "$log"
            done
            ;;
        grok-config)
            grep -Eq '^test ([A-Za-z0-9_]+::)*grok_live_config_requires_named_subscription_only_profile \.\.\. ok$' "$log"
            ;;
    esac
}
case "$lane" in
    telegram)
        args=(-p zeroclaw-channels --no-default-features --features channel-telegram-account --lib)
        run_test telegram-account "${args[@]}" telegram_account
        run_test telegram-owner-gate "${args[@]}" telegram_owner_gate
        run_test tdlib-generated -p zeroclaw-telegram-account-native --no-default-features --lib --tests
        run_test tdlib-selective-actor -p zeroclaw-telegram-account-native --no-default-features --features native-projection --lib --tests
        run_test telegram-account-config -p zeroclaw-config --lib ordinary_telegram_account
        run_test telegram-foreground -p zeroclaw --no-default-features --features channel-telegram-account --lib foreground_profile
        echo 'Compile the explicit root Telegram account binary (no run)'
        cargo +1.96.0 check --locked -p zeroclaw --no-default-features --features channel-telegram-account --bin zeroclaw
        ;;
    voice)
        command -v cc >/dev/null
        cmake --version
        args=(-p zeroclaw-channels --no-default-features --features channel-speech-to-speech,channel-voice-call,ws-transport,gpt-subscription-rtc,grok-subscription-ws --lib)
        run_test voice-broker "${args[@]}" speech_to_speech::tests
        run_test gpt-live "${args[@]}" gpt_live
        run_test grok-live-contract "${args[@]}" grok_live_contract
        run_test gemini-live -p zeroclaw-gemini-live --lib
        run_test gpt-subscription-rtc "${args[@]}" gpt_subscription_rtc
        run_test grok-subscription-ws "${args[@]}" grok_subscription_ws
        run_test tracked-playback "${args[@]}" tracked_playback
        run_test grok-config -p zeroclaw-config --lib grok_live_config_requires_named_subscription_only_profile
        ;;
    capabilities)
        args=(-p zeroclaw-channels --no-default-features --features channel-telegram,whatsapp-web --lib)
        run_test telegram-native-poll "${args[@]}" telegram::tests::telegram_native_poll
        run_test telegram-poll-dispatch "${args[@]}" telegram_poll_inbound_to_native_boundary
        run_test whatsapp-native-poll "${args[@]}" whatsapp_web::tests::native_poll
        run_test whatsapp-poll-refusals "${args[@]}" whatsapp_web::tests::a_poll
        run_test paced-poll "${args[@]}" paced_channel::tests
        run_test poll-tool -p zeroclaw-tools --lib poll::tests
        run_test poll-kernel -p zeroclaw-kernel --lib telegram_poll
        ;;
esac
