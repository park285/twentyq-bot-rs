use std::num::NonZeroU64;

use serde::{Deserialize, Serialize};

use crate::category::Category;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Period {
    All,
    Daily,
    Weekly,
    Monthly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admin {
    ForceEnd,
    ClearAll,
}

impl Admin {
    fn parse(role: &str, action: &str) -> Option<Self> {
        match (role, action) {
            ("관리자", "강제종료") => Some(Self::ForceEnd),
            ("관리자", "전체삭제") => Some(Self::ClearAll),
            _ if !role.eq_ignore_ascii_case("admin") => None,
            _ if action.eq_ignore_ascii_case("force-end") => Some(Self::ForceEnd),
            _ if action.eq_ignore_ascii_case("clear-all") => Some(Self::ClearAll),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Participation {
    Register,
    UpdateNickname,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Condition {
    #[default]
    Always,
    IfYes,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Question<'a> {
    Property(&'a str),
    Guess(&'a str),
}

impl<'a> Question<'a> {
    fn body(self, known: impl Fn(&str) -> bool) -> &'a str {
        match self {
            Self::Property(text) => text,
            Self::Guess(guess) => guess_body(guess, known),
        }
    }

    pub(crate) fn checked_body(
        self,
        known: impl Fn(&str) -> bool,
        literal: Option<&'a str>,
    ) -> Option<&'a str> {
        let text = literal.unwrap_or_else(|| self.body(known));
        text.chars().nth(250).is_none().then_some(text)
    }

    pub fn parse(text: &'a str) -> Self {
        Self::raw(text).normalized()
    }

    pub(crate) fn raw(text: &'a str) -> Self {
        let text = text.trim();
        if let ("정답", Some(guess)) = split_word(text)
            && !is_meta_question(guess)
        {
            return Self::Guess(guess);
        }
        Self::Property(text)
    }

    fn normalized(self) -> Self {
        match self {
            Self::Guess(_) => Self::Guess(self.body(|_| false)),
            Self::Property(_) => self,
        }
    }
}

fn without_punctuation(raw: &str) -> &str {
    raw.trim_end_matches(|c: char| matches!(c, '?' | '？' | '!' | '！') || c.is_whitespace())
}

pub(crate) fn separated_guess(raw: &str) -> Option<&str> {
    let text = without_punctuation(raw);
    for ending in ["이야", "야"] {
        if let Some(base) = text.strip_suffix(ending) {
            let noun = base.trim_end();
            if !noun.is_empty()
                && noun.len() != base.len()
                && (ending == "이야" || ends_in_vowel(noun))
            {
                return Some(noun);
            }
        }
    }
    None
}

fn guess_body(raw: &str, known: impl Fn(&str) -> bool) -> &str {
    if let Some(noun) = separated_guess(raw) {
        return noun;
    }
    let text = without_punctuation(raw);
    if text.is_empty() {
        return raw;
    }
    if let Some(noun) = ["인가요", "입니까", "이에요", "예요"]
        .into_iter()
        .find_map(|suffix| text.strip_suffix(suffix))
    {
        let noun = noun.trim_end();
        return if noun.is_empty() { text } else { noun };
    }
    let Some(stem) = text.strip_suffix('야') else {
        return text;
    };
    if known(text) {
        return text;
    }
    let short = stem.trim_end();
    if ends_in_vowel(short) && known(short) {
        return short;
    }
    if let Some(base) = stem.strip_suffix('이') {
        let noun = base.trim_end();
        if !noun.is_empty() && (known(noun) || text.chars().nth(250).is_some()) {
            return noun;
        }
    }
    if ends_in_vowel(short) && text.chars().nth(250).is_some() {
        short
    } else {
        text
    }
}

pub(crate) fn ends_in_vowel(text: &str) -> bool {
    text.ends_with(|c: char| {
        ('가'..='힣').contains(&c) && (u32::from(c) - u32::from('가')).is_multiple_of(28)
    })
}

fn is_meta_question(guess: &str) -> bool {
    [
        "글자 수",
        "글자수",
        "첫 글자",
        "첫글자",
        "초성",
        "몇 글자",
        "몇글자",
    ]
    .into_iter()
    .any(|prefix| guess.starts_with(prefix))
}

#[derive(PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum Command<'a> {
    Help,
    Start(Vec<&'a str>),
    Hint(NonZeroU64),
    Ask(Question<'a>),
    Chain {
        condition: Condition,
        first: Question<'a>,
        rest: Vec<&'a str>,
    },
    Surrender,
    Agree,
    Reject,
    Status,
    Model,
    UserStats(Option<&'a str>),
    RoomStats(Period),
    Admin(Admin),
    TooManyQuestions,
    Unknown,
}

impl<'a> Command<'a> {
    pub fn parse(prefix: &str, message: &'a str) -> Option<Self> {
        let mut command = Self::raw(prefix, message)?;
        if let Self::Ask(question)
        | Self::Chain {
            first: question, ..
        } = &mut command
        {
            *question = question.normalized();
        }
        Some(command)
    }

    pub(crate) fn raw(prefix: &str, message: &'a str) -> Option<Self> {
        let prefix = prefix.trim();
        if prefix.is_empty() {
            return None;
        }
        let suffix = message.trim().strip_prefix(prefix)?;
        let body = suffix.trim_start_matches(separator);
        let separated = suffix.len() != body.len();
        let (word, tail) = split_word(body);
        let command = match (word, tail) {
            ("", _) => Self::Help,
            ("시작" | "start", args) if single_line(args) => {
                Self::Start(args.into_iter().flat_map(str::split_whitespace).collect())
            }
            ("힌트" | "ㅎㅌ" | "hint", None) => Self::Hint(NonZeroU64::MIN),
            ("힌트" | "ㅎㅌ" | "hint", Some(n)) if n.bytes().all(|c| c.is_ascii_digit()) => {
                Self::Hint(
                    n.parse()
                        .ok()
                        .filter(|v: &NonZeroU64| v.get() <= i64::MAX.unsigned_abs())
                        .unwrap_or(NonZeroU64::MIN),
                )
            }
            ("하남자" | "포기" | "surrender", None) => Self::Surrender,
            ("동의" | "agree", None) => Self::Agree,
            ("거부" | "reject", None) => Self::Reject,
            ("상태" | "현황" | "상황" | "현재" | "status", None) => Self::Status,
            ("모델" | "model", None) => Self::Model,
            ("전적", target) if single_line(target) => Self::stats(target),
            _ => Self::fallback(body, word, tail, separated),
        };
        Some(command)
    }

    fn fallback(body: &'a str, word: &str, tail: Option<&'a str>, separated: bool) -> Self {
        if let Some(admin) = tail.and_then(|action| Admin::parse(word, action)) {
            return Self::Admin(admin);
        }
        if separated
            && word.eq_ignore_ascii_case("if")
            && !body.contains('\n')
            && let Some(chain) = tail.and_then(Self::conditional)
        {
            return chain;
        }
        match (word, tail) {
            ("질문" | "ask" | "?", Some(text)) if !text.contains('\n') => {
                Self::Ask(Question::raw(text))
            }
            ("질문" | "ask" | "?" | "정답", None) => Self::Unknown,
            _ if separated && !body.contains('\n') => Self::Ask(Question::raw(body)),
            _ => Self::Unknown,
        }
    }

    fn stats(target: Option<&'a str>) -> Self {
        match target.map(split_word) {
            Some(("룸", None)) => Self::RoomStats(Period::All),
            Some(("룸", Some("일간"))) => Self::RoomStats(Period::Daily),
            Some(("룸", Some("주간"))) => Self::RoomStats(Period::Weekly),
            Some(("룸", Some("월간"))) => Self::RoomStats(Period::Monthly),
            _ => Self::UserStats(target),
        }
    }

    fn conditional(questions: &'a str) -> Option<Self> {
        let mut parts = questions
            .split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty());
        let first = Question::raw(parts.next()?);
        let second = parts.next()?;
        let rest: Vec<_> = std::iter::once(second).chain(parts).take(5).collect();
        if rest.len() == 5 {
            return Some(Self::TooManyQuestions);
        }
        Some(Self::Chain {
            condition: Condition::IfYes,
            first,
            rest,
        })
    }

    pub const fn participation(&self) -> Participation {
        match self {
            Self::Start(_) | Self::Hint(_) | Self::Ask(_) | Self::Chain { .. } => {
                Participation::Register
            }
            Self::Surrender
            | Self::Agree
            | Self::Status
            | Self::Help
            | Self::Model
            | Self::UserStats(_)
            | Self::RoomStats(_) => Participation::UpdateNickname,
            Self::Admin(_) | Self::Reject | Self::Unknown | Self::TooManyQuestions => {
                Participation::None
            }
        }
    }

    pub const fn requires_session(&self) -> bool {
        matches!(
            self,
            Self::Hint(_)
                | Self::Ask(_)
                | Self::Chain { .. }
                | Self::Surrender
                | Self::Agree
                | Self::Reject
                | Self::Status
                | Self::Unknown
                | Self::TooManyQuestions
        )
    }

    pub(crate) const fn reads_round(&self) -> bool {
        self.requires_session() || matches!(self, Self::Start(_) | Self::Admin(Admin::ForceEnd))
    }
}

const fn separator(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n' | '\x0c')
}

fn split_word(body: &str) -> (&str, Option<&str>) {
    match body.split_once(separator) {
        Some((head, rest)) => (head, Some(rest.trim_start_matches(separator))),
        None => (body, None),
    }
}

fn single_line(body: Option<&str>) -> bool {
    body.is_none_or(|s| !s.contains('\n'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopicRequest {
    Default,
    Unknown,
    Specific(Category),
}

impl TopicRequest {
    pub fn select(categories: &[&str]) -> Self {
        use rand::seq::IteratorRandom;
        if categories.is_empty() {
            return Self::Default;
        }
        categories
            .iter()
            .filter_map(|word| word.parse().ok())
            .choose(&mut rand::rng())
            .map_or(Self::Unknown, Self::Specific)
    }

    pub fn allows(self, category: Category) -> bool {
        match self {
            Self::Default | Self::Unknown => category != Category::Movie,
            Self::Specific(selected) => selected == category,
        }
    }
}

#[cfg(test)]
mod tests;
