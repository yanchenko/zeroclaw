//! Offline GPT-Live primary WebSocket contract. Compiled only in tests;
//! no transport, credentials, billing, configuration or agent execution.
//! Reference: https://developers.openai.com/api/reference/resources/live/primary-websocket
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Map, Number, Value, json};
use std::{collections::HashSet, fmt};
use uuid::Uuid;

const MODEL: &str = "gpt-live-1.2";
const MAX_WIRE: usize = 256 * 1024;
const MAX_AUDIO_BYTES: usize = 96_000;
const MAX_TRANSCRIPT_BYTES: usize = 32 * 1024;
const MAX_FRAGMENTS: usize = 256;
const MAX_EVENT_IDS: usize = 2048;
const MAX_DELEGATIONS: usize = 64;
const MAX_ID: usize = 512;
// Conservative bytes limit for this prototype, not exact token counting.
const MAX_RESULT_BYTES: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fault {
    Invalid,
    Limit,
    Duplicate,
    NotReady,
    Closed,
    Busy,
    Stale,
    UnsupportedAuth,
    Provider,
}
type Result<T> = std::result::Result<T, Fault>;

/// Neither ChatGPT plan voice nor explicitly paid project API is enabled
/// by this offline slice. No alternative route is selected implicitly.
#[derive(Clone, Copy)]
pub(super) enum AuthMode {
    OfflineFixture,
    ExplicitProjectApi,
    ChatGptPlanVoice,
}

// Reject decoded duplicate keys at every nesting level. Raw size and the
// standard serde_json recursion limit bound the parser input.
struct Unique(Value);
impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Unique;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("unique-key JSON")
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> std::result::Result<Unique, E> {
                Ok(Unique(Value::Bool(v)))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> std::result::Result<Unique, E> {
                Ok(Unique(Value::Number(v.into())))
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> std::result::Result<Unique, E> {
                Ok(Unique(Value::Number(v.into())))
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> std::result::Result<Unique, E> {
                Number::from_f64(v)
                    .map(|n| Unique(Value::Number(n)))
                    .ok_or_else(|| E::custom("invalid number"))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<Unique, E> {
                Ok(Unique(Value::String(v.into())))
            }
            fn visit_string<E: de::Error>(self, v: String) -> std::result::Result<Unique, E> {
                Ok(Unique(Value::String(v)))
            }
            fn visit_unit<E: de::Error>(self) -> std::result::Result<Unique, E> {
                Ok(Unique(Value::Null))
            }
            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut a: A,
            ) -> std::result::Result<Unique, A::Error> {
                let mut out = Vec::new();
                while let Some(v) = a.next_element::<Unique>()? {
                    out.push(v.0);
                }
                Ok(Unique(Value::Array(out)))
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut a: A,
            ) -> std::result::Result<Unique, A::Error> {
                let mut out = Map::new();
                while let Some((k, v)) = a.next_entry::<String, Unique>()? {
                    if out.contains_key(&k) {
                        return Err(de::Error::custom("duplicate key"));
                    }
                    out.insert(k, v.0);
                }
                Ok(Unique(Value::Object(out)))
            }
        }
        d.deserialize_any(V)
    }
}
fn parse(raw: &[u8]) -> Result<Value> {
    if raw.is_empty() || raw.len() > MAX_WIRE {
        return Err(Fault::Limit);
    }
    serde_json::from_slice::<Unique>(raw)
        .map(|v| v.0)
        .map_err(|_| Fault::Invalid)
}
fn string<'a>(v: &'a Value, name: &str, cap: usize) -> Result<&'a str> {
    v.get(name)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= cap && !s.contains('\0'))
        .ok_or(Fault::Invalid)
}
fn optional_id<'a>(v: &'a Value, name: &str) -> Result<Option<&'a str>> {
    match v.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(_) => string(v, name, MAX_ID).map(Some),
    }
}
fn unsigned(v: &Value, name: &str) -> Result<u64> {
    v.get(name).and_then(Value::as_u64).ok_or(Fault::Invalid)
}
// The documented resource status is active even on session.closed.
fn resolved_session(v: &Value) -> Result<&str> {
    let id = string(v, "id", MAX_ID)?;
    let format = v.pointer("/audio/format").ok_or(Fault::Invalid)?;
    let output = v.pointer("/audio/output").ok_or(Fault::Invalid)?;
    let delegation = v.get("delegation").ok_or(Fault::Invalid)?;
    if unsigned(v, "expires_at")? == 0 {
        return Err(Fault::Invalid);
    }
    if string(v, "status", 32)? != "active"
        || string(v, "model", 128)? != MODEL
        || string(v, "speech_eagerness", 32)? != "medium"
        || string(format, "type", 32)? != "audio/pcm"
        || unsigned(format, "rate")? != 24_000
        || string(output, "voice", 128)? != "marin"
        || string(delegation, "type", 32)? != "client"
        || v.get("store")
            .is_some_and(|store| store != &Value::Bool(false))
        || output
            .get("gain_db")
            .is_some_and(|gain| gain.as_f64() != Some(0.0))
    {
        return Err(Fault::NotReady);
    }
    Ok(id)
}
fn range(v: &Value) -> Result<(u64, u64)> {
    let start = unsigned(v, "start_ms")?;
    let end = unsigned(v, "end_ms")?;
    if start > end {
        return Err(Fault::Invalid);
    }
    Ok((start, end))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Role {
    User,
    Assistant,
}
#[derive(Clone)]
pub(super) struct Fragment {
    pub role: Role,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}
// Correlation, not authorization. One key names the exact local call,
// physical provider session and delegation revision. IDs never select tools.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct TaskKey {
    call: Uuid,
    session: String,
    delegation: String,
    revision: u64,
}
pub(super) struct Work {
    pub key: TaskKey,
    pub offset_ms: u64,
    pub context: Vec<Fragment>,
}
pub(super) enum Event {
    Ready,
    Transcript,
    Work(Work),
    Audio(Vec<i16>),
    CommentaryAccepted,
    Closed { requested: bool },
    Ignored,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    New,
    Starting,
    Ready,
    Closing,
    Closed,
}
struct Active {
    key: TaskKey,
    pending_event: Option<String>,
}

/// Single owning task serializes state transitions. Canonical local
/// generation, provider session ID, transcript and active delegation
/// are created here, not inferred from alias or model-generated data.
/// Returned Work is not yet admitted to the actual agent dispatcher.
pub(super) struct LiveContract {
    call: Uuid,
    phase: Phase,
    session: Option<String>,
    expires_at: Option<u64>,
    revision: u64,
    active: Option<Active>,
    event_ids: HashSet<String>,
    delegations: HashSet<String>,
    fragments: Vec<Fragment>,
    transcript_bytes: usize,
}
impl LiveContract {
    pub(super) fn new(auth: AuthMode) -> Result<Self> {
        if !matches!(auth, AuthMode::OfflineFixture) {
            return Err(Fault::UnsupportedAuth);
        }
        Ok(Self {
            call: Uuid::new_v4(),
            phase: Phase::New,
            session: None,
            expires_at: None,
            revision: 0,
            active: None,
            event_ids: HashSet::new(),
            delegations: HashSet::new(),
            fragments: Vec::new(),
            transcript_bytes: 0,
        })
    }
    pub(super) fn call_id(&self) -> Uuid {
        self.call
    }
    pub(super) fn expires_at(&self) -> Option<u64> {
        self.expires_at
    }
    pub(super) fn start(&mut self, instructions: &str) -> Result<Value> {
        if self.phase != Phase::New {
            return Err(Fault::NotReady);
        }
        if instructions.is_empty() || instructions.len() > 4096 || instructions.contains('\0') {
            return Err(Fault::Invalid);
        }
        self.phase = Phase::Starting;
        Ok(
            json!({"type":"session.start","event_id":"zc-start","session":{
                "model":MODEL,"instructions":instructions,"speech_eagerness":"medium","store":false,
                "audio":{"format":{"type":"audio/pcm","rate":24000},"output":{"voice":"marin"}},
                "delegation":{"type":"client"}
            }}),
        )
    }
    fn ready(&self) -> Result<()> {
        match self.phase {
            Phase::Ready => Ok(()),
            Phase::Closed | Phase::Closing => Err(Fault::Closed),
            _ => Err(Fault::NotReady),
        }
    }
    fn record(&mut self, v: &Value) -> Result<()> {
        let id = string(v, "event_id", MAX_ID)?;
        if self.event_ids.contains(id) {
            return Err(Fault::Duplicate);
        }
        if self.event_ids.len() >= MAX_EVENT_IDS {
            return Err(Fault::Limit);
        }
        self.event_ids.insert(id.to_owned());
        Ok(())
    }
    pub(super) fn input_pcm(&self, pcm: &[i16; 480]) -> Result<Value> {
        self.ready()?;
        let mut bytes = [0u8; 960];
        for (sample, b) in pcm.iter().zip(bytes.chunks_exact_mut(2)) {
            b.copy_from_slice(&sample.to_le_bytes());
        }
        // Primary microphone append has no remote acknowledgement.
        Ok(json!({"type":"session.input_audio.append","audio":STANDARD.encode(bytes)}))
    }
    /// Protocol/control failure closes this exact object. A future driver
    /// must discard the transport, settle its receipts, and not replay.
    pub(super) fn receive(&mut self, raw: &[u8]) -> Result<Event> {
        if self.phase == Phase::Closed {
            return Err(Fault::Closed);
        }
        let result = parse(raw).and_then(|v| self.apply(v));
        if result.is_err() {
            self.hard_stop();
        }
        result
    }
    fn apply(&mut self, v: Value) -> Result<Event> {
        v.as_object().ok_or(Fault::Invalid)?;
        let kind = string(&v, "type", 128)?;
        if kind == "error" || kind == "transport.failed" {
            return Err(Fault::Provider);
        }
        if kind == "session.closed" {
            self.record(&v)?;
            let s = v.get("session").ok_or(Fault::Invalid)?;
            if self.session.as_deref() != Some(resolved_session(s)?) {
                return Err(Fault::Stale);
            }
            let reason = string(&v, "reason", 64)?;
            if !matches!(
                reason,
                "close_requested" | "expired" | "content" | "remote_hangup" | "connection_lost"
            ) {
                return Err(Fault::Invalid);
            }
            let usage = v.get("usage").ok_or(Fault::Invalid)?;
            let seconds = unsigned(usage, "seconds")?;
            for field in ["active_seconds", "paused_seconds", "video_seconds"] {
                if usage.get(field).is_some() && unsigned(usage, field)? > seconds {
                    return Err(Fault::Invalid);
                }
            }
            if let (Some(active), Some(paused)) =
                (usage.get("active_seconds"), usage.get("paused_seconds"))
            {
                if active
                    .as_u64()
                    .and_then(|a| a.checked_add(paused.as_u64()?))
                    != Some(seconds)
                {
                    return Err(Fault::Invalid);
                }
            }
            if usage
                .get("video_seconds")
                .is_some_and(|v| v.as_u64() != Some(0))
            {
                return Err(Fault::Invalid);
            }
            let requested = self.phase == Phase::Closing
                && reason == "close_requested"
                && optional_id(&v, "client_event_id")? == Some("zc-close");
            self.hard_stop();
            return Ok(Event::Closed { requested });
        }
        if self.phase == Phase::Closing {
            return Ok(Event::Ignored);
        }
        if kind == "session.started" {
            if self.phase != Phase::Starting {
                return Err(Fault::Invalid);
            }
            self.record(&v)?;
            if optional_id(&v, "client_event_id")?.is_some_and(|id| id != "zc-start") {
                return Err(Fault::Stale);
            }
            let s = v.get("session").ok_or(Fault::Invalid)?;
            self.session = Some(resolved_session(s)?.to_owned());
            self.expires_at = Some(unsigned(s, "expires_at")?);
            self.phase = Phase::Ready;
            return Ok(Event::Ready);
        }
        self.ready()?;
        match kind {
            "session.input_transcript.delta" | "session.output_transcript.delta" => {
                self.record(&v)?;
                let text = string(&v, "delta", MAX_TRANSCRIPT_BYTES)?;
                let (start_ms, end_ms) = range(&v)?;
                let bytes = self
                    .transcript_bytes
                    .checked_add(text.len())
                    .ok_or(Fault::Limit)?;
                if bytes > MAX_TRANSCRIPT_BYTES || self.fragments.len() >= MAX_FRAGMENTS {
                    return Err(Fault::Limit);
                }
                let role = if kind == "session.input_transcript.delta" {
                    Role::User
                } else {
                    Role::Assistant
                };
                self.fragments.push(Fragment {
                    role,
                    start_ms,
                    end_ms,
                    text: text.to_owned(),
                });
                self.transcript_bytes = bytes;
                Ok(Event::Transcript)
            }
            "session.delegation.created" => {
                self.record(&v)?;
                let d = v.get("delegation").ok_or(Fault::Invalid)?;
                if string(d, "target", 32)? != "client" || string(d, "type", 32)? != "delegation" {
                    return Err(Fault::Invalid);
                }
                if d.get("response_id").is_some_and(|id| !id.is_null())
                    || d.get("video_frame_count")
                        .is_some_and(|n| n.as_u64() != Some(0))
                {
                    return Err(Fault::Invalid);
                }
                let id = string(d, "id", MAX_ID)?;
                if self.delegations.contains(id) {
                    return Err(Fault::Duplicate);
                }
                if self.active.is_some() {
                    return Err(Fault::Busy);
                }
                if self.delegations.len() >= MAX_DELEGATIONS {
                    return Err(Fault::Limit);
                }
                let offset_ms = unsigned(&v, "offset_ms")?;
                // Observed fragment snapshot, not complete turns. The
                // delegation event itself contains no task prompt.
                let context: Vec<_> = self
                    .fragments
                    .iter()
                    .filter(|f| f.end_ms <= offset_ms)
                    .cloned()
                    .collect();
                if !context
                    .iter()
                    .any(|f| f.role == Role::User && !f.text.trim().is_empty())
                {
                    return Err(Fault::Invalid);
                }
                self.revision = self.revision.checked_add(1).ok_or(Fault::Limit)?;
                let key = TaskKey {
                    call: self.call,
                    session: self.session.clone().ok_or(Fault::NotReady)?,
                    delegation: id.to_owned(),
                    revision: self.revision,
                };
                self.delegations.insert(id.to_owned());
                self.active = Some(Active {
                    key: key.clone(),
                    pending_event: None,
                });
                Ok(Event::Work(Work {
                    key,
                    offset_ms,
                    context,
                }))
            }
            "session.delegation.video.delta" => Err(Fault::Invalid),
            "session.output_audio.delta" => {
                let b64 = string(&v, "delta", MAX_AUDIO_BYTES.div_ceil(3) * 4)?;
                let bytes = STANDARD.decode(b64).map_err(|_| Fault::Invalid)?;
                if bytes.is_empty()
                    || bytes.len() > MAX_AUDIO_BYTES
                    || bytes.len() % 2 != 0
                    || STANDARD.encode(&bytes) != b64
                {
                    return Err(Fault::Invalid);
                }
                // Audio chunks have no per-turn attribution on primary WS.
                // The caller owns bounded buffering and physical playback.
                Ok(Event::Audio(
                    bytes
                        .chunks_exact(2)
                        .map(|b| i16::from_le_bytes([b[0], b[1]]))
                        .collect(),
                ))
            }
            "session.commentary.appended" => {
                self.record(&v)?;
                range(&v)?;
                let Some(id) = optional_id(&v, "client_event_id")? else {
                    return Ok(Event::Ignored);
                };
                if self
                    .active
                    .as_ref()
                    .and_then(|a| a.pending_event.as_deref())
                    != Some(id)
                {
                    return Ok(Event::Ignored);
                }
                self.active = None;
                // Timeline acceptance, not evidence of spoken playback.
                Ok(Event::CommentaryAccepted)
            }
            // Unsupported server metadata is inert; never interpreted as
            // a tool admission, reset, or speech completion.
            _ => Ok(Event::Ignored),
        }
    }
    /// Build one concise command. Caller must separately track its write
    /// and ACK deadline; construction does not imply delivery.
    pub(super) fn result(&mut self, key: TaskKey, text: &str) -> Result<Value> {
        self.ready()?;
        if text.trim().is_empty() || text.len() > MAX_RESULT_BYTES || text.contains('\0') {
            return Err(Fault::Limit);
        }
        let a = self.active.as_mut().ok_or(Fault::Stale)?;
        if a.key != key || a.pending_event.is_some() {
            return Err(Fault::Stale);
        }
        let event_id = format!("zc-result-{}", key.revision);
        a.pending_event = Some(event_id.clone());
        Ok(
            json!({"type":"session.commentary.append","event_id":event_id,
            "delegation_id":key.delegation,"content":text}),
        )
    }
    /// Local cancellation cannot undo an admitted agent effect. If a
    /// result was already constructed, close rather than pretend to
    /// recall it or accept untagged stale audio.
    pub(super) fn cancel(&mut self, key: &TaskKey) -> Result<()> {
        self.ready()?;
        let a = self.active.as_ref().ok_or(Fault::Stale)?;
        if &a.key != key {
            return Err(Fault::Stale);
        }
        if a.pending_event.is_some() {
            self.hard_stop();
        } else {
            self.active = None;
        }
        Ok(())
    }
    pub(super) fn close(&mut self) -> Result<Value> {
        self.ready()?;
        self.phase = Phase::Closing;
        self.active = None;
        Ok(json!({"type":"session.close","event_id":"zc-close"}))
    }
    pub(super) fn hard_stop(&mut self) {
        self.phase = Phase::Closed;
        self.active = None;
        self.fragments.clear();
        self.transcript_bytes = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(s: &mut LiveContract, v: Value) -> Result<Event> {
        s.receive(&serde_json::to_vec(&v).unwrap())
    }
    fn session(id: &str) -> Value {
        json!({"id":id,"status":"active","model":MODEL,"expires_at":1788555600,
            "speech_eagerness":"medium","store":false,
            "audio":{"format":{"type":"audio/pcm","rate":24000},"output":{"voice":"marin"}},
            "delegation":{"type":"client"}})
    }
    fn started(id: &str) -> Value {
        json!({"type":"session.started","event_id":"start-ack","client_event_id":"zc-start",
            "session":session(id)})
    }
    fn closed(id: &str, client: Option<&str>) -> Value {
        json!({"type":"session.closed","event_id":"closed","client_event_id":client,
            "session":session(id),"reason":"close_requested","usage":{"seconds":1}})
    }
    fn ready(s: &mut LiveContract, id: &str) {
        let cmd = s.start("Delegate to the existing agent").unwrap();
        assert_eq!(cmd["type"], "session.start");
        assert_eq!(cmd["session"]["store"], false);
        assert_eq!(cmd["session"]["speech_eagerness"], "medium");
        assert!(matches!(send(s, started(id)), Ok(Event::Ready)));
    }
    fn fixture() -> LiveContract {
        LiveContract::new(AuthMode::OfflineFixture).unwrap()
    }
    fn fragment(s: &mut LiveContract, id: &str, text: &str, end: u64) -> Result<Event> {
        send(
            s,
            json!({"type":"session.input_transcript.delta","event_id":id,
            "delta":text,"start_ms":0,"end_ms":end}),
        )
    }
    fn delegation(id: &str, event: &str) -> Value {
        json!({"type":"session.delegation.created","event_id":event,"offset_ms":10,
            "delegation":{"id":id,"type":"delegation","target":"client"}})
    }
    fn work(s: &mut LiveContract, id: &str, event: &str) -> Work {
        let Ok(Event::Work(w)) = send(s, delegation(id, event)) else {
            panic!("expected work")
        };
        w
    }
    fn ack(s: &mut LiveContract, event: &str, client: Option<&str>) -> Result<Event> {
        send(
            s,
            json!({"type":"session.commentary.appended","event_id":event,
            "client_event_id":client,"start_ms":11,"end_ms":12}),
        )
    }
    #[test]
    fn offline_causal_contract() {
        let mut s = fixture();
        assert!(matches!(s.input_pcm(&[1; 480]), Err(Fault::NotReady)));
        ready(&mut s, "live-a");
        let mic = s.input_pcm(&[7; 480]).unwrap();
        assert_eq!(mic["type"], "session.input_audio.append");
        let bytes = STANDARD.decode(mic["audio"].as_str().unwrap()).unwrap();
        assert_eq!(bytes.len(), 960);
        assert!(bytes.chunks_exact(2).all(|b| b == [7, 0]));
        // Fixture emits transcript and delegation only after exact mic command.
        assert!(matches!(
            fragment(&mut s, "u1", "synthetic owner request", 9),
            Ok(Event::Transcript)
        ));
        assert!(matches!(
            fragment(&mut s, "u2", "later fragment", 11),
            Ok(Event::Transcript)
        ));
        let w = work(&mut s, "del-a", "d1");
        assert_eq!(w.offset_ms, 10);
        assert_eq!(w.context.len(), 1);
        assert_eq!(w.context[0].text, "synthetic owner request");
        assert_eq!(w.context[0].role, Role::User);
        assert_eq!((w.context[0].start_ms, w.context[0].end_ms), (0, 9));
        let command = s.result(w.key.clone(), "verified fixture result").unwrap();
        assert_eq!(command["delegation_id"], "del-a");
        assert_eq!(command["content"], "verified fixture result");
        assert!(matches!(
            ack(&mut s, "wrong-ack", Some("other")),
            Ok(Event::Ignored)
        ));
        assert!(matches!(
            ack(&mut s, "missing-ack", None),
            Ok(Event::Ignored)
        ));
        assert!(matches!(s.result(w.key, "duplicate"), Err(Fault::Stale)));
        assert!(matches!(
            ack(&mut s, "ack", command["event_id"].as_str()),
            Ok(Event::CommentaryAccepted)
        ));
        let Ok(Event::Audio(samples)) = send(
            &mut s,
            json!({"type":"session.output_audio.delta","delta":STANDARD.encode([1u8,0,2,0])}),
        ) else {
            panic!("expected output")
        };
        assert_eq!(samples, vec![1, 2]);
        let close = s.close().unwrap();
        assert_eq!(close["type"], "session.close");
        assert!(matches!(s.input_pcm(&[1; 480]), Err(Fault::Closed)));
        assert!(matches!(
            send(&mut s, closed("live-a", Some("zc-close"))),
            Ok(Event::Closed { requested: true })
        ));
    }
    #[test]
    fn cancelled_or_foreign_result_never_reaches_replacement() {
        let mut a = fixture();
        ready(&mut a, "same");
        fragment(&mut a, "u", "first", 9).unwrap();
        let old = work(&mut a, "del", "d");
        let mut b = fixture();
        ready(&mut b, "same");
        fragment(&mut b, "u", "second", 9).unwrap();
        let new = work(&mut b, "del", "d");
        assert!(matches!(
            b.result(old.key.clone(), "stale"),
            Err(Fault::Stale)
        ));
        a.cancel(&old.key).unwrap();
        assert!(matches!(a.result(old.key, "later"), Err(Fault::Stale)));
        assert!(b.result(new.key.clone(), "current").is_ok());
        b.cancel(&new.key).unwrap();
        assert!(matches!(b.input_pcm(&[0; 480]), Err(Fault::Closed)));
    }
    #[test]
    fn wrong_start_format_fails_closed_and_missing_start_ack_is_allowed() {
        let mut s = fixture();
        s.start("fixture").unwrap();
        let mut wrong = started("a");
        wrong["session"]["audio"]["format"]["rate"] = json!(16000);
        assert!(matches!(send(&mut s, wrong), Err(Fault::NotReady)));
        assert!(matches!(s.input_pcm(&[0; 480]), Err(Fault::Closed)));
        let mut s = fixture();
        s.start("fixture").unwrap();
        let mut no_ack = started("a");
        no_ack.as_object_mut().unwrap().remove("client_event_id");
        assert!(matches!(send(&mut s, no_ack), Ok(Event::Ready)));
    }
    #[test]
    fn session_close_without_matching_ack_is_not_requested_completion() {
        for id in [None, Some("wrong")] {
            let mut s = fixture();
            ready(&mut s, "a");
            s.close().unwrap();
            assert!(matches!(
                send(&mut s, closed("a", id)),
                Ok(Event::Closed { requested: false })
            ));
        }
    }
    #[test]
    fn startup_and_terminal_require_full_resolved_profile() {
        for (field, bad) in [
            ("expires_at", json!(-1)),
            ("expires_at", json!(1.5)),
            ("speech_eagerness", json!("high")),
            ("status", json!("closed")),
            ("model", json!("gpt-live-1.1")),
            ("store", json!(true)),
        ] {
            let mut a = fixture();
            a.start("fixture").unwrap();
            let mut wrong = started("a");
            wrong["session"][field] = bad.clone();
            assert!(send(&mut a, wrong).is_err(), "startup {field}");
            let mut a = fixture();
            ready(&mut a, "a");
            a.close().unwrap();
            let mut wrong = closed("a", Some("zc-close"));
            wrong["session"][field] = bad;
            assert!(send(&mut a, wrong).is_err(), "terminal {field}");
        }
        for field in [
            "expires_at",
            "speech_eagerness",
            "audio",
            "delegation",
            "model",
            "status",
        ] {
            let mut a = fixture();
            a.start("fixture").unwrap();
            let mut wrong = started("a");
            wrong["session"].as_object_mut().unwrap().remove(field);
            assert!(send(&mut a, wrong).is_err(), "missing startup {field}");
            let mut a = fixture();
            ready(&mut a, "a");
            a.close().unwrap();
            let mut wrong = closed("a", Some("zc-close"));
            wrong["session"].as_object_mut().unwrap().remove(field);
            assert!(send(&mut a, wrong).is_err(), "missing terminal {field}");
        }
        for (field, bad) in [("voice", json!("cedar")), ("gain_db", json!(1.0))] {
            let mut a = fixture();
            a.start("fixture").unwrap();
            let mut wrong = started("a");
            wrong["session"]["audio"]["output"][field] = bad.clone();
            assert!(send(&mut a, wrong).is_err(), "startup output {field}");
            let mut a = fixture();
            ready(&mut a, "a");
            a.close().unwrap();
            let mut wrong = closed("a", Some("zc-close"));
            wrong["session"]["audio"]["output"][field] = bad;
            assert!(send(&mut a, wrong).is_err(), "terminal output {field}");
        }
        let mut a = fixture();
        a.start("fixture").unwrap();
        let mut optional_store = started("a");
        optional_store["session"]
            .as_object_mut()
            .unwrap()
            .remove("store");
        assert!(matches!(send(&mut a, optional_store), Ok(Event::Ready)));
    }
    #[test]
    fn malformed_terminal_usage_and_reason_never_confirm_close() {
        for usage in [
            Value::Null,
            json!({}),
            json!({"seconds":-1}),
            json!({"seconds":1.5}),
            json!({"seconds":1,"active_seconds":2}),
            json!({"seconds":3,"active_seconds":1,"paused_seconds":1}),
            json!({"seconds":3,"video_seconds":1}),
        ] {
            let mut a = fixture();
            ready(&mut a, "a");
            a.close().unwrap();
            let mut wrong = closed("a", Some("zc-close"));
            wrong["usage"] = usage;
            assert!(send(&mut a, wrong).is_err());
            assert!(matches!(a.input_pcm(&[0; 480]), Err(Fault::Closed)));
        }
        let mut a = fixture();
        ready(&mut a, "a");
        a.close().unwrap();
        let mut wrong = closed("a", Some("zc-close"));
        wrong.as_object_mut().unwrap().remove("usage");
        assert!(send(&mut a, wrong).is_err());
        let mut a = fixture();
        ready(&mut a, "a");
        a.close().unwrap();
        let mut wrong = closed("a", Some("zc-close"));
        wrong["reason"] = json!("invented");
        assert!(send(&mut a, wrong).is_err());
        for reason in ["expired", "content", "remote_hangup", "connection_lost"] {
            let mut a = fixture();
            ready(&mut a, "a");
            a.close().unwrap();
            let mut event = closed("a", Some("zc-close"));
            event["reason"] = json!(reason);
            assert!(matches!(
                send(&mut a, event),
                Ok(Event::Closed { requested: false })
            ));
        }
    }
    #[test]
    fn client_delegation_rejects_response_id_and_video() {
        for (field, bad) in [
            ("response_id", json!("response-1")),
            ("video_frame_count", json!(1)),
            ("video_frame_count", json!(-1)),
        ] {
            let mut a = fixture();
            ready(&mut a, "a");
            fragment(&mut a, "u", "one", 9).unwrap();
            let mut event = delegation("del", "d");
            event["delegation"][field] = bad;
            assert!(matches!(send(&mut a, event), Err(Fault::Invalid)));
            assert!(matches!(a.input_pcm(&[0; 480]), Err(Fault::Closed)));
        }
        let mut a = fixture();
        ready(&mut a, "a");
        fragment(&mut a, "u", "one", 9).unwrap();
        let mut event = delegation("del", "d");
        event["delegation"]["response_id"] = Value::Null;
        event["delegation"]["video_frame_count"] = json!(0);
        assert!(matches!(send(&mut a, event), Ok(Event::Work(_))));
    }
    #[test]
    fn duplicate_and_busy_delegation_fail_closed() {
        let mut s = fixture();
        ready(&mut s, "a");
        fragment(&mut s, "u", "one", 9).unwrap();
        let _ = work(&mut s, "del", "d");
        assert!(matches!(
            send(&mut s, delegation("different", "d2")),
            Err(Fault::Busy)
        ));
        assert!(matches!(s.input_pcm(&[0; 480]), Err(Fault::Closed)));
        let mut s = fixture();
        ready(&mut s, "a");
        fragment(&mut s, "u", "one", 9).unwrap();
        let w = work(&mut s, "del", "d");
        let c = s.result(w.key, "ok").unwrap();
        ack(&mut s, "ack", c["event_id"].as_str()).unwrap();
        assert!(matches!(
            send(&mut s, delegation("del", "d2")),
            Err(Fault::Duplicate)
        ));
    }
    #[test]
    fn delegation_without_observed_user_transcript_fails_closed() {
        let mut s = fixture();
        ready(&mut s, "a");
        assert!(matches!(
            send(&mut s, delegation("del", "d")),
            Err(Fault::Invalid)
        ));
    }
    #[test]
    fn rejects_duplicate_json_and_transcript_event_ids() {
        assert!(parse(br#"{"type":"one","\u0074ype":"two"}"#).is_err());
        assert!(parse(br#"{"object":{"x":true,"x":false}}"#).is_err());
        assert!(parse(b"{} {}").is_err());
        assert!(matches!(parse(&vec![0; MAX_WIRE + 1]), Err(Fault::Limit)));
        let mut s = fixture();
        ready(&mut s, "a");
        fragment(&mut s, "u", "one", 9).unwrap();
        assert!(matches!(
            fragment(&mut s, "u", "duplicate", 10),
            Err(Fault::Duplicate)
        ));
        assert!(matches!(s.input_pcm(&[0; 480]), Err(Fault::Closed)));
    }
    #[test]
    fn transcript_aggregate_and_fragment_count_bounds() {
        let mut s = fixture();
        ready(&mut s, "a");
        fragment(&mut s, "u", &"x".repeat(MAX_TRANSCRIPT_BYTES), 9).unwrap();
        assert!(matches!(fragment(&mut s, "u2", "x", 9), Err(Fault::Limit)));
        assert!(s.fragments.is_empty());
        let mut s = fixture();
        ready(&mut s, "a");
        for n in 0..MAX_FRAGMENTS {
            fragment(&mut s, &format!("f-{n}"), "x", 9).unwrap();
        }
        assert!(matches!(
            fragment(&mut s, "too-many", "x", 9),
            Err(Fault::Limit)
        ));
        assert!(s.fragments.is_empty());
    }
    #[test]
    fn rejects_bad_pcm_and_result_bound_without_auth_fallback() {
        for invalid in [
            String::from("%%%"),
            STANDARD.encode([1u8]),
            STANDARD.encode(vec![0u8; MAX_AUDIO_BYTES + 2]),
        ] {
            let mut s = fixture();
            ready(&mut s, "a");
            assert!(
                send(
                    &mut s,
                    json!({"type":"session.output_audio.delta","delta":invalid})
                )
                .is_err()
            );
            assert!(matches!(s.input_pcm(&[0; 480]), Err(Fault::Closed)));
        }
        let mut s = fixture();
        ready(&mut s, "a");
        fragment(&mut s, "u", "one", 9).unwrap();
        let w = work(&mut s, "del", "d");
        assert!(matches!(
            s.result(w.key.clone(), &"x".repeat(MAX_RESULT_BYTES + 1)),
            Err(Fault::Limit)
        ));
        assert!(s.result(w.key, "valid").is_ok());
        assert!(matches!(
            LiveContract::new(AuthMode::ExplicitProjectApi),
            Err(Fault::UnsupportedAuth)
        ));
        assert!(matches!(
            LiveContract::new(AuthMode::ChatGptPlanVoice),
            Err(Fault::UnsupportedAuth)
        ));
    }
}
