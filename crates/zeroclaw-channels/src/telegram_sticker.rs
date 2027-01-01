//! Shared model-facing metadata for regular Telegram sticker messages.
//! Neither transport needs to download or interpret the artwork.

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StickerFormat {
    Static,
    Animated,
    Video,
}

impl StickerFormat {
    /// An associated emoji is metadata, not a description of the artwork.
    /// Reject unbounded or malformed text rather than injecting file IDs,
    /// sticker-set names, or arbitrary strings into the message.
    pub fn describe(self, emoji: Option<&str>) -> Option<String> {
        let label = match self {
            Self::Static => "Static sticker",
            Self::Animated => "Animated sticker (TGS)",
            Self::Video => "Video sticker (WebM)",
        };
        match emoji.filter(|emoji| !emoji.is_empty()) {
            None => Some(format!("[{label}]")),
            Some(emoji) if is_bounded_emoji(emoji) => {
                Some(format!("[{label}; associated emoji: {emoji}]"))
            }
            Some(_) => None,
        }
    }
}

/// The provider declares the associated emoji; restrict it to a small,
/// non-ASCII representation without whitespace, controls or ASCII words.
pub fn is_bounded_emoji(emoji: &str) -> bool {
    emoji.len() <= 64
        && !emoji.is_ascii()
        && !emoji.chars().any(|ch| {
            ch.is_control()
                || ch.is_whitespace()
                || (ch.is_ascii() && !ch.is_ascii_digit() && ch != '#' && ch != '*')
        })
}
