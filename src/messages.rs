use std::fmt::Write;
use std::sync::LazyLock;

use serde::Deserialize;

use crate::game::round::{MAX_WRONG_SHOWN, QuestionRecord, Round, WrongGuesses};
use crate::scope::digest;
use crate::turn::Reply;

pub mod catalog;
pub mod chunks;
pub mod reports;
mod specs;

#[cfg(test)]
use catalog::sample;
use catalog::{Messages, Rendered};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Help {
    title: String,
    commands: Vec<Entry>,
    png_sha256: String,
}

#[derive(Deserialize)]
struct Entry {
    command: String,
    description: String,
}

pub fn help(prefix: &str) -> Reply {
    static CATALOG: LazyLock<Help> = LazyLock::new(|| {
        let catalog: Help = jsonv::from_str(include_str!("../assets/help/catalog.json"))
            .expect("embedded help must have commands and an image fingerprint");
        assert_eq!(
            digest(IMAGE),
            catalog.png_sha256,
            "help image and catalog must agree"
        );
        catalog
    });
    const IMAGE: &[u8] = include_bytes!("../assets/help/commands.png");
    let mut text = format!("{}\n\n📌 명령어:\n", CATALOG.title);
    for entry in &CATALOG.commands {
        let name = entry
            .command
            .strip_prefix("/스자")
            .expect("all help commands share the asset prefix");
        writeln!(text, "\n{prefix}{name} - {}", entry.description)
            .expect("String writes are infallible");
    }
    writeln!(text, "\n세부 분류 선택 예시  {prefix} 시작 식재료")
        .expect("String writes are infallible");
    for category in crate::category::Category::ALL {
        writeln!(
            text,
            "{} — {}",
            category.topic_label(),
            category.subcategories().join(", ")
        )
        .expect("String writes are infallible");
    }
    if prefix == "/스자" {
        Reply::Help { image: IMAGE, text }
    } else {
        Reply::Text(text)
    }
}

impl Messages<'_> {
    fn question(&self, number: &str, item: &QuestionRecord, template: &str) -> Rendered {
        self.render(
            template,
            &[
                ("number", number),
                ("question", &item.question),
                ("answer", item.answer.text()),
            ],
        )
    }
}

const MAX_WRONG_CHARS: usize = 30;

fn format_wrong_guesses(wrong: &WrongGuesses) -> String {
    let start = wrong.recent.len().saturating_sub(MAX_WRONG_SHOWN);
    let shown = &wrong.recent[start..];
    let hidden = wrong.total.saturating_sub(shown.len());
    let mut rendered = shown
        .iter()
        .map(|item| {
            let mut chars = item.chars();
            let prefix: String = chars.by_ref().take(MAX_WRONG_CHARS).collect();
            if chars.next().is_some() {
                format!("{prefix}…")
            } else {
                prefix
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    if hidden > 0 {
        write!(rendered, " 외 {hidden}개").expect("String writes are infallible");
    }
    rendered
}

fn chat_text(
    messages: &Messages<'_>,
    mut lines: Vec<String>,
    mut entries: Vec<String>,
) -> Rendered {
    let Some(latest) = entries.pop() else {
        return Ok(lines.join("\n"));
    };
    let history_start = lines.len();
    let has_history = !entries.is_empty();
    if has_history {
        lines.push(messages.fixed("status.history"));
        lines.extend(entries);
    }
    lines.push(messages.render("status.latest", &[("entry", &latest)])?);
    let breaks = lines.len() - 1;
    let size = breaks + lines.iter().map(|line| line.chars().count()).sum::<usize>();
    if size < chunks::LIMIT {
        lines.insert(breaks, String::new());
        if has_history && size + 2 <= chunks::LIMIT {
            lines.insert(history_start, String::new());
        }
    }
    let text = lines.join("\n");
    if !has_history || size <= chunks::LIMIT {
        return Ok(text);
    }
    let heading = lines.remove(history_start);
    let plain = lines.join("\n");
    let omit_heading = {
        let mut plain_parts = chunks::split(&plain);
        chunks::split(&text).any(|part| {
            plain_parts.next().is_none() || part.lines().next_back() == Some(heading.as_str())
        })
    };
    if omit_heading {
        return Ok(plain);
    }
    Ok(text)
}

pub struct RoundText<'a> {
    round: &'a Round,
    messages: &'a Messages<'a>,
}

impl Messages<'_> {
    pub(crate) const fn round<'a>(&'a self, round: &'a Round) -> RoundText<'a> {
        RoundText {
            round,
            messages: self,
        }
    }
}

impl RoundText<'_> {
    fn wrong_line(&self) -> Rendered<Option<String>> {
        (!self.round.wrong.recent.is_empty())
            .then(|| {
                self.messages.render(
                    "status.wrong_guesses",
                    &[("guesses", &format_wrong_guesses(&self.round.wrong))],
                )
            })
            .transpose()
    }

    fn hint_lines(&self) -> Rendered<Option<String>> {
        if self.round.hints.is_empty() {
            return Ok(None);
        }
        let lines = self
            .round
            .hints
            .iter()
            .enumerate()
            .map(|(index, hint)| {
                self.messages.render(
                    "status.hint_line",
                    &[
                        ("number", &(index + 1).to_string()),
                        ("content", &hint.text),
                    ],
                )
            })
            .collect::<Rendered<Vec<_>>>()?;
        Ok(Some(lines.join("\n")))
    }

    pub(crate) fn status(&self, pending: Option<&QuestionRecord>) -> Rendered<Vec<Reply>> {
        Ok(vec![self.status_reply(pending, None)?])
    }

    pub(crate) fn status_reply(
        &self,
        pending: Option<&QuestionRecord>,
        skipped: Option<String>,
    ) -> Rendered<Reply> {
        let header = self.status_header("status.chat_header")?;
        self.chat_status(header, pending, skipped).map(Reply::Text)
    }

    fn status_header(&self, template: &str) -> Rendered {
        let remaining = if self.round.hints.is_empty() {
            "1"
        } else {
            "0"
        };
        let title = self.messages.topic_title(&self.round.topic)?;
        self.messages
            .render(template, &[("category", &title), ("remaining", remaining)])
    }

    pub(crate) fn status_text(&self) -> Rendered {
        let mut lines = vec![self.status_header("status.header_with_category")?];
        lines.extend(self.wrong_line()?);
        for (index, item) in self.round.questions.iter().enumerate() {
            let mut number = (index + 1).to_string();
            if item.chain {
                number.push_str(&self.messages.fixed("status.chain_suffix"));
            }
            lines.push(
                self.messages
                    .question(&number, item, "status.question_answer")?,
            );
        }
        lines.extend(self.hint_lines()?);
        Ok(lines.join("\n"))
    }

    fn status_hint(&self, pending: Option<&QuestionRecord>) -> Rendered<Option<String>> {
        let Some(hint) = self.round.hints.last() else {
            return Ok(None);
        };
        let count = self.round.questions.len() + usize::from(pending.is_some()) - hint.after;
        if pending.is_none() || (count > 0 && count.is_multiple_of(5)) {
            self.hint_lines()
        } else {
            Ok(None)
        }
    }

    fn chat_status(
        &self,
        header: String,
        pending: Option<&QuestionRecord>,
        skipped: Option<String>,
    ) -> Rendered {
        let entries = self
            .round
            .questions
            .iter()
            .chain(pending)
            .enumerate()
            .map(|(i, item)| {
                self.messages
                    .question(&(i + 1).to_string(), item, "status.entry")
            })
            .collect::<Rendered<Vec<_>>>()?;
        let mut lines = vec![header];
        lines.extend(self.wrong_line()?);
        lines.extend(self.status_hint(pending)?);
        lines.extend(skipped);
        chat_text(self.messages, lines, entries)
    }

    pub(crate) fn resume(&self) -> Rendered {
        let header = self.messages.render(
            "start.resume_header",
            &[("header", &self.status_header("status.chat_header")?)],
        )?;
        self.chat_status(header, None, None)
    }

    pub(crate) fn success(&self) -> Rendered {
        let wrong = if self.round.wrong.recent.is_empty() {
            String::new()
        } else {
            self.messages.render(
                "answer.wrong_guess_section",
                &[("wrongGuesses", &format_wrong_guesses(&self.round.wrong))],
            )?
        };
        let hint_count = self.round.hints.len().to_string();
        let hints = if self.round.hints.is_empty() {
            self.messages.fixed("answer.hint_section_none")
        } else {
            let list = self
                .round
                .hints
                .iter()
                .enumerate()
                .map(|(index, hint)| {
                    self.messages.render(
                        "answer.hint_item",
                        &[
                            ("question", &format!("힌트 #{}", index + 1)),
                            ("answer", &hint.text),
                        ],
                    )
                })
                .collect::<Rendered<Vec<_>>>()?
                .join("\n");
            self.messages.render(
                "answer.hint_section_used",
                &[("hintCount", &hint_count), ("hintList", &list)],
            )?
        };
        self.messages.render(
            "answer.success",
            &[
                ("target", &self.round.topic.name),
                ("questionCount", &self.round.questions.len().to_string()),
                ("hintCount", &hint_count),
                ("maxHints", "1"),
                ("wrongGuessBlock", &wrong),
                ("hintBlock", &hints),
            ],
        )
    }

    pub(crate) fn surrender(&self) -> Rendered {
        let hints = if self.round.hints.is_empty() {
            String::new()
        } else {
            let header = self.messages.render(
                "surrender.hint_block_header",
                &[("hintCount", &self.round.hints.len().to_string())],
            )?;
            let lines = self
                .round
                .hints
                .iter()
                .enumerate()
                .map(|(index, hint)| {
                    self.messages.render(
                        "surrender.hint_item",
                        &[
                            ("hintNumber", &(index + 1).to_string()),
                            ("content", &hint.text),
                        ],
                    )
                })
                .collect::<Rendered<Vec<_>>>()?
                .join("\n");
            format!("{header}{lines}")
        };
        let title = self.messages.topic_title(&self.round.topic)?;
        let category = self
            .messages
            .render("surrender.category_line", &[("category", &title)])?;
        self.messages.render(
            "surrender.result",
            &[
                ("target", &self.round.topic.name),
                ("hintBlock", &hints),
                ("categoryLine", &category),
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_values_are_never_interpreted_as_placeholders() {
        let output = sample()
            .render(
                "answer.wrong_guess",
                &[("nickname", "{guess}"), ("guess", "{target}")],
            )
            .unwrap();
        assert_eq!(output, "{guess}님 「{target}」는 정답이 아닙니다");
    }

    #[test]
    fn prefix_and_help_asset_never_disagree() {
        assert!(matches!(help("/스자"), Reply::Help { image, .. } if !image.is_empty()));
        let Reply::Text(text) = help("/20q") else {
            panic!()
        };
        assert!(text.contains("/20q 시작"));
        assert!(!text.contains("/스자"));
    }

    #[test]
    fn text_help_lists_all_groups_in_one_message() {
        let Reply::Text(text) = help("/20q") else {
            panic!()
        };
        assert!(text.contains("/20q 시작 식재료"));
        assert!(text.contains("표현 — 사자성어, 속담"));
        assert!(text.chars().count() <= 500);
    }

    #[test]
    fn wrong_guesses_rendering_is_bounded_even_for_many_long_entries() {
        let guesses: Vec<String> = (0..50)
            .map(|i| format!("{i:02}{}", "가".repeat(248)))
            .collect();
        let rendered = format_wrong_guesses(&WrongGuesses {
            total: guesses.len(),
            recent: guesses,
        });
        assert!(rendered.ends_with(" 외 40개"));
        assert!(rendered.contains("49"));
        assert!(!rendered.contains("00가"));
        assert!(rendered.chars().count() < 400);
    }

    #[test]
    fn surrender_joins_multiple_hints_with_newlines() {
        let round = Round {
            topic: crate::game::Topic {
                name: "고양이".into(),
                category: crate::category::Category::Organism,
                details: serde_json::Map::new(),
            },
            created_at: 0,
            expires_at: 1,
            questions: Vec::new(),
            hints: vec![
                crate::game::round::Hint {
                    text: "첫째".into(),
                    after: 0,
                    meta: None,
                },
                crate::game::round::Hint {
                    text: "둘째".into(),
                    after: 0,
                    meta: None,
                },
            ],
            wrong: WrongGuesses::default(),
            players: std::collections::BTreeMap::new(),
            ballot: None,
            guess_wait: 0,
        };
        let text = sample().round(&round).surrender().unwrap();
        assert!(text.contains("힌트 #1: 첫째\n  힌트 #2: 둘째"));
    }
}
