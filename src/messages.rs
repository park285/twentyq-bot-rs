use std::fmt::Write;
use std::sync::LazyLock;

use serde::Deserialize;
use serde_json::Value;

use crate::game::round::{QuestionRecord, Round};
use crate::scope::digest;
use crate::turn::Reply;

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

impl Round {
    fn wrong_line(&self) -> Option<String> {
        (!self.wrong.is_empty()).then(|| {
            render(
                "status.wrong_guesses",
                &[("guesses", &self.wrong.join(", "))],
            )
        })
    }

    fn hint_line(&self) -> Option<String> {
        self.hint.as_ref().map(|hint| {
            render(
                "status.hint_line",
                &[("number", "1"), ("content", &hint.text)],
            )
        })
    }

    pub(crate) fn status(&self, pending: Option<&QuestionRecord>) -> Vec<Reply> {
        let remaining = if self.hint.is_some() { "0" } else { "1" };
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
        let mut replies = vec![Reply::Text(lines.join("\n"))];
        if let Some(hint) = &self.hint {
            let count = self.questions.len() + usize::from(pending.is_some()) - hint.after;
            if (pending.is_none() || (count > 0 && count.is_multiple_of(5)))
                && let Some(text) = self.hint_line()
            {
                replies.push(Reply::Text(text));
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
        if let Some(hint) = self.hint_line() {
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
        let wrong = if self.wrong.is_empty() {
            String::new()
        } else {
            render(
                "answer.wrong_guess_section",
                &[("wrongGuesses", &self.wrong.join(", "))],
            )
        };
        let hints = self.hint.as_ref().map_or_else(
            || fixed("answer.hint_section_none"),
            |hint| {
                let item = render(
                    "answer.hint_item",
                    &[("question", "힌트 #1"), ("answer", &hint.text)],
                );
                render(
                    "answer.hint_section_used",
                    &[("hintCount", "1"), ("hintList", &item)],
                )
            },
        );
        render(
            "answer.success",
            &[
                ("target", &self.topic.name),
                ("questionCount", &self.questions.len().to_string()),
                ("hintCount", if self.hint.is_some() { "1" } else { "0" }),
                ("maxHints", "1"),
                ("wrongGuessBlock", &wrong),
                ("hintBlock", &hints),
            ],
        )
    }

    pub(crate) fn surrender(&self) -> String {
        let hints = self.hint.as_ref().map_or_else(String::new, |hint| {
            let header = render("surrender.hint_block_header", &[("hintCount", "1")]);
            let line = render(
                "surrender.hint_item",
                &[("hintNumber", "1"), ("content", &hint.text)],
            );
            format!("{header}{line}")
        });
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
}
