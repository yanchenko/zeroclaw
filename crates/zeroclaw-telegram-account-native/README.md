# Opt-in native TDLib account channel

This private workspace Rust package is a consumer of the exact generated
TDLib 1.8.73 schema in [tdlib-native](https://github.com/yanchenko/tdlib-native/tree/fc54b92d1043edd8cf178a52c7e4c8fd8b9858f9).
It consumes the actual opt-in ZeroClaw owner Channel, not another dispatcher.
The root opt-in channel feature resolves the pinned source dependencies but
does not load TDLib or activate an account. TDLib's
generated API retains BSL-1.0 provenance; the wrapper and this experiment have
their own license notices. The pinned native response API consumes each
one-shot reply and borrows the exact Pending key; a wrong key cannot orphan
an unrelated outstanding request. Native owner slots still retire only after
exact correlation.

This stage retains synthetic generated identity and terminal-send fixtures.
Incoming text now shares a narrow metadata predicate with an offline
metadata-before-body projection. The capture-composition test checks the
expected epoch and strict post-grant timestamp (same-second messages are
denied), monotonic deadline, and no body decode after denied metadata or
authority. Required scalar fields have no defaults; forbidden objects are
skipped, not materialized. The optional native projection bridge accepts a borrowed native update only
on a dedicated native owner thread, and checks exact client ID before any
metadata decode. The account actor now issues a move-only receive window
before polling with exact worker/authorization/consent identity, enrollment,
grant timestamp and monotonic deadline. The synchronous bounded actor
command inside the callback checks metadata and current authority before
body projection, then the one-use exact receipt and body are submitted
asynchronously to the same actor. The existing prepare transaction checks
the unchanged receipt again before the existing durable admission path.
Same-second or pregrant messages, clock rollback, expired/changed grants,
wrong peers, and mismatched receipts fail closed. A saturated command queue
does not materialize content; an ambiguous timed-out capture seals the actor.
No automatic retry or replay.

The optional `NativeOwner` now owns one supplied native client and drives
a bounded receive step on the same dedicated thread. It requires the exact
actor enrollment and revokes prior identity before receiving. On a fresh Ready
event it submits exactly one batch of read-only getMe/getUser/getChat requests,
correlates each reply to its exact typed native receipt and actor verification
ticket, and projects only identity metadata. It never copies user names, phone
numbers, last messages or drafts. The identity epoch returned by the actor
cannot be replaced by a later reauthorization, and local consent remains an
explicit separate step. Relevant identity, permission, protection, auto-delete,
block or business metadata changes invalidate authority before the next poll.
Unknown/malformed relevant metadata and outer receive failures fail closed;
intentional text rejection is a separate decision. A repeated Ready event
does not automatically retry a failed or expired verification. Closed stops
further polling; dropping the owner seals the actor.

The explicit programmatic `NativeAccountHost` connects the one-shot account
registration to the existing channel supervisor and dispatcher, creates the
trusted caller-supplied native bootstrap on a dedicated thread and drives the
native owner while the independent async runtime remains active. The legacy caller-supplied bootstrap must return before consuming Ready.
An explicit existing-session path now accepts operator-trusted absolute
library/private database paths and separately supplied app credentials and
database key, drives the exact typed SetTdlibParameters request, and requires
both that request's successful receipt and the same client's Ready update
before starting the existing getMe/getUser/getChat verification. The default
existing-session path does not attempt login. An explicitly selected local
login instead supports official phone-number, code and password states; each
native request must have its exact successful reply before the next request,
and only one move-only local input prompt can be outstanding. The native owner
continues receiving auth metadata while waiting; a queued auth change must be
processed before submitting a credential, and any auth change during a prompt
denies it. Other states (email, QR in foreground/phone mode, registration, premium purchase) and failed
requests are unsupported, fail closed with attempted exact Close and never
retry automatically. The bootstrap checks cancellation and deadline.
No default credentials or app identity copying.
Local control can query advisory verified identity, prepare a move-only
consent ticket tied to the exact identity and consent revision, explicitly
grant with that ticket in one actor command, or revoke Chat consent. Explicit
local denial also invalidates pending tickets when Chat was already disabled. Shutdown seals actor authority, retires pending work as Unknown,
submits Close once, and requires the exact Close reply and Closed observation
in either order within a bound. A client already observed Closed is reported
separately; timeout or canceled run is not clean shutdown proof. NativeOwner
also consumes its sole outbound receiver,
checks exact actor handoff and terminal authority, submits one typed send
request only after an idle native receive, and correlates same-client local
pending and final metadata. A queued unrelated event is not an idle receive:
pending revocation can be processed before any new handoff. Local
pending/quick ACK is never delivery. A bounded early map and retired temp-ID
quarantine reject stale, ambiguous or conflicting results; Unknown seals
send authority without retry. No message bodies or server error messages are
decoded for outbound correlation. No host activation or native library load has been executed in tests,
and local interactive login has not been executed against a real account. No credentials, live messages, calls, or network
during tests. A revocation after successful capture cannot retract already
projected text, but makes submission fail.

Use the workspace lockfile and explicit features:

```sh
cargo test --locked -p zeroclaw-telegram-account-native --no-default-features
cargo test --locked -p zeroclaw-telegram-account-native --features native-projection --lib --tests
```

The owner and typed submission reducer use the same narrow metadata
predicates. Offline fixtures exercise actor handoff and terminal completion
and both local/terminal orders; actual native execution awaits a separately
authorized host test. The opt-in `native-calls` feature adds the pinned tgcalls source adapter
(df4f4a63a47677ce2958bb69018fc28793b9e486), requiring an explicitly provided,
locally built trusted shim. No binary download or default activation.
`NativeAccountHost::run_with_tgcalls` receives a trusted real broker media
port factory. Only after a pre-poll Voice grant, exact incoming owner
metadata, explicit local acceptance and current actor lease may it issue the
one typed AcceptCall. The matching Ready key/server projection and exact
accept reply precede engine creation. Local call ID and nonzero signed
persistent unique ID, actor generation and the physical ClientId are checked;
denied/terminal offers never become leases. Incoming call updates do not carry
a server creation timestamp; the grant check is at the native receive
boundary, not proof that the server offer was created after consent. Explicit
local acceptance is still required. Voice and Chat grants remain separate. Signaling is exact-client/current-lease only, bounded and ordered
with one outstanding native signaling receipt. An explicitly approved local
outgoing call reserves the same actor generation before the one typed
CreateCall request. The exact returned local CallId and matching nonzero
persistent ID/owner/direction bind that generation once; initial unique ID
zero is not remote answer. Only bounded early metadata is retained before
the receipt; Ready or signaling bodies cannot be replayed. The bound outgoing
path never invokes AcceptCall, and tgcalls uses its actual outgoing direction.
If local creation outcome is unknown, retire and end the native host rather
than repeat it; only a known exact local ID may be discarded. Group/video
calls are not supported.

Only reference protocol 11.0.0 and layers 65–92 are advertised. Reflector
server conversion follows the released Telegram Desktop mapping, with
bounded host/port/credential/expanded server count; unsupported configuration
or protocol fails closed. Call keys are not logged or persisted. Actual
server configuration and live compatibility are not yet verified.

The tgcalls engine stays on the sole native owner thread, uses the actual
48 kHz 10 ms PCM API and one media port per accepted lease. New acceptance
requires an idle receive; existing call media and signaling progress also
after processing unrelated safe events. After bounded initial negotiation, the clock uses fixed 10ms cadence;
it stops on a missed cadence, failure/full/closed or reconnecting after establishment, and stops instead of
pretending to retract native audio after an interruption epoch change.
The pinned ABI3 native capture API atomically discards stale samples and
returns monotonic native sequence and age, measured at queue pop. The owner
rejects nonmonotonic sequences, resets local pairing on gaps and drops
capture after a conservative 20ms deadline subtracting queue age from the
time before FFI. The concrete broker port must preserve that deadline through
pairing/conversion and check before enqueue. An ABI1 or ABI2 library cannot be loaded as ABI3.
The shared speech provider's concrete PCM bridge/owned dispatcher route must
be connected at integrated branch validation; this package does not create
another agent loop. Native stop clears queues but its documented Drop can
still wait; no hard wall deadline or remote audio retraction is claimed.
Host bootstrap and real account/call execution, integrated broker path, final
workspace packaging and user environment validation remain pending. No automatic retry, arbitrary native RPC, Bot API
changes, tgcalls or combined distribution.


### Explicit local foreground command (Unix)

Build the opt-in source feature and use a dedicated local configuration with a
single enrolled account and one existing enabled agent; other active channels
and the SOP runtime are refused on this foreground path. Example profile:

```toml
[channels.telegram_account.personal]
enabled = true
account_generation = 1
self_id = 123456789
owner_id = 234567890
owner_chat_id = 234567890
api_id = 12345
native_library = "/absolute/trusted/libtdjson.so"
state_directory = "/absolute/private/telegram-account"
```

The existing owner agent must list `channels = ["telegram_account.personal"]`
under its `[agents.<alias>]` table. Supply your explicit numeric enrollment
and your own authorized application API ID; example numbers are placeholders.
The state directory has mode 0700, with separate `tdlib/` and
`receipts.sqlite`. Use the same enrollment generation and state across
restarts; a deliberate re-enrollment needs new private state.

```sh
cargo run --locked --features channel-telegram-account -- channel telegram-account --alias personal --trust-native-library
```

Add `--login` only to deliberately permit first-use phone/code/password
authentication and create missing private state directories. The local
terminal asks for application API hash and database encryption key when no
remembered record is available. An explicit `--remember-credentials` uses
ZeroClaw’s existing encrypted local SecretStore; records are saved only
after exact identity verification, reused without re-entry, and never grant
Chat or Voice. Authentication secrets are masked, not command-line
arguments or plaintext profile values. The operator explicitly trusts the library and its
native dependencies. After verification, press G and approve the exact
displayed owner to grant Chat, R to revoke, or Q to stop. Entering login
credentials never grants Chat. The daemon and generic one-shot send do not
activate this account.

For an explicitly configured voice route, build with
`channel-telegram-account-calls` and use the separately verified local ABI3
scheduler shim. Set `voice_channel = "speech_to_speech.<alias>"` and add
that exact enabled voice alias to the same owner agent. Start the same
foreground command with `--allow-voice-provider`; each session still needs
an explicit Chat/Voice grant and an individual incoming/outgoing call
approval. Grant V, revoke X, review an incoming call A/D, approve an
outgoing call O, or stop Q. A remembered credential record is not a grant.

The experimental subscription-only GPT route additionally requires
`channel-telegram-account-gpt-subscription`, the eligible GPT voice profile,
and an exact existing `--gpt-subscription-profile openai-codex:NAME` plus
explicit session confirmation. One authorized exchange is consumed per
individually approved call generation;
no paid API fallback or retries. Grok requires an eligible named subscription
and independently verified inclusion, explicitly acknowledged with
`--confirm-grok-subscription-entitlement`; no API-key fallback. The local
Grok call cap is 15 minutes. Gemini uses its configured explicit native-audio
provider authorization, not a substitution for a subscription route.

This opt-in source integration is not a combined binary distribution or
license clearance. The web-managed daemon remains text-only: a configured
voice profile does not imply a web Voice grant or automatic call acceptance.

### Local web enrollment (experimental)

The separate root feature `channel-telegram-account-web` includes the
ordinary-account text wizard in the existing daemon's Integrations page:

```sh
cargo build --locked --no-default-features --features channel-telegram-account-web
```

Start the existing paired local daemon using its normal configuration.
This is not a second foreground dispatcher. The web wizard is available
only to an authenticated administrator on a direct loopback browser
connection. Open, forwarded and relay connections are refused; state-changing
requests require the same dashboard origin. A configured enabled agent is
required. Native code is never uploaded through the dashboard: the wizard
uses the existing local profile's configured library, or an installed
`lib/libtdjson.dylib` (macOS) / `lib/libtdjson.so` under the configuration
root. Confirm its SHA-256 and trusted native dependencies before load.

For a new account, select the agent, enter the official application ID/hash
once, and choose the private peer by an active public Telegram username.
The server generates a random 32-byte database key, saves provisional
credentials before opening the database, and presents the exact resulting
self/peer/private-chat IDs for confirmation. A saved authorized session is
reused without a login prompt. For first-time authorization, the default
is TDLib's official QR login: scan it in a signed-in Telegram app under
Settings → Devices → Link Desktop Device. Choose phone and verification
code before Connect if QR is unavailable; TDLib does not support switching
from its active QR confirmation state to a phone request. Restart the
process after canceling an already started setup to try the other method.
A requested two-step password is still collected locally. Native TDLib
rotates QR links; only the latest locally encoded matrix reaches the
paired, no-store web dashboard, and it is cleared when authorization
changes or the attempt ends. Never share a login QR. No external QR service,
contact list or message history is used. The registered Telegram application's
API ID/hash remain required by TDLib for either login method; they are
not the user's phone credentials.
The same dedicated native owner thread remains alive through confirmation
and transfer into the ordinary supervised channel registration on config reload.

To import a foreground profile, use its existing alias and owner agent.
Enter its original API hash and database key once; the verified numerical
enrollment, account generation, database directory, receipt database and
canonical history route remain unchanged. The wizard does not delete,
reset or copy the Telegram database. An existing voice association is
preserved but its standalone voice factory is suppressed: text consent
does not enable calling.

The ordinary account uses ZeroClaw's existing SecretStore, the same
ChaCha20-Poly1305 encrypted local storage used for application API keys.
The master key is the existing private configuration directory's
`.secret_key`; no additional credential backend is introduced. The
scope-bound encrypted record is written atomically with restrictive
permissions in the private Telegram state directory. A foreground session
that has already remembered its exact credentials can migrate that record
without re-entering the hash or database key. This is same-user local file
protection, not a hardware-backed guarantee. Configuration
contains only the non-secret web-managed marker and public enrollment
metadata, never the application hash, database key, login code or 2FA
password.
A new API hash/database key are not requested every process restart. If the
existing Telegram session needs reauthentication, the local web prompts are
presented using the saved application credentials. A changed library digest
requires explicit trust and renewed owner confirmation; the protected
credentials are reused and the old remembered grant is retired.

The separate private-text checkbox authorizes only the exact verified owner,
account, private chat and registered agent. Remembered consent requires both
the protected enrollment record and a matching private positive grant marker;
a new process still independently revalidates identity and current local
operator authority and sets a fresh receive-time grant. Revocation first
revokes the live actor, then removes the marker and clears the protected
record. If neither durable write can be confirmed, the owner stops and the
operation reports failure rather than claiming revocation was saved. Old
pregrant messages are never replayed. Phone/code entry, native loading and
voice permissions remain separate from text consent.

The pinned TDLib wrapper claims one process-wide native loading lifetime.
A failed/cancelled setup or stopped native owner requires an actual daemon
process restart before another activation; an in-process reload is not a
second native load. The saved session and provisional recovery credentials
are retained. Voice permissions and call acceptance remain explicit
separate controls; the web text wizard does not enable or auto-answer calls.
The existing terminal workflow remains available for profiles that have not
been migrated to the web-managed daemon.
