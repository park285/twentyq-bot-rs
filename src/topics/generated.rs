use super::{ARCHIVE, AnswerOwner, aliases, answer_names, eligible};
use crate::command::{Command, DEFAULT_PREFIX, Question, separated_guess};
use crate::{
    category::Category,
    game::{Topic, literal_key},
};

pub fn playable_name(category: Category, name: &str) -> bool {
    if name.contains([
        '\r', '\n', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
    ]) {
        return false;
    }
    let name = name.trim();
    let key = literal_key(name);
    if key.is_empty()
        || key == category.topic_label()
        || key == category.label()
        || separated_guess(name).is_some()
    {
        return false;
    }
    let command = format!("{DEFAULT_PREFIX} 정답 {name}");
    let Some(Command::Ask(question @ Question::Guess(raw))) =
        Command::raw(DEFAULT_PREFIX, &command)
    else {
        return false;
    };
    raw == name
        && question.checked_body(|_| false, Some(raw)).is_some()
        && !crate::guard::blocks(raw)
}

fn identity(key: &str) -> &str {
    match ARCHIVE.owners.get(key) {
        Some(AnswerOwner::Unique { target, .. }) => target,
        Some(AnswerOwner::Ambiguous(_)) | None => key,
    }
}

fn agrees_with(candidate: &Topic, known: &Topic) -> bool {
    candidate.category == known.category
        && candidate.declared_place_kind() == known.declared_place_kind()
        && aliases(candidate).all(|alias| {
            let key = literal_key(alias);
            answer_names(known).any(|name| literal_key(name) == key)
        })
}

fn protected(key: &str) -> bool {
    ARCHIVE.owners.contains_key(key) || ARCHIVE.retired.contains(key)
}

fn free_topic(mut topic: Topic, key: &str) -> Result<Topic, String> {
    if ARCHIVE.retired.contains(key)
        || ARCHIVE.protected_prefixes.contains(key)
        || crate::game::literal_target_prefixes(key).any(protected)
        || aliases(&topic).any(|alias| protected(&literal_key(alias)))
    {
        return Err(topic.name);
    }
    if let Some(serde_json::Value::Array(aliases)) = topic.details.get_mut("aliases") {
        aliases.clear();
    }
    let trimmed = topic.name.trim();
    if trimmed.len() != topic.name.len() {
        topic.name = trimmed.to_owned();
    }
    Ok(topic)
}

pub fn resolve_generated(topic: Topic, banned: &[String]) -> Result<Topic, String> {
    if !eligible(&topic) || !playable_name(topic.category, &topic.name) {
        return Err(topic.name);
    }
    let key = literal_key(&topic.name);
    let target = identity(&key);
    if target != key
        || banned
            .iter()
            .any(|name| crate::game::literal_collision(identity(&literal_key(name)), target))
    {
        return Err(topic.name);
    }
    let known = match ARCHIVE.owners.get(&key) {
        Some(AnswerOwner::Unique { index, .. }) => &ARCHIVE.active[*index],
        Some(AnswerOwner::Ambiguous(indices)) => {
            let Some(sense) = indices
                .iter()
                .map(|&index| &ARCHIVE.active[index])
                .find(|sense| sense.category == topic.category && literal_key(&sense.name) == key)
            else {
                return Err(topic.name);
            };
            sense
        }
        None => return free_topic(topic, &key),
    };
    if !agrees_with(&topic, known) {
        return Err(topic.name);
    }
    Ok(known.clone())
}
