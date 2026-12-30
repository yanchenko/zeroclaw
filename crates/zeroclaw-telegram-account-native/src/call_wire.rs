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
