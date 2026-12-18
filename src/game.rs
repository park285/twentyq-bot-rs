pub(crate) mod judgment;
pub(crate) mod reports;
pub(crate) mod round;
use icu_normalizer::ComposingNormalizerBorrowed;
use serde::{Deserialize, Serialize};

use crate::category::Category;
use crate::command::Condition;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Answer(Scale),
    Guess(Verdict),
}

impl Outcome {
    pub const fn continues(self, condition: Condition) -> bool {
        match self {
            Self::Guess(Verdict::Accept) => false,
            Self::Answer(Scale::Yes | Scale::UsuallyYes) => true,
            _ => matches!(condition, Condition::Always),
        }
    }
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
        let ending = suffix.trim_end_matches(['?', '!']);
        if self.separated
            || !(matches!(
                ending,
                "" | "인가요" | "입니까" | "이에요" | "예요" | "이야"
            ) || (ending == "야" && crate::command::ends_in_vowel(&target)))
        {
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

#[cfg(test)]
fn exact_guess(guess: &str, target: &str) -> bool {
    LiteralGuess::new(guess).matching_body(target).is_some()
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
mod tests {
    use super::*;

    #[test]
    fn normalization_uses_compatibility_forms_and_one_ending() {
        for text in [" 사과인가요? ", "사 과", "사과거죠?", "사과예요？"] {
            assert_eq!(equality_key(text), "사과");
        }
        assert_eq!(equality_key("ＳＡＧＷＡ"), "sagwa");
        for (left, right) in [("선택지", "선택"), ("C++", "C#"), ("1.5", "15")] {
            assert_ne!(equality_key(left), equality_key(right));
        }
        assert_eq!(equality_key("고양이야인가요"), "고양이야");
        assert_ne!(
            equality_key("먹을 수 있나요?"),
            equality_key("먹을 수 없나요?")
        );
    }

    #[test]
    fn repeated_question_marks_collapse_to_the_same_key() {
        assert_eq!(equality_key("동물인가요??"), equality_key("동물인가요?"));
    }

    #[test]
    fn literal_targets_are_never_shortened_for_a_free_win() {
        assert!(!exact_guess("선택", "선택지"));
        assert!(!exact_guess("선택지", "선택"));
        assert!(exact_guess("선택지인가요?", "선택지"));
        assert!(exact_guess("Ａ Ｂ", "ab"));
        assert!(!exact_guess("C", "C++"));
    }

    #[test]
    fn correct_answer_finishes_even_an_unconditional_chain() {
        for condition in [Condition::Always, Condition::IfYes] {
            assert!(!Outcome::Guess(Verdict::Accept).continues(condition));
            assert!(Outcome::Answer(Scale::UsuallyYes).continues(condition));
        }
        assert!(!Outcome::Answer(Scale::UsuallyNo).continues(Condition::IfYes));
        assert!(Outcome::Guess(Verdict::Close).continues(Condition::Always));
        assert!(!Outcome::Guess(Verdict::Close).continues(Condition::IfYes));
    }
}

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
mod korean {
    use super::*;
    use crate::command::Question;

    #[test]
    fn informal_endings_keep_the_final_vowel_of_names_and_aliases() {
        for (input, name) in [
            ("정답 고양이야?", "고양이"),
            ("정답 사과야", "사과"),
            ("정답 수박이야?", "수박"),
        ] {
            let Question::Guess(guess) = Question::parse(input) else {
                panic!()
            };
            assert!(exact_guess(guess, name), "{guess} / {name}");
        }
    }

    #[test]
    fn formal_endings_are_removed_at_most_once() {
        let Some(crate::command::Command::Ask(Question::Guess(raw))) =
            crate::command::Command::raw("/스자", "/스자 정답 마야인가요?")
        else {
            panic!()
        };
        assert!(!exact_guess(raw, "마"));
        assert!(exact_guess(raw, "마야"));
        assert!(!exact_guess("수박야", "수박"));
        assert!(!exact_guess("고양", "고양이"));
        assert!(!exact_guess("종 이야?", "종이"));
        assert!(exact_guess("종 이야?", "종"));
        assert!(exact_guess("종이 야?", "종이"));
    }

    #[test]
    fn registered_punctuation_belongs_to_the_name() {
        assert!(exact_guess("Meow！", "Meow!"));
        assert!(exact_guess("Meow!인가요?", "Meow!"));
        assert!(!exact_guess("Meow", "Meow!"));
    }

    #[test]
    fn bare_nouns_ending_in_geo_ji_are_not_shortened() {
        assert_eq!(equality_key("먹는 거지?"), equality_key("먹는거지?"));
        assert_ne!(equality_key("설거지"), equality_key("설"));
        assert_ne!(equality_key("설거지?"), equality_key("설?"));
    }
}
