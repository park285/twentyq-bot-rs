use rand::seq::{IndexedRandom, IteratorRandom};
use std::collections::{BTreeMap, HashSet};

use super::Catalog;
use crate::{
    category::Category,
    command::TopicRequest,
    game::{Topic, literal_key},
};

impl Category {
    pub(crate) const fn topic_label(self) -> &'static str {
        match self {
            Self::IdiomProverb => "표현",
            _ => self.label(),
        }
    }

    pub(crate) const fn subcategories(self) -> &'static [&'static str] {
        match self {
            Self::Organism => &["동물", "식물·균류·미생물"],
            Self::Food => &["요리·간식·음료", "식재료"],
            Self::Object => &["생활·의류·잡화", "도구·문화·여가", "기기·교통·설비"],
            Self::Place => &["공간·시설·건축", "자연·지역"],
            Self::Concept => &["마음·생활", "사회·문화", "자연·과학·추상"],
            Self::Movie => &["한국 영화", "해외 영화"],
            Self::IdiomProverb => &["사자성어", "속담"],
        }
    }
}

impl Topic {
    pub(crate) fn subcategory(&self) -> Option<&'static str> {
        let label = self.details.get("subcategory")?.as_str()?;
        self.category
            .subcategories()
            .iter()
            .copied()
            .find(|&s| s == label)
    }

    pub(crate) fn repeats_category(&self, asked: &str) -> bool {
        let parent = self.category.topic_label();
        let asked = group_chars(asked);
        if asked.clone().eq(parent.chars()) {
            return true;
        }
        self.subcategory().is_some_and(|label| {
            let group = group_chars(label);
            asked.clone().eq(group.clone())
                || asked.clone().eq(parent.chars().chain(group.clone()))
                || asked.eq(group.chain(parent.chars()))
        })
    }
}

fn group_chars(text: &str) -> impl Iterator<Item = char> + Clone {
    text.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '·' | '/' | '→' | '>'))
}

fn key(text: &str) -> String {
    group_chars(&literal_key(text)).collect()
}

fn group_name(input: &str) -> Option<(Category, &'static str)> {
    Category::ALL.into_iter().find_map(|category| {
        category
            .subcategories()
            .iter()
            .copied()
            .find(|label| key(label) == input)
            .map(|label| (category, label))
    })
}

type Selection = (TopicRequest, Option<&'static str>);

fn with_parent(parent: Category, rest: &str) -> Option<Selection> {
    let (category, label) = group_name(rest)?;
    Some(if parent == category {
        (TopicRequest::Specific(category), Some(label))
    } else {
        (TopicRequest::Unknown, None)
    })
}

fn both_expression_groups(full: &str) -> bool {
    matches!(full.trim_prefix("표현"), "사자성어속담" | "속담사자성어")
}

impl TopicRequest {
    pub(crate) fn permits_external_draw(self, mut words: &[&str]) -> bool {
        let Self::Specific(category) = self else {
            return self == Self::Default;
        };
        let input = words;
        while let Some((&word, rest)) = words.split_first() {
            if let ["일상", "사물", tail @ ..] = words {
                words = tail;
                continue;
            }
            if matches!(word, "사자성어" | "속담")
                || (word != "표현" && word.parse::<Category>().is_err())
            {
                return category == Category::IdiomProverb
                    && both_expression_groups(&key(&input.concat()));
            }
            words = rest;
        }
        true
    }
}

pub fn selection(words: &[&str]) -> Selection {
    if words.is_empty() {
        return (TopicRequest::Default, None);
    }
    let full = key(&words.concat());
    if both_expression_groups(&full) {
        return (TopicRequest::Specific(Category::IdiomProverb), None);
    }
    if let Some((category, label)) = group_name(&full) {
        return (TopicRequest::Specific(category), Some(label));
    }
    for (word, rest) in words.split_first().into_iter().chain(words.split_last()) {
        if !rest.is_empty()
            && let Ok(parent) = word.parse()
            && let Some(choice) = with_parent(parent, &key(&rest.concat()))
        {
            return choice;
        }
    }
    for parent in Category::ALL {
        let label = parent.topic_label();
        if let Some(rest) = full
            .strip_prefix(label)
            .or_else(|| full.strip_suffix(label))
            && let Some(choice) = with_parent(parent, rest)
        {
            return choice;
        }
    }
    if !words.contains(&"표현") {
        return (TopicRequest::select(words), None);
    }
    let parents: Vec<_> = words
        .iter()
        .map(|&word| match word {
            "표현" => Category::IdiomProverb.key(),
            _ => word,
        })
        .collect();
    (TopicRequest::select(&parents), None)
}

#[derive(Default)]
pub(super) struct Pool {
    groups: BTreeMap<Option<&'static str>, Vec<usize>>,
}

impl Pool {
    pub(super) fn add(&mut self, topic: &Topic, index: usize) {
        self.groups
            .entry(topic.subcategory())
            .or_default()
            .push(index);
    }

    fn available(
        &self,
        group: Option<&str>,
        allowed: impl Fn(usize) -> bool + Copy,
    ) -> impl Iterator<Item = &[usize]> {
        self.groups
            .iter()
            .filter(move |(label, _)| group.is_none() || **label == group)
            .map(|(_, indices)| indices.as_slice())
            .filter(move |indices| indices.iter().copied().any(allowed))
    }
}

impl Catalog {
    pub(super) fn complete(&self) -> bool {
        Category::ALL.into_iter().all(|category| {
            self.pools.get(&category).is_some_and(|pool| {
                !pool.groups.contains_key(&None)
                    && category
                        .subcategories()
                        .iter()
                        .all(|&label| pool.groups.contains_key(&Some(label)))
            })
        })
    }

    pub(crate) fn select_group<'a>(
        &self,
        request: TopicRequest,
        group: Option<&str>,
        excluded: impl IntoIterator<Item = &'a String>,
    ) -> Option<&Topic> {
        let banned = excluded
            .into_iter()
            .filter_map(|name| self.canonical_name(name))
            .collect::<HashSet<_>>();
        let allowed = |i: usize| !banned.contains(self.topics[i].name.as_str());
        let mut rng = rand::rng();
        let (_, pool) = self
            .pools
            .iter()
            .filter(|(category, _)| request.allows(**category))
            .filter(|(_, pool)| pool.available(group, allowed).next().is_some())
            .choose(&mut rng)?;
        let indices = pool.available(group, allowed).choose(&mut rng)?;
        let index = indices
            .choose(&mut rng)
            .copied()
            .filter(|&i| allowed(i))
            .or_else(|| {
                indices
                    .iter()
                    .copied()
                    .filter(|&i| allowed(i))
                    .choose(&mut rng)
            })?;
        Some(&self.topics[index])
    }
}
