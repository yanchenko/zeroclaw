//! Selective TDLib one-to-one call metadata and bounded negotiated material.
//! Ready and signaling projection may only be invoked inside the borrowed
//! callback after exact current call lease/client checks.
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{
    Deserialize,
    de::{self, SeqAccess, Visitor},
};
use tdlib_native::{Bytes, Int53, Int64, api::types::CallProtocol};
use zeroclaw_channels::telegram_account::AccountEnrollment;
use zeroize::{Zeroize, Zeroizing};

pub(super) const VOICE_VERSION: &str = "11.0.0";
pub(super) const MIN_LAYER: i32 = 65;
pub(super) const MAX_LAYER: i32 = 92;
pub(super) const MAX_SIGNAL: usize = 65_536;

#[derive(Deserialize)]
pub(super) struct CallHeaderEnvelope {
    pub call: CallHeader,
}
#[derive(Deserialize)]
pub(super) struct CallHeader {
    #[serde(rename = "@type")]
    kind: String,
    pub id: i32,
    pub unique_id: Int64,
    user_id: Int53,
    is_outgoing: bool,
    is_video: bool,
    state: Tag,
}
#[derive(Deserialize)]
struct Tag {
    #[serde(rename = "@type")]
    kind: String,
}
impl CallHeader {
    pub(super) fn correct_owner(&self, owner: AccountEnrollment) -> bool {
        self.owner_matches(owner, false) && self.unique_id.0 != 0
    }

    pub(super) fn owner_matches(&self, owner: AccountEnrollment, outgoing: bool) -> bool {
        self.kind == "call"
            && self.id > 0
            && super::id(owner.owner_id).ok() == Some(self.user_id)
            && self.is_outgoing == outgoing
            && !self.is_video
    }
    pub(super) fn owner_id(&self) -> Option<u64> {
        u64::try_from(self.user_id.get()).ok()
    }
    pub(super) fn state(&self) -> &str {
        &self.state.kind
    }
    pub(super) fn matches(&self, id: i32, unique: i64) -> bool {
        self.id == id && self.unique_id.0 == unique
    }
}

pub(super) fn protocol() -> CallProtocol {
    CallProtocol::CallProtocol {
        udp_p2p: true,
        udp_reflector: true,
        min_layer: MIN_LAYER,
        max_layer: MAX_LAYER,
        library_versions: vec![VOICE_VERSION.into()],
    }
}

#[derive(Deserialize)]
pub(super) struct ReadyEnvelope {
    call: ReadyCall,
}
#[derive(Deserialize)]
struct ReadyCall {
    id: i32,
    unique_id: Int64,
    state: ReadyState,
}
#[derive(Deserialize)]
struct ReadyState {
    #[serde(rename = "@type")]
    kind: String,
    protocol: PeerProtocol,
    #[serde(deserialize_with = "bounded_servers")]
    servers: Vec<Server>,
    encryption_key: Key,
    allow_p2p: bool,
}
struct Key([u8; 256]);
impl Drop for Key {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}
impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let raw = Zeroizing::new(String::deserialize(d)?);
        if raw.len() != 344 {
            return Err(de::Error::custom("invalid call key length"));
        }
        let decoded = Zeroizing::new(
            STANDARD
                .decode(raw.as_bytes())
                .map_err(|_| de::Error::custom("invalid call key"))?,
        );
        let canonical = Zeroizing::new(STANDARD.encode(decoded.as_slice()));
        if canonical.as_str() != raw.as_str() {
            return Err(de::Error::custom("invalid call key encoding"));
        }
        let key: [u8; 256] = decoded
            .as_slice()
            .try_into()
            .map_err(|_| de::Error::custom("invalid call key length"))?;
        Ok(Self(key))
    }
}
#[derive(Deserialize)]
struct PeerProtocol {
    #[serde(rename = "@type")]
    kind: String,
    udp_p2p: bool,
    udp_reflector: bool,
    min_layer: i32,
    max_layer: i32,
    #[serde(deserialize_with = "bounded_versions")]
    library_versions: Vec<String>,
}
#[derive(Deserialize)]
struct Server {
    #[serde(rename = "@type")]
    kind: String,
    id: Int64,
    ip_address: String,
    ipv6_address: String,
    port: i32,
    #[serde(rename = "type")]
    server_type: ServerType,
}
#[derive(Deserialize)]
struct ServerType {
    #[serde(rename = "@type")]
    kind: String,
    peer_tag: Option<BoundedBytes<16>>,
    is_tcp: Option<bool>,
    username: Option<String>,
    password: Option<String>,
    supports_turn: Option<bool>,
    supports_stun: Option<bool>,
}
impl Drop for ServerType {
    fn drop(&mut self) {
        self.username.zeroize();
        self.password.zeroize();
        if let Some(tag) = self.peer_tag.as_mut() {
            tag.0.zeroize();
        }
    }
}
fn bounded_vec<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>, const N: usize>(
    d: D,
) -> std::result::Result<Vec<T>, D::Error> {
    struct Bounded<T, const N: usize>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>, const N: usize> Visitor<'de> for Bounded<T, N> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("bounded list")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Vec<T>, A::Error> {
            let mut out = Vec::new();
            while let Some(value) = seq.next_element()? {
                if out.len() >= N {
                    return Err(de::Error::custom("call list bound"));
                }
                out.push(value);
            }
            Ok(out)
        }
    }
    d.deserialize_seq(Bounded::<T, N>(std::marker::PhantomData))
}
fn bounded_servers<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Vec<Server>, D::Error> {
    bounded_vec::<D, Server, 32>(d)
}
fn bounded_versions<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Vec<String>, D::Error> {
    bounded_vec::<D, String, 8>(d)
}

struct BoundedBytes<const N: usize>(Vec<u8>);
impl<'de, const N: usize> Deserialize<'de> for BoundedBytes<N> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let raw = String::deserialize(d)?;
        if raw.len() > 4 * N.div_ceil(3) {
            return Err(de::Error::custom("call byte field bound"));
        }
        let bytes: Bytes = serde_json::from_value(serde_json::Value::String(raw))
            .map_err(|_| de::Error::custom("call bytes invalid"))?;
        if bytes.0.is_empty() || bytes.0.len() > N {
            return Err(de::Error::custom("call bytes length"));
        }
        Ok(Self(bytes.0))
    }
}
#[derive(Deserialize)]
pub(super) struct SignalHeader {
    pub call_id: i32,
}
#[derive(Deserialize)]
pub(super) struct SignalEnvelope {
    pub call_id: i32,
    data: BoundedBytes<MAX_SIGNAL>,
}
impl SignalEnvelope {
    pub(super) fn into_data(self) -> Vec<u8> {
        self.data.0
    }
}

/// Already-authorized negotiated readiness. Never Debug, Serialize or log.
/// Only the actual opted-in media engine (or offline fixture) retains its
/// negotiated connection material; projection-only builds discard it.
#[non_exhaustive]
pub struct VoiceReady {
    #[cfg(any(test, feature = "native-calls"))]
    key: Key,
    #[cfg(any(test, feature = "native-calls"))]
    pub(super) servers: Vec<VoiceServer>,
    #[cfg(any(test, feature = "native-calls"))]
    pub(super) max_layer: i32,
    #[cfg(any(test, feature = "native-calls"))]
    pub(super) enable_p2p: bool,
}
impl VoiceReady {
    #[cfg(all(test, feature = "gpt-subscription-rtc", unix))]
    pub(super) fn local_fixture(key: [u8; 256]) -> Self {
        Self {
            key: Key(key),
            servers: Vec::new(),
            max_layer: MAX_LAYER,
            enable_p2p: true,
        }
    }
    #[cfg(any(test, feature = "native-calls"))]
    pub(super) fn key(&self) -> &[u8; 256] {
        &self.key.0
    }
}
pub(super) struct VoiceServer {
    #[cfg(any(test, feature = "native-calls"))]
    pub id: u8,
    #[cfg(any(test, feature = "native-calls"))]
    pub host: String,
    #[cfg(any(test, feature = "native-calls"))]
    pub port: u16,
    #[cfg(any(test, feature = "native-calls"))]
    pub login: String,
    #[cfg(any(test, feature = "native-calls"))]
    pub password: String,
    #[cfg(any(test, feature = "native-calls"))]
    pub is_turn: bool,
    #[cfg(any(test, feature = "native-calls"))]
    pub is_tcp: bool,
}
impl VoiceServer {
    fn mapped(
        id: u8,
        host: String,
        port: u16,
        credentials: (String, String),
        is_turn: bool,
        is_tcp: bool,
    ) -> Self {
        #[cfg(any(test, feature = "native-calls"))]
        {
            let (login, password) = credentials;
            Self {
                id,
                host,
                port,
                login,
                password,
                is_turn,
                is_tcp,
            }
        }
        #[cfg(not(any(test, feature = "native-calls")))]
        {
            // The text/projection build checks mapping before discarding it.
            // Do not retain a second copy of any negotiated credentials.
            let mut credentials = credentials;
            credentials.0.zeroize();
            credentials.1.zeroize();
            drop((id, host, port, credentials, is_turn, is_tcp));
            Self {}
        }
    }
}
#[cfg(any(test, feature = "native-calls"))]
impl Drop for VoiceServer {
    fn drop(&mut self) {
        self.login.zeroize();
        self.password.zeroize();
    }
}
impl ReadyEnvelope {
    pub(super) fn into_ready(self, call_id: i32, unique: i64) -> Result<VoiceReady> {
        let call = self.call;
        let state = call.state;
        ensure!(
            call.id == call_id && call.unique_id.0 == unique && state.kind == "callStateReady",
            "call Ready mismatch"
        );
        let p = state.protocol;
        ensure!(
            p.kind == "callProtocol"
                && p.library_versions
                    .first()
                    .is_some_and(|v| v == VOICE_VERSION)
                && p.min_layer > 0
                && p.min_layer <= MAX_LAYER
                && p.max_layer >= MIN_LAYER
                && p.max_layer >= p.min_layer,
            "unsupported negotiated call protocol"
        );
        ensure!(
            p.udp_reflector
                || state
                    .servers
                    .iter()
                    .all(|server| server.server_type.kind != "callServerTypeTelegramReflector"),
            "peer reflector capability absent"
        );
        let servers = map_servers(state.servers)?;
        let enable_p2p = state.allow_p2p && p.udp_p2p;
        ensure!(enable_p2p || !servers.is_empty(), "no supported call route");
        #[cfg(any(test, feature = "native-calls"))]
        {
            Ok(VoiceReady {
                key: state.encryption_key,
                servers,
                max_layer: p.max_layer.min(MAX_LAYER),
                enable_p2p,
            })
        }
        #[cfg(not(any(test, feature = "native-calls")))]
        {
            // The Key's Drop zeroizes the validated bytes immediately when
            // this build has no media engine to consume them.
            drop(state.encryption_key);
            drop(servers);
            Ok(VoiceReady {})
        }
    }
}
fn map_servers(input: Vec<Server>) -> Result<Vec<VoiceServer>> {
    // Official Desktop CollectEndpointIds/AppendServer at
    // be80088b699f1e9e3f1a1c1f9cc7302d97978441 calls/calls_call.cpp.
    let mut reflector_ids: Vec<i64> = input
        .iter()
        .filter(|s| s.server_type.kind == "callServerTypeTelegramReflector")
        .map(|s| s.id.0)
        .collect();
    reflector_ids.sort_unstable();
    reflector_ids.dedup();
    let mut result = Vec::new();
    for s in input {
        ensure!(s.kind == "callServer", "invalid call server kind");
        let port = u16::try_from(s.port)?;
        ensure!(port != 0, "invalid call server port");
        let st = s.server_type;
        for host in [s.ip_address, s.ipv6_address]
            .into_iter()
            .filter(|h| !h.is_empty())
        {
            ensure!(
                host.len() <= 255 && host.parse::<std::net::IpAddr>().is_ok(),
                "invalid call server address"
            );
            match st.kind.as_str() {
                "callServerTypeTelegramReflector" => {
                    let tag = st
                        .peer_tag
                        .as_ref()
                        .filter(|tag| tag.0.len() == 16)
                        .ok_or_else(|| anyhow::Error::msg("invalid reflector peer tag"))?;
                    let position = reflector_ids
                        .binary_search(&s.id.0)
                        .map_err(|_| anyhow::Error::msg("reflector ID absent"))?;
                    let id = u8::try_from(position + 1)?;
                    let is_tcp = st
                        .is_tcp
                        .ok_or_else(|| anyhow::Error::msg("reflector transport absent"))?;
                    let password = tag.0.iter().map(|b| format!("{b:02x}")).collect::<String>();
                    result.push(VoiceServer::mapped(
                        id,
                        host,
                        port,
                        ("reflector".into(), password),
                        true,
                        is_tcp,
                    ));
                }
                "callServerTypeWebrtc" => {
                    let turn = st
                        .supports_turn
                        .ok_or_else(|| anyhow::Error::msg("TURN capability absent"))?;
                    let stun = st
                        .supports_stun
                        .ok_or_else(|| anyhow::Error::msg("STUN capability absent"))?;
                    if stun {
                        result.push(VoiceServer::mapped(
                            0,
                            host.clone(),
                            port,
                            (String::new(), String::new()),
                            false,
                            false,
                        ));
                    }
                    if turn {
                        let login = st
                            .username
                            .as_ref()
                            .ok_or_else(|| anyhow::Error::msg("TURN user absent"))?;
                        let password = st
                            .password
                            .as_ref()
                            .ok_or_else(|| anyhow::Error::msg("TURN password absent"))?;
                        ensure!(
                            login.len() <= 1024
                                && password.len() <= 1024
                                && !login.contains('\0')
                                && !password.contains('\0'),
                            "invalid TURN credentials"
                        );
                        result.push(VoiceServer::mapped(
                            0,
                            host,
                            port,
                            (login.clone(), password.clone()),
                            true,
                            false,
                        ));
                    }
                }
                _ => anyhow::bail!("unsupported call server type"),
            }
            ensure!(result.len() <= 32, "expanded call servers bound");
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    const OWNER: AccountEnrollment = AccountEnrollment {
        account_generation: 1,
        self_id: 11,
        owner_id: 42,
        owner_chat_id: 42,
    };
    fn ready() -> serde_json::Value {
        serde_json::json!({"call":{"@type":"call","id":7,"unique_id":"-9","user_id":42,"is_outgoing":false,"is_video":false,
        "state":{"@type":"callStateReady","encryption_key":STANDARD.encode([0u8;256]),"allow_p2p":false,
        "protocol":{"@type":"callProtocol","udp_p2p":true,"udp_reflector":true,"min_layer":65,"max_layer":92,"library_versions":["11.0.0"]},
        "servers":[
          {"@type":"callServer","id":"9223372036854775807","ip_address":"192.0.2.1","ipv6_address":"2001:db8::1","port":443,
           "type":{"@type":"callServerTypeTelegramReflector","peer_tag":STANDARD.encode([1u8;16]),"is_tcp":true}},
          {"@type":"callServer","id":"-1","ip_address":"192.0.2.2","ipv6_address":"","port":3478,
           "type":{"@type":"callServerTypeTelegramReflector","peer_tag":STANDARD.encode([2u8;16]),"is_tcp":false}},
          {"@type":"callServer","id":"99","ip_address":"192.0.2.3","ipv6_address":"","port":3478,
           "type":{"@type":"callServerTypeWebrtc","username":"fixture","password":"fixture","supports_turn":true,"supports_stun":true}}
        ]}}})
    }
    #[test]
    fn native_call_header_does_not_decode_ready_key_or_servers() {
        let mut raw = ready();
        raw["call"]["state"]["encryption_key"] = serde_json::json!({"invalid":"shape"});
        let header = serde_json::from_value::<CallHeaderEnvelope>(raw.clone())
            .unwrap()
            .call;
        assert!(header.correct_owner(OWNER) && header.matches(7, -9));
        assert!(serde_json::from_value::<ReadyEnvelope>(raw.clone()).is_err());
        raw["call"]["is_video"] = serde_json::json!(true);
        assert!(
            !serde_json::from_value::<CallHeaderEnvelope>(raw)
                .unwrap()
                .call
                .correct_owner(OWNER)
        );
    }
    #[test]
    fn native_ready_maps_official_reflector_ids_and_bounded_negotiation() {
        let result = serde_json::from_value::<ReadyEnvelope>(ready())
            .unwrap()
            .into_ready(7, -9)
            .unwrap();
        assert_eq!(result.key(), &[0; 256]);
        assert_eq!(result.max_layer, 92);
        assert!(!result.enable_p2p);
        assert_eq!(result.servers.len(), 5);
        assert_eq!(result.servers[0].id, 2);
        assert_eq!(result.servers[1].id, 2);
        assert_eq!(result.servers[2].id, 1);
        assert_eq!(result.servers[0].login, "reflector");
        assert_eq!(result.servers[0].password, "01".repeat(16));
        assert!(result.servers[0].is_tcp && result.servers[0].is_turn);
        assert!(!result.servers[3].is_turn && result.servers[4].is_turn);
        assert_eq!(result.servers[4].host, "192.0.2.3");
        assert_eq!(result.servers[4].port, 3478);
        let mut raw = ready();
        raw["call"]["state"]["protocol"]["library_versions"] =
            serde_json::json!(["unsupported", "11.0.0"]);
        assert!(
            serde_json::from_value::<ReadyEnvelope>(raw)
                .unwrap()
                .into_ready(7, -9)
                .is_err()
        );
        assert!(
            serde_json::from_value::<ReadyEnvelope>(ready())
                .unwrap()
                .into_ready(8, -9)
                .is_err()
        );
    }
}
