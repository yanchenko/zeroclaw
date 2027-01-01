//! Bounded Grok Voice protocol, for the official API WebSocket.
//! Public contract:
//! https://docs.grok.com/developers/model-capabilities/audio/speech-to-speech
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::collections::HashSet;
#[cfg(test)]
use zeroclaw_config::providers::GrokLiveSpeechProviderConfig;
use zeroclaw_config::providers::GrokLiveVoice;

const MIC_BYTES: usize = 640; // 20 ms, 16 kHz, signed PCM16 mono.
const MAX_AUDIO_BYTES: usize = 96_000;
const MAX_WIRE: usize = 256 * 1024;
const MAX_ARGS: usize = 4096;
const MAX_RESULT: usize = 16 * 1024;
const MAX_ID: usize = 512;
// Session duration is independently bounded to 15 minutes. Budget ample
// events for continuous 20 ms audio, plus control and transcript events.
const MAX_EVENTS: usize = 131_072;
const MAX_RESPONSES: usize = 4096;
const MAX_CALLER_ITEMS: usize = 4096;
// Per response, not the call: two minutes of 24 kHz PCM16.
const MAX_AUDIO_TOTAL: usize = 24_000 * 2 * 120;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Fault {
    Invalid,
    NotReady,
    Closed,
    Stale,
    Busy,
    Duplicate,
    Limit,
}
type Result<T> = std::result::Result<T, Fault>;
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Event {
    Ignored,
    /// A wire event is accepted, but its transcript coverage is not established.
    ObservationGap,
    Ready,
    Consult {
        response_id: String,
        call_id: String,
        prompt: String,
    },
    Audio(Vec<u8>),
    Interrupted(String),
    Transcript(String),
    CallerCommitted,
    CallerTranscript(String),
    EndSession {
        call_id: String,
    },
}
#[derive(PartialEq, Eq)]
enum Phase {
    New,
    Starting,
    Ready,
    Closed,
}
struct Response {
    id: String,
    completed: bool,
    drained: bool,
    interrupted: bool,
    purged: bool,
    transcript: bool,
    audio_bytes: usize,
}
struct Call {
    id: String,
    end: bool,
    output_prepared: bool,
    output_sent: bool,
}
pub(super) struct GrokContract {
    generation: u64,
    model: String,
    phase: Phase,
    session_id: Option<String>,
    conversation_id: Option<String>,
    requested: Option<Value>,
    response: Option<Response>,
    call: Option<Call>,
    events: HashSet<String>,
    received_events: usize,
    pending_caller: HashSet<String>,
    retired_caller: HashSet<String>,
    responses: HashSet<String>,
    calls: HashSet<String>,
}
fn bounded_string<'a>(value: &'a Value, key: &str, limit: usize) -> Result<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty() && s.len() <= limit && !s.contains('\0'))
        .ok_or(Fault::Invalid)
}
fn parse(raw: &[u8], limit: usize) -> Result<Value> {
    if raw.is_empty() || raw.len() > limit {
        return Err(Fault::Limit);
    }
    super::voice_wire_json::parse_unique(raw).map_err(|_| Fault::Invalid)
}
impl GrokContract {
    #[cfg(test)]
    pub(super) fn new(generation: u64) -> Self {
        Self::with_model(generation, GrokLiveSpeechProviderConfig::DEFAULT_MODEL)
    }

    pub(super) fn with_model(generation: u64, model: &str) -> Self {
        Self {
            generation,
            model: model.to_owned(),
            phase: Phase::New,
            session_id: None,
            conversation_id: None,
            requested: None,
            response: None,
            call: None,
            events: HashSet::new(),
            received_events: 0,
            pending_caller: HashSet::new(),
            retired_caller: HashSet::new(),
            responses: HashSet::new(),
            calls: HashSet::new(),
        }
    }
    pub(super) fn can_setup(&self) -> bool {
        self.phase == Phase::New && self.session_id.is_some() && self.conversation_id.is_some()
    }
    pub(super) fn completed_response(&self) -> Option<&str> {
        self.response
            .as_ref()
            .filter(|r| r.completed && !r.drained && !r.interrupted)
            .map(|r| r.id.as_str())
    }
    pub(super) fn is_closed(&self) -> bool {
        self.phase == Phase::Closed
    }
    fn ready(&self) -> Result<()> {
        match self.phase {
            Phase::Ready => Ok(()),
            Phase::Closed => Err(Fault::Closed),
            _ => Err(Fault::NotReady),
        }
    }
    pub(super) fn setup(&mut self, instructions: &str, voice: &str) -> Result<Value> {
        if self.phase != Phase::New
            || self.session_id.is_none()
            || self.conversation_id.is_none()
            || self.generation == 0
        {
            return Err(Fault::NotReady);
        }
        if instructions.trim().is_empty()
            || instructions.len() > MAX_ARGS
            || instructions.contains('\0')
            || !GrokLiveVoice::supports(voice)
        {
            return Err(Fault::Invalid);
        }
        let tools=super::broker_tools().into_iter().map(|decl|json!({
            "type":"function","name":decl.name,"description":decl.description,"parameters":decl.parameters
        })).collect::<Vec<_>>();
        let session = json!({"instructions":instructions,"voice":voice,"turn_detection":{"type":"server_vad"},
            "resumption":{"enabled":false},"audio":{"input":{"format":{"type":"audio/pcm","rate":16000},"transport":"json"},
            "output":{"format":{"type":"audio/pcm","rate":24000},"transport":"json"}},"tools":tools});
        self.requested = Some(session.clone());
        self.phase = Phase::Starting;
        Ok(json!({"type":"session.update","session":session}))
    }
    pub(super) fn receive(&mut self, raw: &[u8]) -> Result<Event> {
        if self.phase == Phase::Closed {
            return Err(Fault::Closed);
        }
        let result = self.receive_inner(raw);
        if result.is_err() {
            self.close();
        }
        result
    }
    fn receive_inner(&mut self, raw: &[u8]) -> Result<Event> {
        let v = parse(raw, MAX_WIRE)?;
        let kind = bounded_string(&v, "type", MAX_ID)?;
        if self.received_events >= MAX_EVENTS {
            return Err(Fault::Limit);
        }
        self.received_events += 1;
        let caller_observation = matches!(
            kind,
            "input_audio_buffer.committed" | "conversation.item.input_audio_transcription.completed"
        );
        if caller_observation {
            self.ready()?;
        }
        let event = match bounded_string(&v, "event_id", MAX_ID) {
            Ok(event) => event,
            Err(_) if caller_observation => return Ok(self.caller_gap(&v)),
            Err(fault) => return Err(fault),
        };
        if !self.events.insert(event.to_owned()) {
            if caller_observation {
                return Ok(self.caller_gap(&v));
            }
            return Err(Fault::Duplicate);
        }
        match kind {
            "session.created" if self.phase == Phase::New && self.session_id.is_none() => {
                self.session_id = Some(bounded_string(&v["session"], "id", MAX_ID)?.to_owned());
                return Ok(Event::Ignored);
            }
            "conversation.created"
                if self.phase == Phase::New
                    && self.session_id.is_some()
                    && self.conversation_id.is_none() =>
            {
                self.conversation_id =
                    Some(bounded_string(&v["conversation"], "id", MAX_ID)?.to_owned());
                return Ok(Event::Ignored);
            }
            "session.updated" if self.phase == Phase::Starting => {
                let session = &v["session"];
                if Some(bounded_string(session, "id", MAX_ID)?) != self.session_id.as_deref() {
                    return Err(Fault::Stale);
                }
                let expected = self.requested.as_ref().ok_or(Fault::NotReady)?;
                // The provider can include unrelated defaults in its response.
                // Compare effective settings, not a byte-for-byte setup echo.
                let model_matches = session.get("model").is_none_or(|value| {
                    value.as_str().is_some_and(|actual| {
                        actual == self.model
                            || (self.model == "grok-voice-latest" && actual == "grok-voice-3.0")
                    })
                });
                let audio_matches =
                    [("input", 16000), ("output", 24000)]
                        .into_iter()
                        .all(|(direction, rate)| {
                            let audio = &session["audio"][direction];
                            audio["format"]["type"] == "audio/pcm"
                                && audio["format"]["rate"] == rate
                                && audio.get("transport").is_none_or(|value| value == "json")
                        });
                let tools_match = session["tools"]
                    .as_array()
                    .zip(expected["tools"].as_array())
                    .is_some_and(|(actual, expected)| {
                        actual.len() == expected.len()
                            && expected.iter().all(|tool| {
                                actual.iter().any(|item| {
                                    item["type"] == "function"
                                        && item["name"] == tool["name"]
                                        && item["parameters"] == tool["parameters"]
                                })
                            })
                    });
                // Resumption defaults to disabled. An explicit malformed or
                // enabled setting is not equivalent to the documented default.
                let resumption_disabled = session.get("resumption").is_none_or(|value| {
                    value.as_object().is_some_and(|settings| {
                        settings
                            .get("enabled")
                            .is_none_or(|enabled| enabled.as_bool() == Some(false))
                    })
                });
                if !model_matches
                    || !audio_matches
                    || !tools_match
                    || session["voice"] != expected["voice"]
                    || session["instructions"] != expected["instructions"]
                    || session["turn_detection"]["type"] != "server_vad"
                    || !resumption_disabled
                {
                    return Err(Fault::Invalid);
                }
                self.requested = None;
                self.phase = Phase::Ready;
                return Ok(Event::Ready);
            }
            _ => {}
        }
        self.ready()?;
        match kind {
            "response.created" => {
                if self.response.is_some() || self.call.is_some() {
                    return Err(Fault::Busy);
                }
                let id = bounded_string(&v["response"], "id", MAX_ID)?.to_owned();
                if self.responses.len() >= MAX_RESPONSES {
                    return Err(Fault::Limit);
                }
                if !self.responses.insert(id.clone()) {
                    return Err(Fault::Duplicate);
                }
                self.response = Some(Response {
                    id,
                    completed: false,
                    drained: false,
                    interrupted: false,
                    purged: false,
                    transcript: false,
                    audio_bytes: 0,
                });
                Ok(Event::Ignored)
            }
            "response.output_audio.delta" => {
                let id = bounded_string(&v, "response_id", MAX_ID)?;
                if self.is_interrupted(id) {
                    return Ok(Event::Ignored);
                }
                let r = self.active(id)?;
                let encoded = bounded_string(&v, "delta", MAX_AUDIO_BYTES.div_ceil(3) * 4)?;
                let pcm = STANDARD.decode(encoded).map_err(|_| Fault::Invalid)?;
                if pcm.is_empty() || pcm.len() % 2 != 0 || pcm.len() > MAX_AUDIO_BYTES {
                    return Err(Fault::Invalid);
                }
                r.audio_bytes = r
                    .audio_bytes
                    .checked_add(pcm.len())
                    .filter(|size| *size <= MAX_AUDIO_TOTAL)
                    .ok_or(Fault::Limit)?;
                Ok(Event::Audio(pcm))
            }
            "response.output_audio_transcript.done" => {
                let id = bounded_string(&v, "response_id", MAX_ID)?;
                if self.is_interrupted(id) {
                    return Ok(Event::Ignored);
                }
                let r = self.active(id)?;
                if r.transcript {
                    return Err(Fault::Duplicate);
                }
                let transcript = bounded_string(&v, "transcript", MAX_RESULT)?.to_owned();
                r.transcript = true;
                Ok(Event::Transcript(transcript))
            }
            "response.function_call_arguments.done" => {
                let id = bounded_string(&v, "response_id", MAX_ID)?;
                self.active(id)?;
                if self.is_interrupted(id) || self.call.is_some() {
                    return Err(Fault::Busy);
                }
                let call_id = bounded_string(&v, "call_id", MAX_ID)?.to_owned();
                if self.calls.len() >= MAX_RESPONSES {
                    return Err(Fault::Limit);
                }
                if !self.calls.insert(call_id.clone()) {
                    return Err(Fault::Duplicate);
                }
                let args = parse(
                    bounded_string(&v, "arguments", MAX_ARGS)?.as_bytes(),
                    MAX_ARGS,
                )?;
                let name = bounded_string(&v, "name", MAX_ID)?;
                let fields = args.as_object().ok_or(Fault::Invalid)?;
                let event = match name {
                    "consult_agent" if fields.len() == 1 => Event::Consult {
                        response_id: id.to_owned(),
                        call_id: call_id.clone(),
                        prompt: bounded_string(&args, "prompt", MAX_ARGS)?.to_owned(),
                    },
                    "end_session" if fields.is_empty() => Event::EndSession {
                        call_id: call_id.clone(),
                    },
                    _ => return Err(Fault::Invalid),
                };
                self.call = Some(Call {
                    id: call_id,
                    end: name == "end_session",
                    output_prepared: false,
                    output_sent: false,
                });
                Ok(event)
            }
            "response.done" => {
                let id = bounded_string(&v["response"], "id", MAX_ID)?;
                let cancelled = v["response"]["status"] == "cancelled";
                if !cancelled && v["response"]["status"] != "completed" {
                    return Err(Fault::Invalid);
                }
                self.active(id)?;
                let event = if cancelled {
                    self.interrupt_response()?
                } else {
                    Event::Ignored
                };
                let r = self.active(id)?;
                r.completed = true;
                let missing = r.audio_bytes > 0 && !r.transcript;
                if r.interrupted && r.purged {
                    self.response = None;
                }
                Ok(if matches!(event, Event::Ignored) && missing {
                    Event::ObservationGap
                } else {
                    event
                })
            }
            // Documented intermediate notifications do not grant authority,
            // create actions, or release the continuation gate.
            "response.output_item.added"
            | "response.output_item.done"
            | "response.content_part.added"
            | "response.content_part.done"
            | "response.output_audio.done"
            | "response.output_audio_transcript.delta"
            | "response.function_call_arguments.delta" => {
                let id = bounded_string(&v, "response_id", MAX_ID)?;
                if !self.is_interrupted(id) {
                    self.active(id)?;
                }
                Ok(Event::Ignored)
            }
            "conversation.item.added" | "input_audio_buffer.speech_stopped" => Ok(Event::Ignored),
            "input_audio_buffer.committed" => {
                let Ok(id) = bounded_string(&v, "item_id", MAX_ID) else {
                    return Ok(Event::ObservationGap);
                };
                if self.pending_caller.contains(id)
                    || self.retired_caller.contains(id)
                    || self.caller_items_full()
                {
                    return Ok(self.caller_gap(&v));
                }
                self.pending_caller.insert(id.to_owned());
                Ok(Event::CallerCommitted)
            }
            "conversation.item.input_audio_transcription.completed" => {
                let Ok(id) = bounded_string(&v, "item_id", MAX_ID) else {
                    return Ok(Event::ObservationGap);
                };
                if !self.pending_caller.remove(id) {
                    return Ok(self.caller_gap(&v));
                }
                // Retire first, even for a malformed final. Only a previously
                // committed, exact input item can establish caller provenance.
                self.retired_caller.insert(id.to_owned());
                if v.get("content_index")
                    .is_some_and(|index| index.as_u64() != Some(0))
                {
                    return Ok(Event::ObservationGap);
                }
                Ok(match bounded_string(&v, "transcript", MAX_RESULT) {
                    Ok(text) => Event::CallerTranscript(text.to_owned()),
                    Err(_) => Event::ObservationGap,
                })
            }
            "input_audio_buffer.speech_started" => self.interrupt_response(),
            _ => Err(Fault::Invalid),
        }
    }
    pub(super) fn has_pending_caller(&self) -> bool {
        !self.pending_caller.is_empty()
    }

    fn caller_items_full(&self) -> bool {
        self.pending_caller.len() + self.retired_caller.len() >= MAX_CALLER_ITEMS
    }

    fn caller_gap(&mut self, value: &Value) -> Event {
        if let Ok(id) = bounded_string(value, "item_id", MAX_ID) {
            // Retire any known item or remember an unbound completion. Never
            // evict or reopen an ID, including after the bounded budget fills.
            if self.pending_caller.remove(id) || !self.caller_items_full() {
                self.retired_caller.insert(id.to_owned());
            }
        }
        Event::ObservationGap
    }

    fn is_interrupted(&self, id: &str) -> bool {
        self.response
            .as_ref()
            .is_some_and(|r| r.id == id && r.interrupted)
    }

    fn interrupt_response(&mut self) -> Result<Event> {
        // An already offered tool can have external effects. Do not guess
        // whether cancelling model speech has revoked that tool.
        if self.call.is_some() {
            return Err(Fault::Busy);
        }
        let Some(r) = self.response.as_mut() else {
            return Ok(Event::Ignored);
        };
        if r.interrupted {
            return Ok(Event::Ignored);
        }
        r.interrupted = true;
        Ok(Event::Interrupted(r.id.clone()))
    }

    fn active(&mut self, id: &str) -> Result<&mut Response> {
        self.response
            .as_mut()
            .filter(|r| r.id == id && !r.completed)
            .ok_or(Fault::Stale)
    }
    pub(super) fn microphone(&self, pcm: &[u8]) -> Result<Value> {
        self.ready()?;
        if self.call.is_some() {
            return Err(Fault::Busy);
        }
        if pcm.len() != MIC_BYTES {
            return Err(Fault::Invalid);
        }
        Ok(json!({"type":"input_audio_buffer.append","audio":STANDARD.encode(pcm)}))
    }
    /// Creates one output frame. Creating JSON is not evidence of transmission;
    /// the caller must report successful handoff via output_sent.
    pub(super) fn complete(&mut self, generation: u64, id: &str, result: &str) -> Result<Value> {
        self.ready()?;
        if generation != self.generation {
            return Err(Fault::Stale);
        }
        let call = self
            .call
            .as_mut()
            .filter(|c| c.id == id && !c.output_prepared)
            .ok_or(Fault::Stale)?;
        if result.trim().is_empty() || result.len() > MAX_RESULT || result.contains('\0') {
            return Err(Fault::Invalid);
        }
        call.output_prepared = true;
        Ok(
            json!({"type":"conversation.item.create","item":{"type":"function_call_output","call_id":id,
            "output":json!({"result":result}).to_string()}}),
        )
    }
    pub(super) fn output_sent(&mut self, generation: u64, id: &str) -> Result<()> {
        self.ready()?;
        if generation != self.generation {
            return Err(Fault::Stale);
        }
        let call = self
            .call
            .as_mut()
            .filter(|c| c.id == id && c.output_prepared && !c.output_sent)
            .ok_or(Fault::Stale)?;
        call.output_sent = true;
        Ok(())
    }
    pub(super) fn playback_drained(&mut self, generation: u64, id: &str) -> Result<bool> {
        self.ready()?;
        if generation != self.generation {
            return Err(Fault::Stale);
        }
        if self.is_interrupted(id) {
            return Ok(false); // exact interrupted response, never normal drain
        }
        let r = self
            .response
            .as_mut()
            .filter(|r| r.id == id && r.completed && !r.drained)
            .ok_or(Fault::Stale)?;
        r.drained = true;
        if self.call.is_none() {
            self.response = None;
        }
        Ok(true)
    }

    pub(super) fn playback_purged(&mut self, generation: u64, id: &str) -> Result<()> {
        self.ready()?;
        if generation != self.generation {
            return Err(Fault::Stale);
        }
        let r = self
            .response
            .as_mut()
            .filter(|r| r.id == id && r.interrupted && !r.purged)
            .ok_or(Fault::Stale)?;
        r.purged = true;
        if r.completed {
            self.response = None;
        }
        Ok(())
    }

    pub(super) fn continuation(&mut self) -> Option<Value> {
        if self.phase != Phase::Ready
            || !self
                .response
                .as_ref()
                .is_some_and(|r| r.completed && r.drained && !r.interrupted)
            || !self.call.as_ref().is_some_and(|c| c.output_sent)
        {
            return None;
        }
        let call = self.call.take()?;
        self.response = None;
        if call.end {
            self.close();
            return None;
        }
        Some(json!({"type":"response.create"}))
    }
    pub(super) fn close(&mut self) {
        self.phase = Phase::Closed;
        self.requested = None;
        self.response = None;
        self.call = None;
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn receive(s: &mut GrokContract, value: Value) -> Result<Event> {
        s.receive(&serde_json::to_vec(&value).unwrap())
    }

    fn created(s: &mut GrokContract) {
        assert_eq!(
            receive(
                s,
                json!({"type":"session.created","event_id":"s","session":{"id":"session-fixture"}})
            )
            .unwrap(),
            Event::Ignored
        );
        assert_eq!(receive(s, json!({"type":"conversation.created","event_id":"c","conversation":{"id":"conversation-fixture"}})).unwrap(),Event::Ignored);
    }
    fn configure(s: &mut GrokContract) -> Value {
        created(s);
        s.setup(
            "Delegate to the existing agent",
            GrokLiveSpeechProviderConfig::DEFAULT_VOICE,
        )
        .unwrap()
    }
    fn ready(s: &mut GrokContract) -> Value {
        let setup = configure(s);
        let mut session = setup["session"].clone();
        session["id"] = json!("session-fixture");
        session["model"] = json!("grok-voice-3.0");
        session["turn_detection"]["threshold"] = json!(0.5);
        session["audio"]["input"]
            .as_object_mut()
            .unwrap()
            .remove("transport");
        assert_eq!(
            receive(
                s,
                json!({"type":"session.updated","event_id":"ready","session":session})
            )
            .unwrap(),
            Event::Ready
        );
        setup
    }
    fn response(s: &mut GrokContract, response: &str, event: &str) {
        assert_eq!(
            receive(
                s,
                json!({"type":"response.created","event_id":event,"response":{"id":response}})
            )
            .unwrap(),
            Event::Ignored
        );
    }
    fn tool(response: &str, call: &str, event: &str, name: &str, arguments: &str) -> Value {
        json!({"type":"response.function_call_arguments.done","event_id":event,"response_id":response,"call_id":call,"name":name,"arguments":arguments})
    }
    fn done(s: &mut GrokContract, response: &str) {
        assert_eq!(receive(s,json!({"type":"response.done","event_id":"done","response":{"id":response,"status":"completed"}})).unwrap(),Event::Ignored);
    }

    #[test]
    fn grok_interrupted_response_retires_only_after_terminal_and_purge() {
        for terminal_first in [false, true] {
            let mut s = GrokContract::new(7);
            ready(&mut s);
            response(&mut s, "old", "old-start");
            if terminal_first {
                assert_eq!(
                    receive(&mut s, json!({"type":"response.done","event_id":"cut","response":{"id":"old","status":"cancelled"}})).unwrap(),
                    Event::Interrupted("old".into())
                );
            } else {
                assert_eq!(
                    receive(
                        &mut s,
                        json!({"type":"input_audio_buffer.speech_started","event_id":"vad"})
                    )
                    .unwrap(),
                    Event::Interrupted("old".into())
                );
                assert_eq!(
                    receive(&mut s, json!({"type":"response.output_audio.delta","event_id":"late-audio","response_id":"old","delta":"AQACAA=="})).unwrap(),
                    Event::Ignored
                );
            }
            assert!(s.completed_response().is_none());
            assert!(s.continuation().is_none());
            assert!(!s.playback_drained(7, "old").unwrap());
            s.playback_purged(7, "old").unwrap();
            if !terminal_first {
                assert_eq!(
                    receive(&mut s, json!({"type":"response.done","event_id":"cut","response":{"id":"old","status":"cancelled"}})).unwrap(),
                    Event::Ignored
                );
            }
            assert!(s.continuation().is_none());
            response(&mut s, "new", "new-start");
            done(&mut s, "new");
            assert_eq!(s.completed_response(), Some("new"));
        }
    }

    #[test]
    fn grok_broker_setup_uses_exact_approved_functions() {
        let mut s = GrokContract::new(1);
        assert!(s.microphone(&vec![0; MIC_BYTES]).is_err());
        let setup = ready(&mut s);
        assert_eq!(setup["type"], "session.update");
        assert_eq!(setup["session"]["voice"], "eve");
        assert_eq!(setup["session"]["turn_detection"]["type"], "server_vad");
        assert_eq!(
            setup["session"]["audio"]["input"]["format"],
            json!({"type":"audio/pcm","rate":16000})
        );
        assert_eq!(
            setup["session"]["audio"]["output"]["format"],
            json!({"type":"audio/pcm","rate":24000})
        );
        assert_eq!(setup["session"]["resumption"]["enabled"], false);
        let tools = setup["session"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0]["name"], "consult_agent");
        assert_eq!(tools[0]["type"], "function");
        assert_eq!(tools[0]["parameters"]["required"], json!(["prompt"]));
        assert_eq!(tools[1]["name"], "end_session");
        assert_eq!(
            tools[1]["parameters"],
            json!({"type":"object","properties":{}})
        );
        let declarations = super::super::broker_tools();
        assert_eq!(tools[0]["description"], declarations[0].description);
        assert_eq!(tools[0]["parameters"], declarations[0].parameters);
        assert_eq!(tools[1]["description"], declarations[1].description);
        assert_eq!(tools[1]["parameters"], declarations[1].parameters);
        assert!(s.microphone(&vec![0; MIC_BYTES - 2]).is_err());
        assert_eq!(
            s.microphone(&vec![0; MIC_BYTES]).unwrap()["type"],
            "input_audio_buffer.append"
        );
    }

    #[test]
    fn grok_one_consult_result_then_done_and_playback_before_continuation() {
        let mut s = GrokContract::new(7);
        ready(&mut s);
        response(&mut s, "r", "r-start");
        assert_eq!(
            receive(
                &mut s,
                tool(
                    "r",
                    "call",
                    "func",
                    "consult_agent",
                    r#"{"prompt":"synthetic request"}"#
                )
            )
            .unwrap(),
            Event::Consult {
                response_id: "r".into(),
                call_id: "call".into(),
                prompt: "synthetic request".into()
            }
        );
        assert!(s.continuation().is_none());
        assert!(s.complete(6, "call", "wrong generation").is_err());
        assert!(s.complete(7, "other", "wrong call").is_err());
        let output = s.complete(7, "call", "synthetic result").unwrap();
        assert_eq!(output["type"], "conversation.item.create");
        assert_eq!(output["item"]["type"], "function_call_output");
        assert_eq!(output["item"]["call_id"], "call");
        assert_eq!(
            serde_json::from_str::<Value>(output["item"]["output"].as_str().unwrap()).unwrap(),
            json!({"result":"synthetic result"})
        );
        assert!(s.continuation().is_none());
        done(&mut s, "r");
        assert!(s.continuation().is_none());
        assert!(s.playback_drained(7, "other").is_err());
        s.playback_drained(7, "r").unwrap();
        assert!(s.continuation().is_none());
        assert!(s.output_sent(6, "call").is_err());
        s.output_sent(7, "call").unwrap();
        assert_eq!(s.continuation(), Some(json!({"type":"response.create"})));
        assert!(s.continuation().is_none());
        assert!(s.complete(7, "call", "duplicate").is_err());
    }

    #[test]
    fn grok_rejects_overlap_stale_duplicate_and_malformed_tools() {
        for bad in [
            tool("other", "call", "f", "consult_agent", r#"{"prompt":"x"}"#),
            tool("r", "call", "f", "shell", r#"{"prompt":"x"}"#),
            tool(
                "r",
                "call",
                "f",
                "consult_agent",
                r#"{"prompt":"x","other":true}"#,
            ),
            tool(
                "r",
                "call",
                "f",
                "consult_agent",
                r#"{"prompt":"x","prompt":"y"}"#,
            ),
        ] {
            let mut s = GrokContract::new(1);
            ready(&mut s);
            response(&mut s, "r", "start");
            assert!(receive(&mut s, bad).is_err());
            assert!(s.continuation().is_none());
        }
        let mut s = GrokContract::new(1);
        ready(&mut s);
        response(&mut s, "r", "start");
        let first = tool("r", "call", "f", "consult_agent", r#"{"prompt":"x"}"#);
        assert!(matches!(
            receive(&mut s, first.clone()),
            Ok(Event::Consult { .. })
        ));
        assert!(receive(&mut s, first).is_err());
        assert!(
            receive(
                &mut s,
                tool("r", "other", "f2", "consult_agent", r#"{"prompt":"x"}"#)
            )
            .is_err()
        );
        assert!(s.continuation().is_none());
    }

    #[test]
    fn grok_distinct_overlapping_calls_and_retired_call_ids_fail_closed() {
        let mut s = GrokContract::new(1);
        ready(&mut s);
        response(&mut s, "r", "start");
        assert!(matches!(
            receive(
                &mut s,
                tool("r", "call", "f", "consult_agent", r#"{"prompt":"x"}"#)
            ),
            Ok(Event::Consult { .. })
        ));
        assert_eq!(
            receive(
                &mut s,
                tool("r", "other", "f2", "consult_agent", r#"{"prompt":"y"}"#)
            ),
            Err(Fault::Busy)
        );
        assert!(s.complete(1, "call", "late result").is_err());
        assert!(s.continuation().is_none());
        let mut s = GrokContract::new(1);
        ready(&mut s);
        response(&mut s, "r", "start");
        assert!(matches!(
            receive(
                &mut s,
                tool("r", "call", "f", "consult_agent", r#"{"prompt":"x"}"#)
            ),
            Ok(Event::Consult { .. })
        ));
        s.complete(1, "call", "result").unwrap();
        s.output_sent(1, "call").unwrap();
        done(&mut s, "r");
        s.playback_drained(1, "r").unwrap();
        assert!(s.continuation().is_some());
        response(&mut s, "r2", "start2");
        assert_eq!(
            receive(
                &mut s,
                tool("r2", "call", "f2", "consult_agent", r#"{"prompt":"x"}"#)
            ),
            Err(Fault::Duplicate)
        );
        assert!(s.continuation().is_none());
    }

    #[test]
    fn grok_stale_playback_drain_cannot_unlock_replacement_generation() {
        let mut previous = GrokContract::new(1);
        ready(&mut previous);
        response(&mut previous, "reused-response", "start");
        done(&mut previous, "reused-response");
        previous.close();

        let mut replacement = GrokContract::new(2);
        ready(&mut replacement);
        response(&mut replacement, "reused-response", "start");
        assert!(matches!(
            receive(
                &mut replacement,
                tool(
                    "reused-response",
                    "call",
                    "f",
                    "consult_agent",
                    r#"{"prompt":"x"}"#
                )
            ),
            Ok(Event::Consult { .. })
        ));
        replacement.complete(2, "call", "result").unwrap();
        replacement.output_sent(2, "call").unwrap();
        done(&mut replacement, "reused-response");
        assert_eq!(
            replacement.playback_drained(1, "reused-response"),
            Err(Fault::Stale)
        );
        assert!(replacement.continuation().is_none());
        replacement.playback_drained(2, "reused-response").unwrap();
        assert_eq!(
            replacement.continuation(),
            Some(json!({"type":"response.create"}))
        );
    }

    #[test]
    fn grok_session_ack_uses_disabled_resumption_default_without_accepting_invalid_values() {
        for (resumption, accepted) in [
            (None, true),
            (Some(json!({})), true),
            (Some(json!({"enabled":false})), true),
            (Some(json!({"enabled":true})), false),
            (Some(json!({"enabled":"false"})), false),
            (Some(json!({"enabled":null})), false),
            (Some(json!(false)), false),
            (Some(json!(null)), false),
        ] {
            let mut contract = GrokContract::new(1);
            let setup = configure(&mut contract);
            let mut session = setup["session"].clone();
            session["id"] = json!("session-fixture");
            if let Some(value) = resumption {
                session["resumption"] = value;
            } else {
                session.as_object_mut().unwrap().remove("resumption");
            }
            assert_eq!(
                receive(
                    &mut contract,
                    json!({"type":"session.updated","event_id":"ready","session":session})
                ),
                if accepted {
                    Ok(Event::Ready)
                } else {
                    Err(Fault::Invalid)
                }
            );
        }
    }

    #[test]
    fn grok_bad_setup_ack_and_end_session_cannot_continue() {
        let mut s = GrokContract::new(1);
        let setup = configure(&mut s);
        let mut wrong = setup["session"].clone();
        wrong["id"] = json!("other-session");
        assert!(
            receive(
                &mut s,
                json!({"type":"session.updated","event_id":"ready","session":wrong})
            )
            .is_err()
        );
        assert!(s.microphone(&vec![0; MIC_BYTES]).is_err());
        let mut s = GrokContract::new(1);
        ready(&mut s);
        response(&mut s, "r", "start");
        assert_eq!(
            receive(&mut s, tool("r", "end", "f", "end_session", "{}")).unwrap(),
            Event::EndSession {
                call_id: "end".into()
            }
        );
        let output = s.complete(1, "end", "ended").unwrap();
        assert_eq!(output["item"]["call_id"], "end");
        s.output_sent(1, "end").unwrap();
        done(&mut s, "r");
        s.playback_drained(1, "r").unwrap();
        assert!(s.continuation().is_none());
        assert!(s.microphone(&vec![0; MIC_BYTES]).is_err());
    }

    #[test]
    fn grok_audio_is_bounded_and_never_before_ready() {
        let mut s = GrokContract::new(1);
        let frame = json!({"type":"response.output_audio.delta","event_id":"a","response_id":"r","delta":"AAE="});
        assert!(receive(&mut s, frame.clone()).is_err());
        let mut s = GrokContract::new(1);
        ready(&mut s);
        response(&mut s, "r", "start");
        assert_eq!(receive(&mut s, frame).unwrap(), Event::Audio(vec![0, 1]));
        assert_eq!(receive(&mut s,json!({"type":"response.output_audio_transcript.done","event_id":"t","response_id":"r","transcript":"synthetic transcript"})).unwrap(),Event::Transcript("synthetic transcript".into()));
        assert!(receive(&mut s,json!({"type":"response.output_audio.delta","event_id":"odd","response_id":"r","delta":"AA=="})).is_err());
        let mut s = GrokContract::new(1);
        ready(&mut s);
        response(&mut s, "r", "start");
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        assert!(receive(&mut s,json!({"type":"response.output_audio.delta","event_id":"large","response_id":"r","delta":STANDARD.encode(vec![0;MAX_AUDIO_BYTES+2])})).is_err());
        s.close();
        assert!(s.microphone(&vec![0; MIC_BYTES]).is_err());
        assert!(s.continuation().is_none());
    }
}
