//! Shared native text formatting over the existing Telegram HTML renderer.
//! The parser is a trusted, local, fixed-mode TDLib operation. This module
//! neither owns a send receipt nor issues a network request.

use tdlib_native::api::types::{FormattedText, TextEntity, TextEntityType};
use zeroclaw_channels::telegram_account::MAX_ACCOUNT_TEXT_BYTES;

/// The shared renderer emits a narrow set of HTML tags. Require nonempty,
/// ordered, nonoverlapping entities whose UTF-16 boundaries fall on complete
/// Unicode scalars. Unsupported entities make the whole result literal.
fn valid_owner_formatting(formatted: &FormattedText) -> bool {
    let FormattedText::FormattedText { text, entities } = formatted;
    if text.trim().is_empty() || text.len() > MAX_ACCOUNT_TEXT_BYTES || entities.is_empty() {
        return false;
    }
    let mut boundaries = Vec::with_capacity(text.chars().count() + 1);
    boundaries.push(0usize);
    let mut offset = 0;
    for ch in text.chars() {
        offset += ch.len_utf16();
        boundaries.push(offset);
    }
    let mut previous_end = 0;
    for entity in entities {
        let Some(TextEntity::TextEntity {
            offset,
            length,
            r#type,
        }) = entity.as_deref()
        else {
            return false;
        };
        let (Ok(start), Ok(len)) = (usize::try_from(*offset), usize::try_from(*length)) else {
            return false;
        };
        let Some(end) = start.checked_add(len) else {
            return false;
        };
        if len == 0
            || start < previous_end
            || boundaries.binary_search(&start).is_err()
            || boundaries.binary_search(&end).is_err()
        {
            return false;
        }
        previous_end = end;
        let allowed = match r#type.as_deref() {
            Some(
                TextEntityType::TextEntityTypeBold
                | TextEntityType::TextEntityTypeItalic
                | TextEntityType::TextEntityTypeUnderline
                | TextEntityType::TextEntityTypeStrikethrough
                | TextEntityType::TextEntityTypeCode
                | TextEntityType::TextEntityTypePre
                | TextEntityType::TextEntityTypeBlockQuote,
            ) => true,
            Some(TextEntityType::TextEntityTypePreCode { language }) => language.is_empty(),
            Some(TextEntityType::TextEntityTypeTextUrl { url }) => {
                url.len() <= MAX_ACCOUNT_TEXT_BYTES
                    && (url.starts_with("http://") || url.starts_with("https://"))
                    && !url.chars().any(|ch| ch.is_control() || ch.is_whitespace())
            }
            _ => false,
        };
        if !allowed {
            return false;
        }
    }
    true
}

/// Return only a validated typed formatting result. The caller retains its
/// original literal text when the renderer is unchanged or parsing fails.
/// Both final text and future edits can share this same non-transport seam.
pub(super) fn format_owner_text(
    original: &str,
    parse: impl FnOnce(String) -> Option<FormattedText>,
) -> Option<FormattedText> {
    if original.trim().is_empty() || original.len() > MAX_ACCOUNT_TEXT_BYTES {
        return None;
    }
    let html = zeroclaw_channels::telegram_text::markdown_to_telegram_html(original);
    if html == original {
        return None;
    }
    parse(html).filter(valid_owner_formatting)
}
