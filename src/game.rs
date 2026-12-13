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
    ComposingNormalizerBorrowed::new_nfkc()
        .normalize(value)
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

fn exact_guess(guess: &str, target: &str) -> bool {
    let target = literal_key(target);
    let input = literal_key(guess);
    let input = input.trim_end_matches(['?', '!']);
    !target.is_empty()
        && input.strip_prefix(&target).is_some_and(|ending| {
            matches!(
                ending,
                "" | "인가요" | "입니까" | "이에요" | "예요" | "이야"
            )
        })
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
        "거지",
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
