//! Bounded, operator-local SOP audit projections, not session history.

use serde_json::{Value, json};

use super::store::SopEventRecord;

pub(super) const STARTED: &str = "headless_attempt_started";
pub(super) const OBSERVED: &str = "headless_attempt_observed";
pub(super) const LIMITED: &str = "headless_audit_limited";
pub(super) const MAX_ATTEMPTS: usize = 32;
pub(super) const PAGE_ROWS: usize = 64;
const MAX_SCAN_BYTES: usize = 64 * 1024;
const MAX_VISIBLE_BYTES: usize = 2048;

/// Scrub the entire bounded source before truncation so a cut cannot expose a
/// partial credential. Large source strings are not scanned or partially kept.
pub(super) fn bounded_text(source: &str) -> Value {
    if source.len() > MAX_SCAN_BYTES {
        return json!({ "omitted": "source_too_large" });
    }
    let mut scrubbed = zeroclaw_infra::redact::scrub_credentials(source);
    let mut end = scrubbed.len().min(MAX_VISIBLE_BYTES);
    while !scrubbed.is_char_boundary(end) {
        end -= 1;
    }
    let truncated = end < scrubbed.len();
    scrubbed.truncate(end);
    json!({ "text": scrubbed, "truncated": truncated })
}

/// Export the existing transition ledger without the arbitrary payloads of
/// other event kinds. Only this feature's already-scrubbed data is detailed.
pub(super) fn project_event(event: &SopEventRecord) -> Value {
    let mut row = json!({
        "schema_version": 1,
        "run_id": event.run_id,
        "seq": event.seq,
        "ts": event.ts,
        "kind": event.kind,
    });
    if matches!(event.kind.as_str(), STARTED | OBSERVED | LIMITED) {
        row["audit"] = event.payload.clone();
    } else if let Some(step) = event.payload.get("step").and_then(Value::as_u64) {
        row["step"] = json!(step);
    }
    row
}
