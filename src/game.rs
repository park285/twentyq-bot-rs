pub(crate) mod judgment;
pub(crate) mod reports;
pub(crate) mod round;
use icu_normalizer::ComposingNormalizerBorrowed;
use serde::{Deserialize, Serialize};

use crate::category::Category;

pub(crate) const MAX_QUESTIONS: usize = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scale {
    #[serde(rename = "예")]
    Yes,
    #[serde(rename = "아마도 예")]
    UsuallyYes,
    #[serde(rename = "아마도 아니오")]
    UsuallyNo,
    #[serde(rename = "아니오")]
    No,
}

impl Scale {
    pub const fn text(self) -> &'static str {
        match self {
            Self::Yes => "예",
            Self::UsuallyYes => "아마도 예",
            Self::UsuallyNo => "아마도 아니오",
            Self::No => "아니오",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Verdict {
    Accept,
    Close,
    Reject,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PlaceKind {
    Generic,
    Specific,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Topic {
    pub name: String,
    pub category: Category,
    pub details: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Copy, Serialize)]
pub struct Exchange<'a> {
    pub question: &'a str,
    pub answer: Scale,
}

pub(crate) fn literal_key(value: &str) -> String {
    let mut key = ComposingNormalizerBorrowed::new_nfkc()
        .normalize(value)
        .to_lowercase();
    key.retain(|c| !c.is_whitespace());
    key
}

fn unpunctuated(key: &str) -> &str {
    key.trim_end_matches(['?', '!'])
}

fn matching_suffix(target: &str, ending: &str) -> bool {
    matches!(
        ending,
        "" | "인가요" | "입니까" | "이에요" | "예요" | "이야"
    ) || (ending == "야" && crate::command::ends_in_vowel(target))
}

pub(crate) fn literal_collision(left: &str, right: &str) -> bool {
    let (target, guess) = if left.len() <= right.len() {
        (left, right)
    } else {
        (right, left)
    };
    guess
        .strip_prefix(target)
        .is_some_and(|suffix| matching_suffix(target, unpunctuated(suffix)))
}

pub(crate) fn literal_target_prefixes(key: &str) -> impl Iterator<Item = &str> {
    let stem = unpunctuated(key);
    key.char_indices().skip(1).filter_map(move |(end, _)| {
        let target = &key[..end];
        let ending = stem.get(end..).unwrap_or_default();
        matching_suffix(target, ending).then_some(target)
    })
}

struct LiteralGuess<'a> {
    raw: &'a str,
    key: String,
    separated: bool,
}

impl<'a> LiteralGuess<'a> {
    fn new(guess: &'a str) -> Self {
        let noun = crate::command::separated_guess(guess);
        let raw = noun.unwrap_or(guess);
        Self {
            raw,
            key: literal_key(raw),
            separated: noun.is_some(),
        }
    }

    fn matching_body(&self, name: &str) -> Option<&'a str> {
        let target = literal_key(name);
        if target.is_empty() {
            return None;
        }
        let suffix = self.key.strip_prefix(&target)?;
        if suffix.is_empty() {
            return Some(self.raw);
        }
        if self.separated || !matching_suffix(&target, unpunctuated(suffix)) {
            return None;
        }
        let boundary = self
            .raw
            .char_indices()
            .rev()
            .filter(|(_, c)| !c.is_whitespace())
            .nth(suffix.chars().count() - 1);
        let body = boundary.map_or(self.raw, |(index, _)| self.raw[..index].trim_end());
        Some(if literal_key(body) == target {
            body
        } else {
            self.raw
        })
    }
}

pub fn equality_key(text: &str) -> String {
    let normalized = ComposingNormalizerBorrowed::new_nfkc()
        .normalize(text)
        .to_lowercase();
    let text = normalized.trim().trim_end_matches('?').trim_end();
    let text = [
        "인가요",
        "입니까",
        "이에요",
        "예요",
        "이야",
        "거야",
        "거니",
        "거죠",
    ]
    .into_iter()
    .find_map(|suffix| text.strip_suffix(suffix))
    .unwrap_or(text);
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

#[cfg(test)]
mod tests;

#[derive(Debug, thiserror::Error)]
#[error("invalid question answer scale")]
pub struct InvalidScale;

impl std::str::FromStr for Scale {
    type Err = InvalidScale;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        [Self::Yes, Self::UsuallyYes, Self::UsuallyNo, Self::No]
            .into_iter()
            .find(|value| value.text() == text)
            .ok_or(InvalidScale)
    }
}

#[cfg(test)]
mod korean_tests;
