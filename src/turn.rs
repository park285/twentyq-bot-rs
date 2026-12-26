use crate::category::Category;
use crate::command::{Command, Condition, Participation, Question};
use crate::decisions::FailedJudgment;
use crate::game::Scale;
use crate::game::round::{Change, Round};
use crate::scope::digest;
use serde::{Deserialize, Serialize};

type FailedHistory = Vec<(String, Scale)>;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FailedProperty {
    pub(crate) category: Category,
    pub(crate) topic_sha256: String,
    pub(crate) after: usize,
    pub(crate) history: Option<FailedHistory>,
    pub(crate) question: String,
    pub(crate) chain: bool,
    pub(crate) failure_v1: FailedJudgment,
}

impl FailedProperty {
    pub(crate) fn new(
        round: &Round,
        question: &str,
        lane: Lane,
        failure_v1: FailedJudgment,
    ) -> Self {
        let history = round
            .questions
            .iter()
            .map(|q| {
                q.trace.as_ref()?;
                Some((q.question.clone(), q.answer))
            })
            .collect();
        Self {
            category: round.topic.category,
            topic_sha256: digest(round.topic.name.trim().as_bytes()),
            after: round.questions.len(),
            history,
            question: question.into(),
            chain: matches!(lane, Lane::Chain { .. }),
            failure_v1,
        }
    }
}
use crate::scope::Scope;

mod legacy;

#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub enum Input {
    Message(String),
    StoredQuestion { first: String, rest: Vec<String> },
    TooManyQuestions,
}

pub struct Turn {
    pub scope: Scope,
    pub message_id: String,
    pub user_id: String,
    pub sender: Option<String>,
    pub input: Input,
    pub lane: Lane,
}

impl Turn {
    pub(crate) fn command(&self, prefix: &str) -> Option<Command<'_>> {
        match &self.input {
            Input::Message(text) => Command::raw(prefix, text),
            Input::StoredQuestion { first, .. } => Some(Command::Ask(Question::raw(first))),
            Input::TooManyQuestions => Some(Command::TooManyQuestions),
        }
    }

    pub(crate) fn display_name(
        &self,
        messages: &crate::message_templates::Messages<'_>,
    ) -> std::borrow::Cow<'_, str> {
        self.sender
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                (!self.user_id.is_empty() && self.user_id != self.scope.room())
                    .then_some(self.user_id.as_str())
            })
            .map_or_else(|| messages.fixed("user.anonymous").into(), Into::into)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    Direct,
    Queued,
    Chain { condition: Condition, step: u32 },
}

pub struct WaitingNotice {
    pub key: &'static str,
    pub text: String,
}

pub enum Reply {
    Text(String),
    Notice(String),
    Waiting(WaitingNotice),
    Help { image: &'static [u8], text: String },
}

pub enum Session {
    Independent,
    Absent,
    Active(Box<Round>),
}

impl Session {
    pub(crate) fn observed(round: Option<Round>) -> Self {
        round.map_or(Self::Absent, |game| Self::Active(Box::new(game)))
    }

    pub(crate) fn round(&self) -> Option<&Round> {
        match self {
            Self::Active(round) => Some(round),
            Self::Independent | Self::Absent => None,
        }
    }
}

pub struct Mutation {
    pub change: Change,
    pub failed_property: Option<Box<FailedProperty>>,
    pub participation: Participation,
}

pub struct Questions {
    pub first: String,
    pub rest: Vec<String>,
    pub condition: Condition,
}

pub enum FollowUp<T> {
    Finish,
    Enqueue(T),
    Continue,
}

pub struct Plan {
    pub mutation: Mutation,
    pub replies: Vec<Reply>,
    pub follow_up: FollowUp<Questions>,
}

impl Plan {
    pub(crate) fn reply(message: String) -> Self {
        Self::new(Change::None, vec![Reply::Text(message)])
    }

    pub(crate) const fn new(change: Change, replies: Vec<Reply>) -> Self {
        Self {
            mutation: Mutation {
                change,
                failed_property: None,
                participation: Participation::None,
            },
            replies,
            follow_up: FollowUp::Finish,
        }
    }
}
