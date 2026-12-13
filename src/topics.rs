use std::collections::{BTreeMap, HashSet};

use rand::seq::IteratorRandom;
use serde::Deserialize;

use crate::category::Category;
use crate::command::TopicRequest;
use crate::game::Topic;

const SOURCES: [&str; 7] = [
    include_str!("../assets/topics/concept.json"),
    include_str!("../assets/topics/food.json"),
    include_str!("../assets/topics/movie.json"),
    include_str!("../assets/topics/object.json"),
    include_str!("../assets/topics/organism.json"),
    include_str!("../assets/topics/place.json"),
    include_str!("../assets/topics/saza.json"),
];

const BROAD: &str = "동물 식물 곤충 새 물고기 음식 과일 채소 고기 과자 음료 물건 가구 전자제품 도구 옷 장소 학교 공원 회사 개념 감정 운동 영화 속담 사자성어 관용어 견과류 생선 소스 한과 차 도시 수도 항구도시 마을 열대어 색 숫자 계절 날씨 소리 냄새 맛 문자 언어 스포츠 게임 놀이 여가 취미 인간관계 직업 직장생활 학교생활 악기 예술 음악 종교 경제 기술 과학 문학 역사 문화 정치 철학 윤리 심리 사회";

#[derive(Deserialize)]
struct Entry {
    name: String,
    details: serde_json::Map<String, serde_json::Value>,
}

pub struct Catalog(Vec<Topic>);

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error("malformed topic asset")]
    Invalid(#[from] jsonv::Invalid),
    #[error("empty topic category")]
    MissingCategory,
}

impl Catalog {
    pub fn load() -> Result<Self, CatalogError> {
        let mut topics = Vec::new();
        for source in SOURCES {
            let groups: BTreeMap<Category, Vec<Entry>> = jsonv::from_str(source)?;
            for (category, entries) in groups {
                topics.extend(
                    entries
                        .into_iter()
                        .map(|entry| Topic {
                            name: entry.name.trim().to_owned(),
                            category,
                            details: entry.details,
                        })
                        .filter(eligible),
                );
            }
        }
        if Category::ALL
            .iter()
            .any(|&category| !topics.iter().any(|topic| topic.category == category))
        {
            return Err(CatalogError::MissingCategory);
        }
        Ok(Self(topics))
    }

    pub(crate) fn canonical_name(&self, name: &str) -> Option<&str> {
        let target = crate::game::literal_key(name);
        if target.is_empty() {
            return None;
        }
        self.0
            .iter()
            .find(|topic| crate::game::literal_key(&topic.name) == target)
            .map(|topic| topic.name.as_str())
    }

    pub(crate) fn has_name(&self, name: &str) -> bool {
        self.canonical_name(name).is_some()
    }

    pub fn select(&self, request: TopicRequest, excluded: &[String]) -> Option<&Topic> {
        let banned = excluded
            .iter()
            .map(|name| name.trim().to_lowercase())
            .collect::<HashSet<_>>();
        self.0
            .iter()
            .filter(|topic| {
                request.allows(topic.category) && !banned.contains(&topic.name.to_lowercase())
            })
            .choose(&mut rand::rng())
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

#[cfg(test)]
mod tests {
    use super::*;

    fn archived_topic(category: Category, hash: &str) -> Option<Topic> {
        for source in SOURCES {
            let mut groups: BTreeMap<Category, Vec<Entry>> = jsonv::from_str(source).unwrap();
            let Some(entries) = groups.remove(&category) else {
                continue;
            };
            if let Some(entry) = entries
                .into_iter()
                .find(|entry| crate::scope::digest(entry.name.trim().as_bytes()) == hash)
            {
                return Some(Topic {
                    category,
                    name: entry.name.trim().to_owned(),
                    details: entry.details,
                });
            }
        }
        None
    }

    impl Catalog {
        pub(crate) fn pin_replay_topic(
            &mut self,
            category: Category,
            reference: Option<&str>,
        ) -> String {
            let topic = match reference {
                Some(hash) => {
                    archived_topic(category, hash).expect("topic is absent from the public catalog")
                }
                None => self
                    .0
                    .iter()
                    .find(|topic| topic.category == category)
                    .unwrap()
                    .clone(),
            };
            let target = topic.name.clone();
            self.0 = vec![topic];
            target
        }
    }

    #[test]
    fn all_categories_have_eligible_local_choices_and_respect_exhaustion() {
        let catalog = Catalog::load().unwrap();
        for category in Category::ALL {
            let request = TopicRequest::Specific(category);
            let first = catalog.select(request, &[]).unwrap();
            assert_eq!(first.category, category);
            let banned: Vec<_> = catalog
                .0
                .iter()
                .filter(|topic| topic.category == category)
                .map(|topic| topic.name.to_uppercase())
                .collect();
            assert!(catalog.select(request, &banned).is_none());
        }
    }

    #[test]
    fn rejects_ambiguous_and_overly_broad_topics() {
        for (category, name) in [
            (Category::Object, "배"),
            (Category::Concept, "밤"),
            (Category::Food, "견 과 류?"),
        ] {
            assert!(!eligible(&Topic {
                name: name.into(),
                category,
                details: serde_json::Map::new()
            }));
        }
    }
}
