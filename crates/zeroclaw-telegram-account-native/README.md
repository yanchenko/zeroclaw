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
canonical runtime binding are reapplied by the actor. The host accepts plain
ordinary private text, the Unicode representation of regular emoji, and
metadata-only regular stickers (static, TGS animation, or WebM video).
The sticker's format and associated emoji reach the agent; artwork, file
identifiers, sticker-set names, and premium animation bytes do not. It does
not download or visually interpret stickers. A trusted local caller may
separately opt in to static photo ingress using
`NativeAccountHost::open_with_photo_ingress`. The default host remains
text/sticker-only. Photo media is unavailable unless the exact receipt is
admitted and runtime-bound, Chat consent is current, the current media
pipeline describes images and its selected provider/model supports vision.
The owner selects a bounded ordinary JPEG variant (at most 2 MiB and
2048 pixels per side); spoiler, secret, animated, sticker-bearing,
forwarded, album, and unsupported variants are rejected. The sole
native owner verifies correlated DownloadFile and ReadFilePart replies,
without accepting a remote or native filesystem path. Revocation stops
unclaimed work and prevents projecting or delivering late results; no
retry or automatic fallback is added. ZeroClaw does not retain the
photo's inline bytes in conversation history or memory recall/consolidation. TDLib manages its
own local cache independently.

A separate `AccountChannelOptions::documents` opt-in passed to
`NativeAccountHost::open_with_media_ingress` admits bounded ordinary UTF-8
plain-text/Markdown documents (up to 2 MiB). PDF, archives, arbitrary files,
remote names and filesystem paths are not admitted. A document is downloaded
only after the actual selected model's native tool protocol and the current
scoped, native persistent file reader are available without prompting. Its
generated content-addressed relative `uploads/<hash>.txt` reference is
injected into the current-turn preamble only after workspace path and write-policy authorization.
The document intentionally remains a persistent workspace upload after
admission; receipt revocation or permanent message deletion cancels the
current turn, not an already authorized shared upload. A normal subsequent
file-reading tool call and result may be retained according to the agent's normal tool
and history policy. TDLib may independently retain its cache on disk.

Separate default-off trusted `AccountChannelOptions::voice_notes` and
`audio_files` opt-ins admit ordinary uncaptioned Ogg/Opus voice notes and
recognized MP3 audio files (up to 2 MiB, claimed duration 1–300 seconds).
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

No outbound sticker, file, sound, attachment, group, voice, other media,
draft, QR, credential persistence, or arbitrary RPC is provided.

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
