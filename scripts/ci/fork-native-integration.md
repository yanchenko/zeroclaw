# Fork-only Linux ARM64 native integration trial

One ordinary hosted runner, one exact predecessor-guarded branch update, exact reviewed
integration commit and exact tgcalls-native ABI3 source. This diagnostic is
separate from the x86_64 focused CI and is never merged into the feature PRs or
master. No paid runner, secrets, public distribution or release.

The runner builds the pinned native wrapper from its reviewed official harness
scripts, verifies its exact export surface and copied library checksum, then
runs the named real synthetic duplex in a private, peerless network namespace.
The cold ABI3 shim is a fresh source build; previous ABI2 and ABI3 wrapper evidence is not substituted. The wrapper test must verify the exact consumed TX sequence.
The measured checksum belongs to this build; do not infer bit reproducibility
from prior successful native builds. Clean only the disposable Bazel build
cache after verification, keeping source checkouts.

The same verified library is linked into the exact integrated ZeroClaw
workspace. Locked compilation may fetch dependencies. Test binaries execute
directly under the wrapper's no-egress isolation with no account environment,
including native-calls, exact critical media/dispatcher/config/foreground
fixtures; every named scenario must actually pass. The explicit root
calls binary is only compiled. Neither TDLib account credentials nor a native
TDLib library are supplied here. This is actual tgcalls ABI3 validation plus
synthetic integration, not an actual Telegram call, login, or provider session.
No binary or archive is uploaded.

Do not retry automatically on failure. Report exact pin, compiler/test phase
and outcome; the ordinary final upstream Rust gates remain separate.
