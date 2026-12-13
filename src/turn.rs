use crate::command::{Command, Condition, Participation, Question};
use crate::game::round::Change;
use crate::scope::Scope;

pub struct Turn {
    pub scope: Scope,
    pub message_id: String,
    pub user_id: String,
    pub sender: Option<String>,
    pub content: String,
    pub lane: Lane,
    pub chain_rest: Vec<String>,
}

impl Turn {
    pub(crate) fn command(&self, prefix: &str) -> Option<Command<'_>> {
        match self.lane {
            Lane::Chain { .. } => Some(Command::Ask(Question::parse(&self.content))),
            Lane::Direct | Lane::Queued => Command::parse(prefix, &self.content),
        }
    }

    pub(crate) fn display_name(&self) -> &str {
        self.sender
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if self.user_id.is_empty() || self.user_id == self.scope.room() {
                    "누군가"
                } else {
                    &self.user_id
                }
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    Direct,
    Queued,
    Chain {
        more: bool,
        condition: Condition,
        step: u32,
    },
}

pub enum Reply {
    Text(String),
    Notice(String),
    Waiting(String),
    Help { image: &'static [u8], text: String },
}

pub struct Plan {
    pub change: Change,
    pub participation: Participation,
    pub replies: Vec<Reply>,
    pub remaining: Vec<String>,
    pub chain_condition: Condition,
    pub continue_chain: bool,
}

impl Plan {
    pub(crate) fn reply(message: String) -> Self {
        Self::new(Change::None, vec![Reply::Text(message)])
    }

    pub(crate) const fn new(change: Change, replies: Vec<Reply>) -> Self {
        Self {
            change,
            participation: Participation::None,
            replies,
            remaining: Vec::new(),
            chain_condition: Condition::Always,
            continue_chain: false,
        }
    }
}
