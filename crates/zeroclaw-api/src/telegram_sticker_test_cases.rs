//! Neutral named-sticker expectations consumed by the real Bot and TDLib wire tests.

pub const PACK: &str = "fixture_pack";
pub const EMOJI: &str = "👍";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Candidate {
    Match,
    OtherEmoji,
    Premium,
    NonRegular,
}

impl Candidate {
    pub fn emoji(self) -> &'static str {
        if self == Self::OtherEmoji {
            "👎"
        } else {
            EMOJI
        }
    }
}

pub struct NamedStickerCase {
    pub name: &'static str,
    pub returned_pack: &'static str,
    pub regular_set: bool,
    pub candidates: &'static [Candidate],
    /// Index of the single expected selected candidate, or no send.
    pub expected: Option<usize>,
}

use Candidate::*;

pub const SUCCESS: NamedStickerCase = NamedStickerCase {
    name: "case_insensitive_pack",
    returned_pack: "Fixture_Pack",
    regular_set: true,
    candidates: &[Match],
    expected: Some(0),
};

pub const CASES: &[NamedStickerCase] = &[
    SUCCESS,
    NamedStickerCase {
        name: "wrong_set",
        returned_pack: "other_pack",
        expected: None,
        ..SUCCESS
    },
    NamedStickerCase {
        name: "nonregular_set",
        regular_set: false,
        expected: None,
        ..SUCCESS
    },
    NamedStickerCase {
        name: "wrong_emoji",
        candidates: &[OtherEmoji],
        expected: None,
        ..SUCCESS
    },
    NamedStickerCase {
        name: "ambiguous",
        candidates: &[Match, Match],
        expected: None,
        ..SUCCESS
    },
    NamedStickerCase {
        name: "premium_only",
        candidates: &[Premium],
        expected: None,
        ..SUCCESS
    },
    NamedStickerCase {
        name: "nonregular_only",
        candidates: &[NonRegular],
        expected: None,
        ..SUCCESS
    },
    NamedStickerCase {
        name: "one_eligible_among_ineligible",
        candidates: &[Premium, NonRegular, OtherEmoji, Match],
        expected: Some(3),
        ..SUCCESS
    },
];
