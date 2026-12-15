use std::fmt::Write;
use std::sync::LazyLock;

use serde::Deserialize;
use serde_json::Value;

use crate::game::round::{MAX_WRONG_SHOWN, QuestionRecord, Round, WrongGuesses};
use crate::scope::digest;
use crate::turn::Reply;

pub mod reports;

static MESSAGES: LazyLock<Value> = LazyLock::new(|| {
    yaml_serde::from_str(include_str!("../assets/game-messages.yml"))
        .expect("the built-in Korean message catalog must be valid YAML")
});

pub fn render(key: &str, replacements: &[(&str, &str)]) -> String {
    let mut text = key
        .split('.')
        .fold(&MESSAGES["toon"], |v, part| &v[part])
        .as_str()
        .unwrap_or_else(|| panic!("missing built-in template {key}"));
    let mut result = String::with_capacity(text.len());
    while let Some((before, tail)) = text.split_once('{') {
        let (name, after) = tail
            .split_once('}')
            .expect("template placeholder must close");
        result.push_str(before);
        let (_, value) = replacements
            .iter()
            .find(|(param, _)| *param == name)
            .unwrap_or_else(|| panic!("missing argument {name} in {key}"));
        result.push_str(value);
        text = after;
    }
    result.push_str(text);
    result
}

pub fn fixed(key: &str) -> String {
    render(key, &[])
}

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
    if prefix == "/스자" {
        Reply::Help { image: IMAGE, text }
    } else {
        Reply::Text(text)
    }
}

fn question(index: usize, item: &QuestionRecord) -> String {
    let mut number = (index + 1).to_string();
    if item.chain {
        number.push_str(&fixed("status.chain_suffix"));
    }
    render(
        "status.question_answer",
        &[
            ("number", &number),
            ("question", &item.question),
            ("answer", item.answer.text()),
        ],
    )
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

impl Round {
    fn wrong_line(&self) -> Option<String> {
        (!self.wrong.recent.is_empty()).then(|| {
            render(
                "status.wrong_guesses",
                &[("guesses", &format_wrong_guesses(&self.wrong))],
            )
        })
    }

    fn hint_lines(&self) -> Option<String> {
        (!self.hints.is_empty()).then(|| {
            self.hints
                .iter()
                .enumerate()
                .map(|(index, hint)| {
                    render(
                        "status.hint_line",
                        &[
                            ("number", &(index + 1).to_string()),
                            ("content", &hint.text),
                        ],
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
    }

    pub(crate) fn status(&self, pending: Option<&QuestionRecord>) -> Vec<Reply> {
        self.status_parts(pending)
            .into_iter()
            .map(Reply::Text)
            .collect()
    }

    pub(crate) fn status_text(&self) -> String {
        self.status_parts(None).join("\n")
    }

    fn status_parts(&self, pending: Option<&QuestionRecord>) -> Vec<String> {
        let remaining = if self.hints.is_empty() { "1" } else { "0" };
        let mut lines = vec![render(
            "status.header_with_category",
            &[
                ("category", self.topic.category.label()),
                ("remaining", remaining),
            ],
        )];
        lines.extend(self.wrong_line());
        let entries = self.questions.iter().chain(pending);
        lines.extend(
            entries
                .enumerate()
                .map(|(index, item)| question(index, item)),
        );
        let mut replies = vec![lines.join("\n")];
        if let Some(hint) = self.hints.last() {
            let count = self.questions.len() + usize::from(pending.is_some()) - hint.after;
            if (pending.is_none() || (count > 0 && count.is_multiple_of(5)))
                && let Some(text) = self.hint_lines()
            {
                replies.push(text);
            }
        }
        replies
    }

    pub(crate) fn resume(&self) -> String {
        let category = render(
            "start.resume_category_line",
            &[("category", self.topic.category.label())],
        );
        let mut parts = vec![render(
            "start.resume_header",
            &[("categoryLine", &category)],
        )];
        if let Some(hint) = self.hint_lines() {
            parts.push(format!("{}\n{hint}", fixed("start.resume_hint_header")));
        }
        parts.extend(self.wrong_line());
        if !self.questions.is_empty() {
            let history = self
                .questions
                .iter()
                .enumerate()
                .map(|(i, entry)| question(i, entry))
                .collect::<Vec<_>>();
            parts.push(format!(
                "{}\n{}",
                fixed("start.resume_qna_header"),
                history.join("\n")
            ));
        }
        parts.join("\n\n")
    }

    pub(crate) fn success(&self) -> String {
        let wrong = if self.wrong.recent.is_empty() {
            String::new()
        } else {
            render(
                "answer.wrong_guess_section",
                &[("wrongGuesses", &format_wrong_guesses(&self.wrong))],
            )
        };
        let hint_count = self.hints.len().to_string();
        let hints = if self.hints.is_empty() {
            fixed("answer.hint_section_none")
        } else {
            let list = self
                .hints
                .iter()
                .enumerate()
                .map(|(index, hint)| {
                    render(
                        "answer.hint_item",
                        &[
                            ("question", &format!("힌트 #{}", index + 1)),
                            ("answer", &hint.text),
                        ],
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            render(
                "answer.hint_section_used",
                &[("hintCount", &hint_count), ("hintList", &list)],
            )
        };
        render(
            "answer.success",
            &[
                ("target", &self.topic.name),
                ("questionCount", &self.questions.len().to_string()),
                ("hintCount", &hint_count),
                ("maxHints", "1"),
                ("wrongGuessBlock", &wrong),
                ("hintBlock", &hints),
            ],
        )
    }

    pub(crate) fn surrender(&self) -> String {
        let hints = if self.hints.is_empty() {
            String::new()
        } else {
            let header = render(
                "surrender.hint_block_header",
                &[("hintCount", &self.hints.len().to_string())],
            );
            let lines = self
                .hints
                .iter()
                .enumerate()
                .map(|(index, hint)| {
                    render(
                        "surrender.hint_item",
                        &[
                            ("hintNumber", &(index + 1).to_string()),
                            ("content", &hint.text),
                        ],
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            format!("{header}{lines}")
        };
        let category = render(
            "surrender.category_line",
            &[("category", self.topic.category.label())],
        );
        render(
            "surrender.result",
            &[
                ("target", &self.topic.name),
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
        let output = render(
            "answer.wrong_guess",
            &[("nickname", "{guess}"), ("guess", "{target}")],
        );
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
                },
                crate::game::round::Hint {
                    text: "둘째".into(),
                    after: 0,
                },
            ],
            wrong: WrongGuesses::default(),
            players: std::collections::BTreeMap::new(),
            ballot: None,
            guess_wait: 0,
        };
        let text = round.surrender();
        assert!(text.contains("힌트 #1: 첫째\n  힌트 #2: 둘째"));
    }
}
