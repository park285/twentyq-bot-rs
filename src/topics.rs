use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use serde::Deserialize;

use crate::category::Category;
use crate::command::TopicRequest;
use crate::game::{PlaceKind, Topic, literal_key};

mod generated;
mod groups;
pub(crate) mod replay;
pub(crate) use generated::{playable_name, resolve_generated};
pub(crate) use groups::selection;

const SOURCES: [&str; 7] = [
    include_str!("../assets/topics/concept.json"),
    include_str!("../assets/topics/food.json"),
    include_str!("../assets/topics/movie.json"),
    include_str!("../assets/topics/object.json"),
    include_str!("../assets/topics/organism.json"),
    include_str!("../assets/topics/place.json"),
    include_str!("../assets/topics/saza.json"),
];

const RETIRED: &str = include_str!("../assets/topic-archive.json");

const BROAD: &str = "동물 식물 곤충 새 물고기 음식 과일 채소 고기 과자 음료 물건 가구 전자제품 도구 옷 장소 학교 공원 회사 개념 감정 운동 영화 속담 사자성어 관용어 견과류 생선 소스 한과 차 도시 수도 항구도시 마을 열대어 색 숫자 계절 날씨 소리 냄새 맛 문자 언어 스포츠 게임 놀이 여가 취미 인간관계 직업 직장생활 학교생활 악기 예술 음악 종교 경제 기술 과학 문학 역사 문화 정치 철학 윤리 심리 사회";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    name: String,
    details: serde_json::Map<String, serde_json::Value>,
}

fn read_topics(source: &str) -> Result<impl Iterator<Item = Topic>, jsonv::Invalid> {
    let groups: BTreeMap<Category, Vec<Entry>> = jsonv::from_str(source)?;
    Ok(groups.into_iter().flat_map(|(category, entries)| {
        entries.into_iter().map(move |entry| Topic {
            name: entry.name.trim().to_owned(),
            category,
            details: entry.details,
        })
    }))
}

pub(crate) fn aliases(topic: &Topic) -> impl Iterator<Item = &str> {
    topic
        .details
        .get("aliases")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
}

pub(crate) fn answer_names(topic: &Topic) -> impl Iterator<Item = &str> {
    std::iter::once(topic.name.as_str()).chain(aliases(topic))
}

pub struct Catalog {
    topics: Vec<Topic>,
    names: HashMap<String, usize>,
    pools: BTreeMap<Category, groups::Pool>,
}

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error("malformed topic asset")]
    Invalid(#[from] jsonv::Invalid),
    #[error("empty topic category")]
    MissingCategory,
}

impl Catalog {
    pub fn load() -> Result<Self, CatalogError> {
        let catalog = Self::index(ARCHIVE.active.clone());
        if !catalog.complete() {
            return Err(CatalogError::MissingCategory);
        }
        Ok(catalog)
    }

    fn index(topics: Vec<Topic>) -> Self {
        let mut names = HashMap::with_capacity(topics.len());
        let mut pools = BTreeMap::<Category, groups::Pool>::new();
        for (index, topic) in topics.iter().enumerate() {
            pools.entry(topic.category).or_default().add(topic, index);
            for key in answer_names(topic)
                .map(literal_key)
                .filter(|key| !key.is_empty())
            {
                names.entry(key).or_insert(index);
            }
        }
        Self {
            topics,
            names,
            pools,
        }
    }

    pub(crate) fn canonical_name(&self, name: &str) -> Option<&str> {
        self.names
            .get(&literal_key(name))
            .map(|&index| self.topics[index].name.as_str())
    }
}

fn quality_key(text: &str) -> String {
    let mut key = text.to_lowercase();
    key.retain(|c| !c.is_whitespace() && !"?？!！.,/-_~".contains(c));
    if let Some(suffix) = ["인가요", "일까요", "나요", "가요", "인가", "일까", "요"]
        .into_iter()
        .find(|s| key.ends_with(s))
    {
        key.truncate(key.len() - suffix.len());
    }
    key
}

pub fn eligible(topic: &Topic) -> bool {
    has_clear_scope(topic)
        && !ARCHIVE
            .excluded
            .contains(&(topic.category, literal_key(&topic.name)))
}

fn has_clear_scope(topic: &Topic) -> bool {
    let name = topic.name.trim();
    if name.is_empty()
        || matches!(
            (topic.category, name),
            (Category::Concept, "밤" | "사과") | (Category::Object, "배" | "병")
        )
    {
        return false;
    }
    let key = quality_key(name);
    if key.is_empty() || BROAD.split_whitespace().any(|term| term == key) {
        return false;
    }
    if let Some(scope) = topic
        .details
        .get("scope")
        .and_then(serde_json::Value::as_str)
    {
        let key = quality_key(scope);
        if ["broad", "category", "family", "group", "type", "kind"]
            .iter()
            .any(|term| key.contains(term))
        {
            return false;
        }
    }
    true
}

impl Topic {
    pub(crate) fn declared_place_kind(&self) -> Option<PlaceKind> {
        let kind = self.details.get("place_kind")?;
        kind.as_str()?;
        PlaceKind::deserialize(kind).ok()
    }

    pub(crate) fn place_kind(&self) -> Option<PlaceKind> {
        if self.category != Category::Place {
            return None;
        }
        if self.details.contains_key("place_kind")
            || ["summary", "scope", "answer_scope"]
                .iter()
                .any(|key| self.details.contains_key(*key))
        {
            return self.declared_place_kind();
        }
        let hash = crate::scope::digest(self.name.trim().as_bytes());
        Catalog::archived_topic(self.category, &hash)?.declared_place_kind()
    }
}

enum AnswerOwner {
    Unique { index: usize, target: String },
    Ambiguous(Vec<usize>),
}

#[derive(Default)]
struct Archive {
    active: Vec<Topic>,
    by_hash: BTreeMap<Category, BTreeMap<String, Topic>>,
    excluded: HashSet<(Category, String)>,
    owners: HashMap<String, AnswerOwner>,
    retired: HashSet<String>,
    protected_prefixes: HashSet<String>,
}

static ARCHIVE: LazyLock<Archive> = LazyLock::new(archive);

impl Archive {
    fn index_answers(&mut self, topic: &Topic) {
        let index = self.active.len();
        let target = literal_key(&topic.name);
        for name in answer_names(topic) {
            self.owners
                .entry(literal_key(name))
                .and_modify(|entry| match entry {
                    AnswerOwner::Unique { index: first, .. } => {
                        *entry = AnswerOwner::Ambiguous(vec![*first, index]);
                    }
                    AnswerOwner::Ambiguous(indices) => indices.push(index),
                })
                .or_insert_with(|| AnswerOwner::Unique {
                    index,
                    target: target.clone(),
                });
        }
        self.active.push(topic.clone());
    }

    fn insert(&mut self, topic: Topic) {
        let hash = crate::scope::digest(topic.name.as_bytes());
        self.by_hash
            .entry(topic.category)
            .or_default()
            .entry(hash)
            .or_insert(topic);
    }
}

fn archive() -> Archive {
    let mut archive = Archive::default();
    for source in SOURCES {
        for topic in read_topics(source).expect("embedded topic catalog must be valid") {
            if has_clear_scope(&topic) {
                archive.index_answers(&topic);
            }
            archive
                .excluded
                .extend(aliases(&topic).map(|name| (topic.category, literal_key(name))));
            archive.insert(topic);
        }
    }
    for topic in read_topics(RETIRED).expect("embedded topic archive must be valid") {
        archive
            .retired
            .extend(answer_names(&topic).map(literal_key));
        archive
            .excluded
            .insert((topic.category, literal_key(&topic.name)));
        archive.insert(topic);
    }
    for key in archive.owners.keys().chain(&archive.retired) {
        archive
            .protected_prefixes
            .extend(crate::game::literal_target_prefixes(key).map(str::to_owned));
    }
    archive
}

impl Catalog {
    pub(crate) fn unlisted(key: &str) -> bool {
        !ARCHIVE.owners.contains_key(key)
    }

    pub(crate) fn unlisted_keys(names: &[String]) -> HashSet<String> {
        names
            .iter()
            .map(|name| literal_key(name))
            .filter(|key| Self::unlisted(key))
            .collect()
    }

    pub(crate) fn ambiguous_target(key: &str) -> bool {
        matches!(ARCHIVE.owners.get(key), Some(AnswerOwner::Ambiguous(_)))
    }

    pub(crate) fn accepts_alias(category: Category, target: &str, alias: &str) -> bool {
        if Self::ambiguous_target(target) {
            return false;
        }
        match ARCHIVE.owners.get(alias) {
            None => true,
            Some(AnswerOwner::Unique { index, target: key }) => {
                ARCHIVE.active[*index].category == category && key == target
            }
            Some(AnswerOwner::Ambiguous(_)) => false,
        }
    }

    pub(crate) fn archived_topic(category: Category, hash: &str) -> Option<&'static Topic> {
        ARCHIVE.by_hash.get(&category)?.get(hash)
    }
}

#[cfg(test)]
mod tests;
