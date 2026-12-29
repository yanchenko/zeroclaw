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
            ;;
        gpt-subscription-rtc)
            for fixture in gpt_subscription_rtc_actual_loopback_opus_and_control gpt_subscription_rtc_refusal_and_revoked_owner_do_not_retry gpt_subscription_rtc_dropped_write_seals_generation; do
                grep -Eq "^test ([A-Za-z0-9_]+::)*$fixture \\.\\.\\. ok$" "$log"
            done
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
        args=(-p zeroclaw-channels --no-default-features --features channel-speech-to-speech,channel-voice-call,ws-transport --lib)
        run_test voice-broker "${args[@]}" speech_to_speech::tests
        run_test gpt-live "${args[@]}" gpt_live
        run_test grok-live-contract "${args[@]}" grok_live_contract
        run_test gemini-live -p zeroclaw-gemini-live --lib
        command -v cc >/dev/null
        cmake --version
        run_test gpt-subscription-rtc -p zeroclaw-channels --no-default-features --features gpt-subscription-rtc --lib gpt_subscription_rtc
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
