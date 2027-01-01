//! Durable admission of authenticated SOP-only HTTP webhook invocations.
use super::store::WebhookReceipt;
use serde::Serialize;
use sha2::{Digest, Sha256};

#[derive(Debug)]
pub enum WebhookAcceptance {
    Accepted(WebhookReceipt),
    Full,
    Conflict,
    InvalidInput,
    Unsupported,
    NoMatch,
    BlockedUnsafe,
}

pub(crate) fn digest_json(value: &impl Serialize) -> anyhow::Result<String> {
    fn canonical(value: serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::Object(map) => {
                let sorted: std::collections::BTreeMap<_, _> =
                    map.into_iter().map(|(k, v)| (k, canonical(v))).collect();
                serde_json::Value::Object(sorted.into_iter().collect())
            }
            serde_json::Value::Array(values) => {
                serde_json::Value::Array(values.into_iter().map(canonical).collect())
            }
            other => other,
        }
    }
    let value = canonical(serde_json::to_value(value)?);
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(&value)?)))
}

/// A binding to the current shared webhook credential, not an authorization
/// credential. Never log it. Only use after the gateway verifies the secret.
/// Queue v1 deliberately excludes bearer pairing and scoped operator identities.
pub fn webhook_authority_hash(secret: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(b"zeroclaw-sop-queue/webhook-authority/v1\0");
    hash.update(secret.trim().as_bytes());
    hex::encode(hash.finalize())
}

/// Queue v1 is owned by the shared-secret ingress, not paired bearer sessions.
pub fn configured_webhook_authority(config: &zeroclaw_config::schema::Config) -> Option<String> {
    if config.gateway.require_pairing {
        return None;
    }
    config
        .gateway
        .webhook_secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(webhook_authority_hash)
}
