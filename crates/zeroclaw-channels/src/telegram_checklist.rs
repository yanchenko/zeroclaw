//! Shared, read-only semantic snapshot for ordinary Telegram checklist messages.
//! No markup, completion identity, timestamps or task-mutating capabilities.

use serde::Serialize;
use std::collections::HashSet;

const MAX_TITLE_UNITS: usize = 255;
const MAX_TASK_UNITS: usize = 100;
const MAX_TASKS: usize = 30;
const MAX_SNAPSHOT_BYTES: usize = 16 * 1024;

#[derive(Serialize)]
pub struct ChecklistTask {
    id: i32,
    text: String,
    done: bool,
}

impl ChecklistTask {
    pub fn new(id: i32, text: &str, done: bool) -> Option<Self> {
        (id > 0 && plain_text(text, MAX_TASK_UNITS)).then(|| Self {
            id,
            text: text.to_owned(),
            done,
        })
    }
}

pub fn bounded_task_count(count: usize) -> bool {
    (1..=MAX_TASKS).contains(&count)
}

#[derive(Serialize)]
struct Snapshot<'a> {
    title: &'a str,
    tasks: &'a [ChecklistTask],
}

fn plain_text(value: &str, max: usize) -> bool {
    !value.trim().is_empty()
        && value.encode_utf16().count() <= max
        && !value.chars().any(char::is_control)
        && zeroclaw_providers::multimodal::strip_media_markers(value) == value
}

/// Render the same bounded unformatted snapshot on either authorized transport.
/// JSON keeps task boundaries and user-supplied punctuation unambiguous.
pub fn describe(title: &str, tasks: &[ChecklistTask]) -> Option<String> {
    if !plain_text(title, MAX_TITLE_UNITS) || !bounded_task_count(tasks.len()) {
        return None;
    }
    let mut ids = HashSet::new();
    if tasks.iter().any(|task| !ids.insert(task.id)) {
        return None;
    }
    let body = format!(
        "[Checklist] {}",
        serde_json::to_string(&Snapshot { title, tasks }).ok()?
    );
    (body.len() <= MAX_SNAPSHOT_BYTES
        && zeroclaw_providers::multimodal::strip_media_markers(&body) == body)
        .then_some(body)
}
