# Experimental native Telegram account text host

This unpublished, opt-in workspace component consumes the private owner
account actor and the existing ZeroClaw channel supervisor. Enable
`channel-telegram-account-native` explicitly in a root build (or the native
crate's `native-projection` feature). It does not add a configuration factory,
a default listener, a daemon integration, or a command.

The trusted local caller supplies an explicit enrolled self and owner/private
chat, a configured enabled owning agent, a private receipt database, an
existing private TDLib database and its app credentials/encryption key, and
an absolute trusted TDLib library. The pinned wrapper verifies the reported
TDLib version and commit, and permits only one library load per process.
Native library and transitive dependency trust and exclusive TDLib database
ownership remain the caller's responsibility. That ownership must continue
until shutdown is verified or the process has exited. A cancellation, timeout,
or error may leave native work alive and does not establish TDLib closure.
Do not reopen the database merely because the host returned an error.
Nothing is downloaded or loaded automatically.

The host starts the existing dispatcher, not a separate agent runtime.
It wakes the one typed native client with an exact read-only startup request,
then requires the initial authorization update, successful SetTdlibParameters
reply, and Ready update before checking self, owner, and private chat. Only the
same client's correlated metadata can establish that identity. An unsupported
or lost authorization state, or an authority-changing/malformed relevant
update, stops the existing-session host rather than attempting login,
discovery, or retry.

The local caller must separately present the exact enrollment for consent and
use a fresh move-only Chat consent ticket. Native receipt capture precedes
body projection; grant, timestamp, metadata, deadline, durable admission and
canonical runtime binding are reapplied by the actor. Only plain ordinary
private text and the Unicode representation of regular emoji are supported.
No file, sticker, sound, attachment, group, voice, media, draft, QR, credential
persistence, or arbitrary RPC is provided.

One final reply can claim one exact actor receipt. Outbound text is a literal
typed SendMessage with link previews disabled. The native owner starts
handoff only after a genuinely idle receive and an exact current actor
claim. Both local pending receipt and terminal server metadata are required
for a successful reply; ambiguous or conflicting results are Unknown, never
retried. Native shutdown seals actor authority and requires the exact Close
reply and Closed update unless Closed was already observed.

Source tests use generated typed request/metadata fixtures, real SQLite
actor capture and bound final receipts, and the actual shared dispatcher
registration. They do not load TDLib or log in. Actual library compatibility
and live existing-session operation require a separately authorized local
smoke test. No live feature claim is made by these fixtures.


## Administrator-managed TDLib trust for the web login-only flow (Linux)

A hash displayed in the dashboard describes the local file; it is not approval
to execute it. The login-only route requires an independently trusted Linux
installation. The older explicit setup route remains during migration.

The OS administrator must independently verify the native artifact's provenance,
including the CI source/run and archive receipt, and obtain expected binary and
manifest SHA-256 values through that verification. Do **not** calculate the
expected values from the same unverified files merely to satisfy the installer.

Install the ZeroClaw executable in a root-owned, non-service-writable canonical
path without native loader RPATH/RUNPATH. Configure its systemd unit to run as
a non-root user with no capabilities, NoNewPrivileges=yes, and
UnsetEnvironment=LD_PRELOAD LD_LIBRARY_PATH LD_AUDIT LD_ORIGIN_PATH. The
administrator's installer statically inspects the exact verified TDLib bytes
and transitive system dependencies using readelf and the protected loader
cache. It does not use ldd or execute the library during this validation.

Run the trusted installer as root with the independently verified inputs and
the TDLib version/commit pinned by the deployed wrapper:

    scripts/install-trusted-tdlib.py \
      --artifact-dir /path/to/verified/native/artifact \
      --expected-manifest-sha256 VERIFIED_MANIFEST_SHA256 \
      --expected-binary-sha256 VERIFIED_LIBRARY_SHA256 \
      --expected-tdlib-version PINNED_VERSION \
      --expected-tdlib-commit PINNED_COMMIT \
      --service-unit zeroclaw.service \
      --service-executable /usr/local/bin/zeroclaw

The installer stops that explicitly named service and leaves it stopped. It installs
the binary under /usr/local/lib/zeroclaw/tdlib/libtdjson.so and trusted pin
under /etc/zeroclaw/tdlib-native-trust.json; the service user cannot modify
or replace their path ancestors. Configure the account's local native library
path to that exact installed artifact before restarting. Existing protected
enrollments and pending login scopes must not silently move to another library
or digest: if an existing exact scope does not match, use an explicit repair
or enrollment procedure instead.

The runtime refuses automatic trust before native load on unsupported platforms,
missing/changed pins, writable paths, unprotected dependencies, or unsafe
process/loader context. Standard root-protected system libraries are trusted
as part of the OS administrator boundary; OS upgrades may require a daemon
restart but not new enrollment consent. Independently verified nonstandard
bundled dependencies require explicit --bundled-library PATH=SHA256 pins.
This is not protection against a malicious OS administrator or a process
already executing arbitrary code as the service user. An unsigned adjacent
manifest or a binary's post-load reported version is not a trust anchor.
