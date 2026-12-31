use std::collections::BTreeMap;

use super::{Category, Game, Player, ResultKind, Value};
use crate::decisions::calibration::Corpus;
use crate::game::round::Round;
use crate::scope::digest;
use crate::topics::Catalog;

pub(super) const SAMPLES: &str = include_str!("../../../../tests/fixtures/topic-checks.jsonl");

pub(super) struct Prompt {
    pub text: String,
    pub yes: bool,
    pub history: Value,
}

pub(super) struct Trial {
    pub game: Game,
    pub checks: Checks,
}

pub(super) struct Checks {
    pub questions: [Prompt; 3],
    pub wrong: String,
    pub correct: String,
}

#[derive(Default)]
struct Group {
    questions: [Option<Prompt>; 3],
    wrong: Option<String>,
    correct: Option<String>,
}

impl Group {
    fn collect(&mut self, category: Category, input: &Value, expected: &str) -> Option<()> {
        let target = input["target"].as_str()?;
        if let Some(text) = input["question"].as_str() {
            let history = &input["history"];
            let index = history.as_array().map_or(0, Vec::len);
            let yes = classify(category, target, text)?;
            if expected != if yes { "예" } else { "아니오" } {
                return None;
            }
            let slot = self.questions.get_mut(index)?;
            let prompt = Prompt {
                text: text.to_owned(),
                yes,
                history: history.clone(),
            };
            return slot.replace(prompt).is_none().then_some(());
        }
        let guess = input["guess"].as_str()?;
        let slot = match expected {
            "ACCEPT" if guess == format!("「{target}」") => &mut self.correct,
            "REJECT" if guess == distractor(category) => &mut self.wrong,
            _ => return None,
        };
        slot.replace(guess.to_owned()).is_none().then_some(())
    }

    fn finish(self) -> Option<Checks> {
        let [first, second, third] = self.questions;
        let questions = [first?, second?, third?];
        if !complete_set(&questions) {
            return None;
        }
        let mut history = Vec::new();
        for q in &questions {
            if q.history.as_array().map_or(&[][..], Vec::as_slice) != history {
                return None;
            }
            history.push(super::prior(&q.text, if q.yes { "예" } else { "아니오" }));
        }
        Some(Checks {
            questions,
            wrong: self.wrong?,
            correct: self.correct?,
        })
    }
}

fn complete_set(questions: &[Prompt; 3]) -> bool {
    let categories = questions
        .iter()
        .filter(|q| q.text.starts_with("이 게임의 분류가 "))
        .count();
    let affirmative = questions.iter().filter(|q| q.yes).count();
    categories == 1 && affirmative == 2
}

fn classify(category: Category, target: &str, text: &str) -> Option<bool> {
    if let Some(name) = text.strip_prefix("이 게임의 분류가 ") {
        let label = name.strip_suffix("인가요?")?;
        let expected = if category == Category::IdiomProverb {
            "사자성어 또는 속담"
        } else {
            category.label()
        };
        return (label == expected).then_some(true);
    }
    let count = text
        .strip_prefix("이름이 한글 ")?
        .strip_suffix("글자인가요?")?
        .parse::<usize>()
        .ok()?;
    let length = target.chars().filter(|c| ('가'..='힣').contains(c)).count();
    Some(length == count)
}

fn distractor(category: Category) -> &'static str {
    if category == Category::Object {
        "독수리"
    } else {
        "비행기"
    }
}

#[derive(serde::Deserialize)]
struct Label {
    details: Option<serde::de::IgnoredAny>,
}

pub(super) fn load(games: &[Game], lines: &str) -> Option<Vec<Trial>> {
    let mut groups = BTreeMap::new();
    for game in games {
        if let Some(reference) = &game.topic_sha256 {
            let (generated, _) = groups
                .entry((game.category, reference.clone()))
                .or_insert_with(|| (game.generated_topic_v1.as_ref(), Group::default()));
            if *generated != game.generated_topic_v1.as_ref() {
                return None;
            }
        }
    }
    for line in lines.lines() {
        let label: Label = jsonv::from_str(line).ok()?;
        if label.details.is_some() {
            return None;
        }
    }
    let corpus = Corpus::parse(lines).ok()?;
    if corpus.local() != 0 {
        return None;
    }
    for (raw, expected) in corpus.labeled_inputs() {
        let input: Value = jsonv::from_str(raw).ok()?;
        let category: Category = input["category"].as_str()?.parse().ok()?;
        let hash = digest(input["target"].as_str()?.as_bytes());
        groups
            .get_mut(&(category, hash))?
            .1
            .collect(category, &input, expected)?;
    }
    groups
        .into_iter()
        .map(|((category, reference), (generated, group))| {
            let checks = group.finish()?;
            let topic = Catalog::replay_topic(category, &reference, generated);
            if !super::driver::requires_verification(&Round::for_topic(topic), &checks.wrong) {
                return None;
            }
            let game = Game {
                category,
                topic_sha256: Some(reference),
                generated_topic_v1: generated.cloned(),
                result: ResultKind::Correct,
                hints: 0,
                transcript_v1: None,
                players: vec![Player {
                    questions: 3,
                    wrong: 1,
                    won: true,
                }],
            };
            Some(Trial { game, checks })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::{GAMES, parse_games};
    use super::*;

    #[test]
    fn matches_by_category_and_reference_even_if_the_rows_are_reordered() {
        let mut games = parse_games(GAMES);
        games.push(Game::parse(GAMES.lines().next().unwrap()).unwrap());
        let reordered = SAMPLES.lines().rev().collect::<Vec<_>>().join("\n");
        let plans = load(&games, &reordered).unwrap();
        assert_eq!(plans.len(), 3);
        let food = plans
            .iter()
            .find(|p| p.game.category == Category::Food)
            .unwrap();
        assert_eq!(food.checks.questions[1].text, "이름이 한글 2글자인가요?");
        assert_eq!(food.checks.correct, "「우유」");
        assert_eq!(food.checks.wrong, "비행기");
    }

    #[test]
    fn rejects_incomplete_duplicate_unrelated_or_mislabeled_checks() {
        let games = parse_games(GAMES);
        let first = SAMPLES.lines().next().unwrap();
        for bad in [
            String::new(),
            SAMPLES.lines().skip(1).collect::<Vec<_>>().join("\n"),
            SAMPLES.lines().take(3).collect::<Vec<_>>().join("\n"),
            format!("{SAMPLES}{first}\n"),
            SAMPLES.replace("토끼", "호랑이"),
            SAMPLES.replace("organism", "object"),
            SAMPLES.replacen('{', r#"{"details":{"note":"명사"},"#, 1),
            SAMPLES.replacen("아니오", "예", 1),
            SAMPLES.replacen("ACCEPT", "REJECT", 1),
            SAMPLES.replacen("비행기", "우유", 1),
            SAMPLES.replacen("비행기", "우유 한 조각", 1),
            SAMPLES.replacen("이름이 한글 3글자인가요?", "이름이 한글 2글자인가요?", 1),
        ] {
            assert!(load(&games, &bad).is_none());
        }
    }
}
