use std::collections::HashSet;

use envutil::Env;

use crate::command::Command;
use crate::game::round::Change;
use crate::messages::{fixed, render};
use crate::turn::{Plan, Turn};

#[derive(Default)]
pub struct Access {
    bypass: bool,
    allowed_rooms: HashSet<String>,
    blocked_rooms: HashSet<String>,
    blocked_users: HashSet<String>,
    admins: HashSet<String>,
}

impl Access {
    pub fn from_env(env: &Env) -> Result<Self, envutil::Error> {
        let list = |name: &str| -> Result<HashSet<_>, envutil::Error> {
            let values = env.parse::<String>(name)?.unwrap_or_default();
            Ok(values
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect())
        };
        Ok(Self {
            bypass: env.bool("TWENTYQ_ACCESS_PASSTHROUGH")?.unwrap_or(false),
            allowed_rooms: if env.bool("TWENTYQ_ACCESS_ENABLED")?.unwrap_or(false) {
                let rooms = list("TWENTYQ_ALLOWED_CHAT_IDS")?;
                if rooms.is_empty() {
                    return Err(envutil::Error::Missing {
                        key: "TWENTYQ_ALLOWED_CHAT_IDS".into(),
                    });
                }
                rooms
            } else {
                HashSet::new()
            },
            blocked_rooms: list("TWENTYQ_BLOCKED_CHAT_IDS")?,
            blocked_users: list("TWENTYQ_BLOCKED_USER_IDS")?,
            admins: list("ADMIN_USER_IDS")?,
        })
    }

    pub(crate) fn denial(&self, turn: &Turn, command: &Command<'_>) -> Option<Plan> {
        if !self.bypass
            && !self.allowed_rooms.is_empty()
            && !self.allowed_rooms.contains(turn.scope.room())
        {
            return Some(Plan::new(Change::None, Vec::new()));
        }
        if matches!(command, Command::Admin(_)) {
            return (!self.admins.contains(&turn.user_id))
                .then(|| Plan::reply(fixed("error.no_permission")));
        }
        if self.bypass {
            return None;
        }
        if self.blocked_users.contains(&turn.user_id) {
            return Some(Plan::reply(render(
                "error.user_blocked",
                &[("nickname", turn.display_name())],
            )));
        }
        if self.blocked_rooms.contains(turn.scope.room()) {
            return Some(Plan::reply(fixed("error.chat_blocked")));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enabled_access_requires_an_actual_room() {
        for rooms in ["", "  , "] {
            assert!(
                Access::from_env(&Env::from_pairs([
                    ("TWENTYQ_ACCESS_ENABLED", "true"),
                    ("TWENTYQ_ALLOWED_CHAT_IDS", rooms),
                ]))
                .is_err()
            );
        }
    }
}
