# Fork-only ordinary merged CI trial
One standard Ubuntu x86_64 runner for exact reviewed merged SHA
625581655d67adec318ea3f627b1b1d123dede0a, with a single non-force push
from the exact prior controller f53969d8b30c437b49fce6c589087534b63618ef. The
previous reviewed merge passed 103 tests before the now-fixed config test
initializer error; this is a materially changed reviewed integration.
This branch inherits the reviewed focused CI test isolation helper but is
separate from ci/focused-tests, integration source and the native ARM64 trial.
No PR or master changes.

The exact merged feature union compiles Telegram ordinary accounts, speech,
Telegram Bot API and WhatsApp Web together under the root lock. Focused
owner/dispatcher/media/poll/config/foreground, outgoing call/history/archive
and selective auth fixtures
must actually pass the named checks. The root binary is compiled only;
native-calls is not enabled, no native library/account/provider is supplied.
Compile may fetch locked dependencies; tests execute offline under the
existing loopback-only namespace with all capabilities dropped and empty
account environment. No artifact upload, release, paid runner or retry.
Rust 1.96.0 diagnostic is not the final upstream full Rust 1.100.1 gate.
