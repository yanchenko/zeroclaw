# Experimental native Telegram account host

This unpublished, opt-in workspace component consumes the private owner
account actor and the existing ZeroClaw channel supervisor. Enable
`channel-telegram-account-native` explicitly in a root build (or the native
crate's `native-projection` feature). The separate
`channel-telegram-account-web` feature uses the existing daemon and paired local
onboarding. No account activates without exact protected enrollment and
explicit current consent.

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
canonical runtime binding are reapplied by the actor. The host accepts plain
ordinary private text, the Unicode representation of regular emoji, and
metadata-only regular stickers (static, TGS animation, or WebM video).
The sticker's format and associated emoji reach the agent; artwork, file
identifiers, sticker-set names, and premium animation bytes do not. It does
not download or visually interpret stickers. Explicit regular-emoji reactions
require a current bound owner message and tool policy; no automatic reaction
is sent. Supported private attachments use the same Chat receipt, not separate
per-media enrollment switches. Photo media is unavailable unless the exact receipt is
admitted and runtime-bound, Chat consent is current, the current media
pipeline describes images and its selected provider/model supports vision.
The owner selects a bounded ordinary JPEG variant (at most 2 MiB and
2048 pixels per side); spoiler, secret, animated, sticker-bearing,
forwarded, and unsupported variants are rejected. A bounded ordinary owner
album may combine 2–10 eligible observed JPEG photos or allowlisted documents
(2 MiB total) into one turn, ordered by native message ID. An album of mixed
eligible photo and document members is rejected. No completion signal is
guaranteed by TDLib; late members do not start a second turn and other media may be
unavailable. The same receipt ledger atomically claims the album identity
and every observed member; permanent deletion of a received member retires
the whole pending or active album. Ordinary text remains independent. The sole
native owner verifies correlated DownloadFile and ReadFilePart replies,
without accepting a remote or native filesystem path. Revocation stops
unclaimed work and prevents projecting or delivering late results; no
retry or automatic fallback is added. ZeroClaw does not retain the
photo's inline bytes in conversation history or memory recall/consolidation. TDLib manages its
own local cache independently.

Bounded ordinary UTF-8 plain-text/Markdown, CSV and JSON documents and
PDF files with a recognized PDF signature (up to 2 MiB) use the same admitted
private receipt. Archives, arbitrary files, remote names and filesystem paths
are not admitted. A document is downloaded
only after the actual selected model's native tool protocol and the current
scoped, native persistent file reader are available without prompting. Its
generated content-addressed relative `uploads/<hash>.<ext>` reference is
injected into the current-turn preamble only after workspace path and write-policy authorization.
PDF data is available to the existing file reader via base64; this is not PDF text extraction.
The document intentionally remains a persistent workspace upload after
admission; receipt revocation or permanent message deletion cancels the
current turn, not an already authorized shared upload. A normal subsequent
file-reading tool call and result may be retained according to the agent's normal tool
and history policy. TDLib may independently retain its cache on disk.

Ordinary uncaptioned Ogg/Opus, MP3 and M4A voice notes, and recognized MP3,
M4A, WAV and FLAC audio files (up to 2 MiB, claimed duration 1–300 seconds)
use the same admitted private receipt. The audio signature must agree with the
reported format; generic MP4 video and non-Opus Ogg are not accepted.
Other audio containers and unrecognized MP3 variants are rejected; signature
recognition is not decoding. The exact owning agent must select an available
transcription provider with both transcription and audio processing enabled
before a native download. Only the selected provider receives the bounded
recording; a remote provider may charge for transcription. There is no
alternate provider, retry by the channel, or fallback to TDLib's speech
recognition. Voice notes become spoken user text, and regular audio files
become labelled transcript context. Only the resulting text enters normal
agent history; no raw audio workspace upload, inline history, or transcript
echo is created. TDLib can independently retain the native cache. A rejected
or stale transfer is not dispatched; a static diagnostic records unavailable
audio without logging the content.

Only the verified private conversation is supported. No group, history
fetch, arbitrary RPC or unsupported live attachment bytes are admitted.
A previous development text-only Chat marker cannot authorize the current
supported-content Chat policy: the exact paired operator must grant it again
after identity verification. Voice-call consent remains independent.

One final reply can claim one exact actor receipt. Outbound text uses the
shared Telegram Markdown/HTML renderer and the pinned local TDLib parser,
with link previews disabled. Only validated, bounded UTF-16 formatting
entities and HTTP(S) links are accepted; unsupported or invalid formatting
keeps the original literal text in the same typed SendMessage. This creates
no other network request or retry. Document captions and voice notes remain
unchanged. The optional, trusted text-only Partial mode is off by default.
It owns the same original final-reply receipt, creates one message, and edits
or deletes only its confirmed server ID after exact message properties and
current actor authority. The initial placeholder and later eligible edits show
localized lifecycle progress. Status updates share the preview interval and are
coalesced, not guaranteed for every event. Once an answer preview starts, status
cannot replace it, and the final edit contains only the answer. Raw tool status
is not sent. An initially selected document or voice reply stays
final-only. A confirmed text preview cannot be replaced by late staged media
or voice. It never retries an ambiguous write or creates a replacement final
message. Set `channels.telegram_account.<alias>.stream_mode` to `"partial"`
in the existing Behavior configuration to opt in; `"off"` retains final-only
delivery, including eligible media. The selected mode is captured for the
native host generation; a restart may be required. It is not a consent grant.
The native owner starts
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


## Experimental outbound document

Document delivery is a supported operation only for current explicit
staging and receipt authorization. Fresh exact owner-chat verification must
report native document permission, and later
permission updates can refuse a document without revoking ordinary Chat.
The runtime's existing `send_via` tool may stage one policy-authorized file from
the canonical current workspace for this exact bound final reply; it does
not send directly, accept raw paths through the native API, or retry.
The native owner uses the staged bytes in a private 0700 directory/0600
file on Unix, a single typed TDLib document request and exact terminal
receipt. Document attempts allow up to 15 seconds within the existing
receipt lifetime; no duplicate text fallback on failure. A confirmed
terminal success/refusal removes its local snapshot. An ambiguous handoff
seals the owner; verified native shutdown removes the snapshot. If closure
cannot be verified, a private snapshot is retained rather than removed
while TDLib may still be reading it; an operator may clean
`zeroclaw-telegram-upload-*` directories after the process is definitely
closed. TDLib's own file cache is independent. Synthetic native fixtures
prove request construction/receipt behavior, not a live Telegram upload.


## Experimental outbound voice note

For each explicit voice reply, the trusted native host resolves only the exact
owning agent's currently configured, enabled TTS provider from the daemon's
live configuration. The reply is bound to that configuration revision. This is
not a new live voice provider or Voice-call consent. Ordinary text and document
delivery are unchanged. The existing bound reply must explicitly request
voice-only modality, not an attachment, error notice, generic send, or another
recipient. No alternate provider or text fallback is attempted.

Native permission requires both the exact private chat's
`can_send_voice_notes` and the enrolled owner's fresh
`has_restricted_voice_and_video_note_messages = false` metadata. Unknown is
denied; an optional correlated full-info query after text identity verification
never blocks text readiness. Later scoped metadata supersedes the query.
Reserve the one exact bound reply before synthesis, and cancel on expired
receipt, turn/host cancellation, lost voice permission or a changed configuration
revision. A request already
handed to the configured TTS provider may incur its own charges.

The existing TTS synthesis/Opus conversion is reused. Only bounded, nonempty
single-stream mono Ogg/Opus output up to 2 MiB and 300 seconds of measured
container playback is accepted (metadata validation, not full decoding; the
provider may buffer more bytes before the acceptance check). A typed TDLib
voice note has no caption, generated waveform, self-destruct, or second text
message. It uses the same immutable private snapshot, one-shot receipt and
verified-close cleanup as documents. Post-handoff permission loss seals the
owner with Unknown, never replaying a later grant. Local wiremock/typed native
fixtures do not contact a real TTS provider or TDLib.
## Administrator-managed TDLib trust for the web login-only flow (Linux)

A hash displayed in the dashboard describes the local file; it is not approval
to execute it. Managed web login requires an independently trusted Linux
installation. The OS administrator and root-managed system package/loader
configuration are inside the trust boundary.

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
At native load the runtime rechecks the protected raw cache paths, currently
mapped objects, exact declared artifact/bundled pins and the actual daemon's
loader directives. It does not repeat the installer dependency traversal on
every load.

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
or replace their path ancestors. On Linux a blank account native library
setting resolves directly to this managed path; no per-account override is
required. An explicit administrator override must match a protected trusted
pin before native load. Existing protected
enrollments and pending login scopes must not silently move to another library
or digest: if an existing exact scope does not match, use an explicit repair
or enrollment procedure instead. Experimental pending records from older
unmerged versions cannot be reused if the exact format/path does not match.
With the daemon stopped and after verifying that the account is disabled and
has no published enrollment, the administrator can move its private state
directory to a protected backup outside the active account directory, restart
the daemon, and configure credentials and sign in again. Do not delete or
move another account's state, the general config secret store, or a saved
enrolled account under this pending-draft recovery procedure.

The runtime refuses automatic trust before native load on unsupported platforms,
missing/changed pins, writable paths, unprotected dependencies, or unsafe
process/loader context. Standard root-protected system libraries are trusted
as part of the OS administrator boundary; OS upgrades may require a daemon
restart but not new enrollment consent. Independently verified nonstandard
bundled dependencies require explicit --bundled-library PATH=SHA256 pins.
This is not protection against a malicious OS administrator or a process
already executing arbitrary code as the service user. An unsigned adjacent
manifest or a binary's post-load reported version is not a trust anchor.
