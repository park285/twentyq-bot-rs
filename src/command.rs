use std::num::NonZeroU64;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Condition {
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
    pub fn parse(text: &'a str) -> Self {
        let text = text.trim();
        if let ("정답", Some(guess)) = split_word(text) {
            let answer = ["인가요", "입니까", "이에요", "이야"]
                .into_iter()
                .find_map(|suffix| guess.strip_suffix(suffix))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(guess);
            return Self::Guess(answer);
        }
        Self::Property(text)
    }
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
    Unknown,
}

impl<'a> Command<'a> {
    pub fn parse(prefix: &str, message: &'a str) -> Option<Self> {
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
            && !body.contains('\n')
            && let Some(chain) = Self::chain(body, word, tail)
        {
            return chain;
        }
        match (word, tail) {
            ("질문" | "ask" | "?", Some(text)) if !text.contains('\n') => {
                Self::Ask(Question::parse(text))
            }
            _ if separated && !body.contains('\n') => Self::Ask(Question::parse(body)),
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

    fn chain(body: &'a str, word: &str, tail: Option<&'a str>) -> Option<Self> {
        let (condition, questions) = match tail {
            Some(text) if word.eq_ignore_ascii_case("if") => (Condition::IfYes, text),
            _ => (Condition::Always, body),
        };
        let mut parts = questions
            .split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty());
        let first = Question::parse(parts.next()?);
        let second = parts.next()?;
        Some(Self::Chain {
            condition,
            first,
            rest: std::iter::once(second).chain(parts).collect(),
        })
    }

    pub const fn participation(&self) -> Participation {
        match self {
            Self::Start(_)
            | Self::Hint(_)
            | Self::Ask(_)
            | Self::Chain { .. }
            | Self::Surrender
            | Self::Agree => Participation::Register,
            Self::Status | Self::Help | Self::Model | Self::UserStats(_) | Self::RoomStats(_) => {
                Participation::UpdateNickname
            }
            Self::Admin(_) | Self::Reject | Self::Unknown => Participation::None,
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
        )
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
            Self::Default => category != Category::Movie,
            Self::Unknown => true,
            Self::Specific(selected) => selected == category,
        }
    }
}

#[cfg(test)]
mod tests;
