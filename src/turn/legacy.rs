use super::{FollowUp, Input, Lane, Plan, Questions, Reply, Turn};
use crate::command::{Command, Condition, split_word};
use crate::game::Outcome;
use crate::message_templates::{Messages, Rendered};

impl Input {
    pub(crate) fn restore(prefix: &str, message: String) -> Self {
        let Some(Command::SingleQuestionOnly(body)) = Command::raw(prefix, &message) else {
            return Self::Message(message);
        };
        let (_, tail) = split_word(body);
        let mut parts = tail
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (Some(first), Some(second)) = (parts.next(), parts.next()) else {
            return Self::StoredQuestion {
                first: body.to_owned(),
                rest: Vec::new(),
            };
        };
        let rest = std::iter::once(second)
            .chain(parts)
            .take(5)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if rest.len() == 5 {
            return Self::TooManyQuestions;
        }
        Self::StoredQuestion {
            first: first.to_owned(),
            rest,
        }
    }
}

impl Turn {
    pub(crate) fn initial_followups(&self) -> &[String] {
        match (&self.input, self.lane) {
            (Input::StoredQuestion { rest, .. }, Lane::Direct | Lane::Queued) => rest,
            _ => &[],
        }
    }

    pub(crate) fn resume_stored_questions(
        &self,
        messages: &Messages<'_>,
        plan: &mut Plan,
        outcome: Outcome,
    ) -> Rendered<Option<String>> {
        let Input::StoredQuestion { rest, .. } = &self.input else {
            return Ok(None);
        };
        let Some((first, tail)) = rest.split_first() else {
            return Ok(None);
        };
        let condition = match self.lane {
            Lane::Chain { condition, .. } => condition,
            Lane::Direct | Lane::Queued => Condition::IfYes,
        };
        if !outcome.continues(condition) {
            return messages
                .render(
                    "chain.condition_not_met",
                    &[("questions", &rest.join(", "))],
                )
                .map(Some);
        }
        if matches!(self.lane, Lane::Chain { .. }) {
            plan.follow_up = FollowUp::Continue;
        } else {
            plan.follow_up = FollowUp::Enqueue(Questions {
                first: first.clone(),
                rest: tail.to_vec(),
                condition,
            });
            plan.replies.push(self.queue_notice(messages, rest)?);
        }
        Ok(None)
    }

    fn queue_notice(&self, messages: &Messages<'_>, rest: &[String]) -> Rendered<Reply> {
        let details = rest
            .iter()
            .enumerate()
            .map(|(index, question)| {
                messages.render(
                    "chain.queue_item",
                    &[("index", &(index + 1).to_string()), ("question", question)],
                )
            })
            .collect::<Rendered<Vec<_>>>()?
            .join("\n");
        messages
            .render(
                "lock.message_queued",
                &[
                    ("user", &self.display_name(messages)),
                    ("queueDetails", &details),
                ],
            )
            .map(Reply::Notice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::Question;

    fn restore(message: &str) -> Input {
        Input::restore("/스자", message.to_owned())
    }

    #[test]
    fn stored_requests_preserve_the_original_grammar_and_limit() {
        assert_eq!(
            restore("/스자 IF 동물인가요, , 척추동물인가요, 정답 고양이"),
            Input::StoredQuestion {
                first: "동물인가요".into(),
                rest: vec!["척추동물인가요".into(), "정답 고양이".into()],
            }
        );
        assert_eq!(
            restore("/스자 if 동물인가요"),
            Input::StoredQuestion {
                first: "if 동물인가요".into(),
                rest: Vec::new()
            }
        );
        assert!(
            matches!(restore("/스자 if 하나,둘,셋,넷,다섯"), Input::StoredQuestion { rest, .. } if rest.len() == 4)
        );
        assert_eq!(
            restore("/스자 if 하나,둘,셋,넷,다섯,여섯"),
            Input::TooManyQuestions
        );
    }

    #[test]
    fn stored_ordinary_commands_pass_through_unchanged() {
        for text in [
            "/스자 질문 if 가,나",
            "/스자 if 하나,\n둘",
            "/스자 하나,둘",
            "/스자 iffy 가,나",
            "/스자 현황",
        ] {
            assert_eq!(restore(text), Input::Message(text.into()));
        }
    }

    #[test]
    fn direct_and_stored_guesses_count_only_the_question_body() {
        for length in [247, 248, 249, 250, 251] {
            let body = "글".repeat(length);
            let direct = format!("/스자 정답 {body}");
            let Some(Command::Ask(single)) = Command::parse("/스자", &direct) else {
                panic!()
            };
            let Input::StoredQuestion { rest, .. } =
                restore(&format!("/스자 if 질문인가요, 정답 {body}"))
            else {
                panic!()
            };
            let next = Question::parse(&rest[0]);
            assert_eq!(single, next);
            assert_eq!(single.checked_body(|_| false, None).is_none(), length > 250);
            assert_eq!(next.checked_body(|_| false, None).is_none(), length > 250);
        }
    }
}
