# Fork-only ordinary merged CI trial
One standard Ubuntu x86_64 runner for exact reviewed merged SHA
82a710da406e3170dc8df738453ef87c1919d011, with a single branch-creation trigger.
This branch inherits the reviewed focused CI test isolation helper but is
separate from ci/focused-tests, integration source and the native ARM64 trial.
No PR or master changes.

The exact merged feature union compiles Telegram ordinary accounts, speech,
Telegram Bot API and WhatsApp Web together under the root lock. Focused
owner/dispatcher/media/poll/config/foreground and selective auth fixtures
must actually pass the named checks. The root binary is compiled only;
native-calls is not enabled, no native library/account/provider is supplied.
Compile may fetch locked dependencies; tests execute offline under the
existing loopback-only namespace with all capabilities dropped and empty
account environment. No artifact upload, release, paid runner or retry.
Rust 1.96.0 diagnostic is not the final upstream full Rust 1.100.1 gate.
