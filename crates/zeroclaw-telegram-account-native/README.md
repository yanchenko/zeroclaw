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


## Experimental outbound document

A trusted host may explicitly opt in by calling
`NativeAccountHost::open_with_outbound_documents`. Ordinary text is unchanged
and no daemon/configuration factory enables this by default. Fresh exact
owner-chat verification must report native document permission, and later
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
