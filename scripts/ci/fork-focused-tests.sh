#!/usr/bin/env bash
# Reviewed control-branch script; the feature checkout is never a shell command.
set -euo pipefail
lane="$1"
candidate="$2"
[[ "$lane" == telegram || "$lane" == voice || "$lane" == capabilities || "$lane" == integration ]]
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
    if [[ "$lane" == integration ]]; then
        local name
        for name in "${required_fixtures[@]}"; do
            grep -Eq "^test ([A-Za-z0-9_]+::)*$name \\.\\.\\. ok$" "$log" || {
                echo "missing required passing integrated fixture: $label / $name" >&2
                exit 1
            }
        done
    fi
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
        args=(-p zeroclaw-channels --no-default-features --features channel-speech-to-speech,channel-voice-call,ws-transport --lib)
        run_test voice-broker "${args[@]}" speech_to_speech::tests
        run_test gpt-live "${args[@]}" gpt_live
        run_test grok-live-contract "${args[@]}" grok_live_contract
        run_test gemini-live -p zeroclaw-gemini-live --lib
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
    integration)
        # This case exists only on the separate integration diagnostic branch.
        # The exact merged root lock and combined opt-in feature graph are new.
        features=channel-telegram-account,channel-speech-to-speech,channel-telegram,whatsapp-web
        args=(-p zeroclaw-channels --no-default-features --features "$features" --lib)
        required_fixtures=(
            actual_ordinary_account_native_poll_is_blocked_only_for_verified_scope
            telegram_account_native_registration_owns_exact_speech_broker_handle
            telegram_account_native_registration_uses_exact_real_dispatcher_route
            account_native_incoming_call_requires_voice_and_deduplicates_exact_offer
            account_outgoing_call_reserves_before_create_and_binds_only_once
            account_normal_voice_end_archives_exact_final_transcript_once
        )
        run_test integrated-account "${args[@]}" telegram_account
        required_fixtures=(
            owned_media_registered_listener_reserves_before_connect_and_revokes_exact_call
            owned_media_uses_actual_session_for_capture_playback_and_exact_reply
            owned_media_prior_text_snapshot_is_exact_and_transient
        )
        run_test integrated-media "${args[@]}" owned_media
        required_fixtures=(prior_context_excludes_runtime_tool_carriers_despite_plain_roles)
        run_test integrated-prior-context "${args[@]}" prior_context_excludes_runtime_tool_carriers
        required_fixtures=(
            gpt_live_pcm48k_capture_preserves_earliest_transport_deadline
            gpt_live_pcm48k_capture_expired_half_is_never_restamped
        )
        run_test integrated-pcm "${args[@]}" gpt_live_pcm48k
        required_fixtures=(owned_gemini_media_dispatcher_relays_exact_agent_result)
        run_test integrated-media-dispatch "${args[@]}" owned_gemini_media_dispatcher
        required_fixtures=(telegram_native_poll_untrusted_negative_group_is_blocked_before_network)
        run_test integrated-bot-poll "${args[@]}" telegram::tests::telegram_native_poll
        required_fixtures=(telegram_poll_inbound_to_native_boundary_and_denied_routes)
        run_test integrated-poll-dispatch "${args[@]}" telegram_poll_inbound_to_native_boundary
        required_fixtures=(native_poll_phone_lid_policy_is_domain_aware_and_fail_closed)
        run_test integrated-whatsapp-poll "${args[@]}" whatsapp_web::tests::native_poll
        required_fixtures=(blocked_or_unknown_native_poll_readiness_never_sends_or_falls_back)
        run_test integrated-poll-tool -p zeroclaw-tools --lib poll::tests
        required_fixtures=(telegram_poll_binds_exact_route_and_rejects_cross_route telegram_poll_preparation_refuses_other_alias_or_recipient_before_dispatch)
        run_test integrated-poll-kernel -p zeroclaw-kernel --lib telegram_poll
        required_fixtures=(existing_session_requires_parameters_ack_and_ready_in_either_order deliberate_login_never_prompts_early_or_replays_and_waits_for_exact_ack)
        run_test integrated-selective -p zeroclaw-telegram-account-native --no-default-features --features native-projection --lib --tests
        required_fixtures=(ordinary_telegram_account_is_canonical_but_not_daemon_started)
        run_test integrated-config -p zeroclaw-config --lib ordinary_telegram_account
        required_fixtures=(foreground_profile_requires_one_exact_enabled_owner_and_no_other_channel)
        run_test integrated-foreground -p zeroclaw --no-default-features --features "$features" --lib foreground_profile
        echo 'Compile exact merged root opt-in binary (no native-calls, no run)'
        cargo +1.96.0 check --locked -p zeroclaw --no-default-features --features "$features" --bin zeroclaw
        ;;
esac
