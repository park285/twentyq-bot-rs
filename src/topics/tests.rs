use super::*;
use crate::command::{Command, Question};
use crate::game::round::{Next, Round, WrongGuesses};
use std::assert_matches;

impl Catalog {
    fn select(&self, request: TopicRequest, excluded: &[String]) -> Option<&Topic> {
        self.select_group(request, None, excluded)
    }

    pub(crate) fn pin_replay_topic(
        &mut self,
        category: Category,
        reference: Option<&str>,
    ) -> String {
        let topic = match reference {
            Some(hash) => Self::archived_topic(category, hash)
                .expect("validated replay topic")
                .clone(),
            None => self
                .topics
                .iter()
                .find(|topic| topic.category == category)
                .unwrap()
                .clone(),
        };
        let target = topic.name.clone();
        *self = Self::index(vec![topic]);
        target
    }
}

#[test]
fn all_categories_have_eligible_local_choices_and_respect_exhaustion() {
    let catalog = Catalog::load().unwrap();
    for (category, minimum) in [
        (Category::Organism, 751),
        (Category::Food, 884),
        (Category::Object, 1383),
        (Category::Place, 1201),
        (Category::Concept, 1295),
        (Category::Movie, 637),
        (Category::IdiomProverb, 607),
    ] {
        let request = TopicRequest::Specific(category);
        let first = catalog.select(request, &[]).unwrap();
        assert_eq!(first.category, category);
        let banned: Vec<_> = catalog
            .topics
            .iter()
            .filter(|topic| topic.category == category)
            .map(|topic| topic.name.to_uppercase())
            .collect();
        assert!(banned.len() >= minimum, "{category:?}: {}", banned.len());
        assert!(catalog.select(request, &banned).is_none());
    }
}

#[test]
fn groups_are_broad_distinct_and_selectable_with_or_without_the_parent() {
    let catalog = Catalog::load().unwrap();
    for category in Category::ALL {
        assert!((2..=3).contains(&category.subcategories().len()));
        for &label in category.subcategories() {
            let request = TopicRequest::Specific(category);
            assert_eq!(selection(&[label]), (request, Some(label)));
            assert_eq!(
                selection(&[category.label(), label]),
                (request, Some(label))
            );
            check_group(&catalog, category, label);
        }
    }
}

fn check_group(catalog: &Catalog, category: Category, label: &str) {
    let request = TopicRequest::Specific(category);
    let names: Vec<_> = catalog
        .topics
        .iter()
        .filter(|t| t.category == category && t.subcategory() == Some(label))
        .map(|t| t.name.clone())
        .collect();
    assert!(
        names.len() >= 240,
        "{category:?} / {label}: {}",
        names.len()
    );
    let topic = catalog
        .select_group(request, Some(label), &names[..40])
        .unwrap();
    assert_eq!(topic.subcategory(), Some(label));
    assert_eq!(topic.category, category);
    assert!(!names[..40].contains(&topic.name));
    let (last, others) = names.split_last().unwrap();
    assert_eq!(
        &catalog
            .select_group(request, Some(label), others)
            .unwrap()
            .name,
        last
    );
    assert!(catalog.select_group(request, Some(label), &names).is_none());
    assert_ne!(
        catalog.select(request, &names).unwrap().subcategory(),
        Some(label)
    );
}

#[test]
fn selection_keeps_existing_category_names() {
    assert_eq!(selection(&[]), (TopicRequest::Default, None));
    assert_eq!(selection(&["잘못된분류"]), (TopicRequest::Unknown, None));
    for category in Category::ALL {
        for name in [category.label(), category.key(), category.topic_label()] {
            assert_eq!(selection(&[name]), (TopicRequest::Specific(category), None));
        }
    }
    assert_eq!(
        selection(&["사자성어", "/", "속담"]),
        (TopicRequest::Specific(Category::IdiomProverb), None)
    );
}

#[test]
fn group_names_accept_spaces_and_separators() {
    for words in [&["해외", "영화"][..], &["영화", "해외영화"]] {
        assert_eq!(
            selection(words),
            (TopicRequest::Specific(Category::Movie), Some("해외 영화"))
        );
    }
    assert_eq!(
        selection(&["사물", "도구", "문화", "여가"]),
        (
            TopicRequest::Specific(Category::Object),
            Some("도구·문화·여가")
        )
    );
    for words in [
        &["장소", "→", "자연·지역"][..],
        &["장소→자연·지역"][..],
        &["장소", ">", "자연·지역"][..],
    ] {
        assert_eq!(
            selection(words),
            (TopicRequest::Specific(Category::Place), Some("자연·지역"))
        );
    }
    assert_eq!(
        selection(&["표현", "속담"]),
        (TopicRequest::Specific(Category::IdiomProverb), Some("속담"))
    );
}

#[test]
fn printed_clues_round_trip_and_mismatched_groups_warn() {
    for category in Category::ALL {
        for &label in category.subcategories() {
            let title = format!("{} → {label}", category.topic_label());
            let compact = title.replace(' ', "");
            for input in [&title, &compact] {
                let words: Vec<_> = input.split_whitespace().collect();
                assert_eq!(
                    selection(&words),
                    (TopicRequest::Specific(category), Some(label)),
                    "{input}"
                );
            }
        }
    }
    for input in [
        "음식 동물",
        "개념 한국 영화",
        "MOVIE 식재료",
        "사물→공간·시설·건축",
    ] {
        let words: Vec<_> = input.split_whitespace().collect();
        assert_eq!(selection(&words), (TopicRequest::Unknown, None), "{input}");
    }
}

#[test]
fn requesting_both_kinds_of_expression_leaves_both_available() {
    for input in [
        "사자성어 속담",
        "속담 사자성어",
        "속담·사자성어",
        "사자성어/속담",
        "표현 사자성어 속담",
    ] {
        let words: Vec<_> = input.split_whitespace().collect();
        assert_eq!(
            selection(&words),
            (TopicRequest::Specific(Category::IdiomProverb), None),
            "{input}"
        );
    }
}

#[test]
fn the_order_of_a_parent_and_a_group_does_not_change_the_request() {
    for (parent, group) in [("영화", "속담"), ("음식", "동물"), ("MOVIE", "자연·지역")]
    {
        for input in [[parent, group], [group, parent]] {
            assert_eq!(
                selection(&input),
                (TopicRequest::Unknown, None),
                "{input:?}"
            );
        }
    }
    for category in Category::ALL {
        for &label in category.subcategories() {
            let input = [label, category.topic_label()];
            assert_eq!(
                selection(&input),
                (TopicRequest::Specific(category), Some(label))
            );
        }
    }
}

#[test]
fn movies_require_an_explicit_choice_even_when_other_categories_run_out() {
    let catalog = Catalog::load().unwrap();
    let banned: Vec<_> = catalog
        .topics
        .iter()
        .filter(|t| t.category != Category::Movie)
        .map(|t| t.name.clone())
        .collect();
    for request in [TopicRequest::Default, TopicRequest::Unknown] {
        assert!(catalog.select(request, &banned).is_none());
    }
    assert!(
        catalog
            .select(TopicRequest::Specific(Category::Movie), &banned)
            .is_some()
    );
}

#[test]
fn the_topic_header_shows_a_broad_clue_but_not_the_answer() {
    let catalog = Catalog::load().unwrap();
    let messages = crate::message_templates::Messages::sample();
    for (name, title) in [
        ("수달", "생물 → 동물"),
        ("사과", "음식 → 식재료"),
        ("간장", "음식 → 식재료"),
        ("카놀라유", "음식 → 식재료"),
        ("어묵", "음식 → 식재료"),
        ("캐비아", "음식 → 식재료"),
        ("약밥", "음식 → 요리·간식·음료"),
        ("사이다", "음식 → 요리·간식·음료"),
        ("아메바", "생물 → 식물·균류·미생물"),
        ("바이올린", "사물 → 도구·문화·여가"),
        ("파리채", "사물 → 생활·의류·잡화"),
        ("고무장갑", "사물 → 생활·의류·잡화"),
        ("재봉틀", "사물 → 기기·교통·설비"),
        ("바코드", "개념 → 사회·문화"),
        ("주말", "개념 → 사회·문화"),
        ("오늘", "개념 → 자연·과학·추상"),
        ("제주공항", "장소 → 공간·시설·건축"),
        ("서울", "장소 → 자연·지역"),
        ("해변", "장소 → 자연·지역"),
        ("해운대해수욕장", "장소 → 자연·지역"),
        ("전주한옥마을", "장소 → 자연·지역"),
        ("나이아가라폭포", "장소 → 자연·지역"),
        ("침식", "개념 → 자연·과학·추상"),
        ("워낭소리", "영화 → 한국 영화"),
        ("오비이락", "표현 → 사자성어"),
        ("까마귀 날자 배 떨어진다", "표현 → 속담"),
    ] {
        let topic = catalog.topics.iter().find(|t| t.name == name).unwrap();
        assert_eq!(messages.topic_title(topic).unwrap(), title);
    }
    for topic in &catalog.topics {
        let label = literal_key(topic.subcategory().unwrap());
        assert!(
            !answer_names(topic).any(|s| label.contains(&literal_key(s))),
            "{} / {label}",
            topic.name
        );
        if topic.subcategory() == Some("사자성어") {
            assert_eq!(topic.name.chars().count(), 4, "{}", topic.name);
        }
    }
}

#[test]
fn every_place_subcategory_mixes_generic_and_specific_places() {
    let catalog = Catalog::load().unwrap();
    for &label in Category::Place.subcategories() {
        let places = catalog
            .topics
            .iter()
            .filter(|t| t.category == Category::Place && t.subcategory() == Some(label));
        let (mut generic, mut specific) = (false, false);
        for topic in places {
            match topic.declared_place_kind().unwrap() {
                PlaceKind::Generic => generic = true,
                PlaceKind::Specific => specific = true,
            }
        }
        assert!(generic && specific, "place group leaks place_kind: {label}");
    }
}

#[test]
fn legacy_or_unrecognized_detail_never_becomes_a_public_clue() {
    let messages = crate::message_templates::Messages::sample();
    let mut topic = Topic {
        category: Category::Food,
        name: "사과".into(),
        details: serde_json::Map::new(),
    };
    assert_eq!(messages.topic_title(&topic).unwrap(), "음식");
    for value in ["사과", "동물", "식사·요리", "무관한 문구\n정답"] {
        topic.details.insert("subcategory".into(), value.into());
        assert_eq!(messages.topic_title(&topic).unwrap(), "음식");
        assert!(topic.model_details().is_empty());
    }
    topic.details.insert("subcategory".into(), "식재료".into());
    assert_eq!(messages.topic_title(&topic).unwrap(), "음식 → 식재료");
}

#[test]
fn the_model_receives_the_same_clue_as_the_players() {
    let catalog = Catalog::load().unwrap();
    let topic = catalog.topics.iter().find(|t| t.name == "사과").unwrap();
    assert_eq!(topic.model_details()["subcategory"], "식재료");
}

fn check_details(topic: &Topic) {
    let category = topic.details["category"].as_str().unwrap();
    assert_eq!(category.parse::<Category>(), Ok(topic.category));
    if let Some(scope) = topic.details.get("answer_scope") {
        assert_ne!(scope.as_str().unwrap().trim(), "", "{}", topic.name);
    }
    if let Some(values) = topic.details.get("aliases") {
        let values = values.as_array().unwrap();
        assert_ne!(values.len(), 0, "{}", topic.name);
        assert!(
            values.iter().all(serde_json::Value::is_string),
            "{}",
            topic.name
        );
    }
}

fn check_homonym(previous: &Topic, topic: &Topic) {
    assert_eq!(previous.name, topic.name);
    assert_matches!(topic.name.as_str(), "파리" | "박쥐");
    assert_ne!(
        previous.details["answer_scope"],
        topic.details["answer_scope"]
    );
}

#[test]
fn active_names_are_unique_except_for_scoped_homonyms() {
    let catalog = Catalog::load().unwrap();
    let rows = SOURCES
        .iter()
        .map(|source| read_topics(source).unwrap().count())
        .sum::<usize>();
    assert_eq!(catalog.topics.len(), rows);
    let mut names = HashMap::new();
    let mut spellings = HashSet::new();
    for topic in &catalog.topics {
        assert!(eligible(topic), "{}", topic.name);
        check_details(topic);
        let key = literal_key(&topic.name);
        assert!(
            spellings.insert((topic.category, key.clone())),
            "{}",
            topic.name
        );
        if let Some(previous) = names.insert(key, topic) {
            check_homonym(previous, topic);
        }
    }
}

#[test]
fn built_in_aliases_never_collide_with_a_target_or_another_alias() {
    let catalog = Catalog::load().unwrap();
    let mut seen: HashSet<_> = catalog
        .topics
        .iter()
        .map(|t| literal_key(&t.name))
        .collect();
    for topic in &catalog.topics {
        for alias in aliases(topic) {
            let key = literal_key(alias);
            assert_ne!(key, "", "{}", topic.name);
            assert!(seen.insert(key), "{alias}");
            assert_eq!(catalog.canonical_name(alias), Some(topic.name.as_str()));
        }
    }
}

#[test]
fn stored_synonyms_never_change_another_answer_or_cross_a_homonym() {
    let catalog = Catalog::load().unwrap();
    for topic in &catalog.topics {
        let target = literal_key(&topic.name);
        let homonym = matches!(topic.name.as_str(), "파리" | "박쥐");
        assert_eq!(Catalog::ambiguous_target(&target), homonym);
        assert_eq!(
            Catalog::accepts_alias(topic.category, &target, "관리자별칭"),
            !homonym,
            "{}",
            topic.name
        );
        assert!(answer_names(topic).all(|name| !Catalog::accepts_alias(
            topic.category,
            "다른정답",
            &literal_key(name)
        )));
    }
    assert!(Catalog::accepts_alias(Category::Food, "초밥", "스시"));
    assert!(!Catalog::accepts_alias(
        Category::Organism,
        "파리",
        "프랑스파리"
    ));
}

fn check_local_answer(catalog: &Catalog, round: &Round, name: &str) {
    for suffix in ["", "인가요?"] {
        let command = format!("/20q 정답 {name}{suffix}");
        let Some(Command::Ask(guess @ Question::Guess(_))) = Command::raw("/20q", &command) else {
            panic!("not a guess: {command}");
        };
        let (body, decision) = round
            .classify(guess, |word| catalog.canonical_name(word).is_some())
            .unwrap();
        assert!(matches!(decision, Next::Exact), "{command}");
        assert!(!crate::guard::blocks(body), "{command}");
    }
}

fn new_round(topic: &Topic) -> Round {
    Round {
        topic: topic.clone(),
        created_at: 0,
        expires_at: 1,
        questions: Vec::new(),
        hints: Vec::new(),
        wrong: WrongGuesses::default(),
        players: BTreeMap::new(),
        ballot: None,
        guess_wait: 0,
    }
}

#[test]
fn aliases_of_homonyms_only_settle_their_own_sense() {
    let catalog = Catalog::load().unwrap();
    for (name, alias, owner) in [
        ("파리", "집파리", Category::Organism),
        ("파리", "프랑스 파리", Category::Place),
        ("박쥐", "박찬욱의 박쥐", Category::Movie),
    ] {
        let senses: Vec<_> = catalog.topics.iter().filter(|t| t.name == name).collect();
        assert_eq!(senses.len(), 2);
        for topic in senses {
            let round = new_round(topic);
            let (_, decision) = round
                .classify(Question::Guess(alias), |word| {
                    catalog.canonical_name(word).is_some()
                })
                .unwrap();
            assert_eq!(
                matches!(decision, Next::Exact),
                topic.category == owner,
                "{alias}"
            );
        }
    }
}

#[test]
fn every_name_and_alias_can_be_submitted_as_a_local_answer() {
    let catalog = Catalog::load().unwrap();
    for topic in &catalog.topics {
        let round = new_round(topic);
        for name in answer_names(topic) {
            check_local_answer(&catalog, &round, name);
        }
    }
}

#[test]
fn equivalent_answers_have_one_draw_and_one_recent_history_slot() {
    let catalog = Catalog::load().unwrap();
    for (category, target, alias) in [
        (Category::Food, "초밥", "스 시"),
        (Category::Organism, "두루미", "학"),
        (Category::Object, "공책", "노트"),
        (Category::Object, "텔레비전", "Ｔｖ"),
        (Category::Place, "캠핑장", "야영장"),
        (Category::Place, "공항 활주로", "활주로"),
        (Category::Concept, "신뢰", "믿음"),
        (Category::Concept, "분리배출", "분리수거"),
        (Category::Movie, "월-E", "월이"),
        (Category::IdiomProverb, "시작이 반이다", "시작이 반"),
    ] {
        let request = TopicRequest::Specific(category);
        let mut banned: Vec<_> = catalog
            .topics
            .iter()
            .filter(|t| t.category == category && t.name != target)
            .map(|t| t.name.clone())
            .collect();
        assert_eq!(catalog.select(request, &banned).unwrap().name, target);
        banned.push(alias.to_owned());
        assert!(catalog.select(request, &banned).is_none(), "{alias}");
    }
}

#[test]
fn distinct_answers_are_never_folded_into_each_other() {
    let catalog = Catalog::load().unwrap();
    for (category, pair) in [
        (Category::Food, ["물냉면", "비빔냉면"]),
        (Category::Object, ["손목시계", "알람시계"]),
        (Category::Organism, ["너구리", "라쿤"]),
        (Category::Organism, ["수달", "해달"]),
        (Category::Place, ["영화관", "공연장"]),
        (Category::IdiomProverb, ["꿩 먹고 알 먹기", "일석이조"]),
        (Category::Food, ["김밥", "충무김밥"]),
        (Category::Object, ["점자책", "점자블록"]),
        (Category::Place, ["공항 활주로", "공항 유도로"]),
        (Category::Concept, ["그림자놀이", "그림자극"]),
        (Category::Concept, ["교집합", "합집합"]),
    ] {
        for name in pair {
            assert_eq!(catalog.canonical_name(name), Some(name));
            assert!(
                catalog
                    .topics
                    .iter()
                    .any(|t| t.category == category && t.name == name)
            );
        }
    }
}

#[test]
fn retired_topics_are_replayable_by_original_category_and_spelling_only() {
    let catalog = Catalog::load().unwrap();
    for old in read_topics(RETIRED).unwrap() {
        let hash = crate::scope::digest(old.name.as_bytes());
        let replay = Catalog::archived_topic(old.category, &hash).unwrap();
        assert_eq!(replay.name, old.name);
        assert_eq!(replay.details, old.details);
        assert!(!eligible(&old), "{}", old.name);
        assert!(
            !catalog
                .topics
                .iter()
                .any(|t| t.category == old.category && t.name == old.name)
        );
    }
    let mut pinned = catalog;
    let hash = crate::scope::digest("스시".as_bytes());
    assert_eq!(pinned.pin_replay_topic(Category::Food, Some(&hash)), "스시");
    assert_eq!(
        pinned
            .select(TopicRequest::Specific(Category::Food), &[])
            .unwrap()
            .name,
        "스시"
    );
}

#[test]
fn every_catalog_place_has_a_kind_and_legacy_topics_retain_their_scope() {
    for (category, entries) in archive().by_hash {
        for mut topic in entries.into_values() {
            let kind = topic.declared_place_kind();
            assert_eq!(
                kind.is_some(),
                category == Category::Place,
                "{}",
                topic.name
            );
            topic.details.remove("place_kind");
            if topic.details.contains_key("answer_scope") {
                assert_eq!(topic.place_kind(), None, "{}", topic.name);
                topic.details.remove("answer_scope");
            }
            assert_eq!(topic.place_kind(), kind, "{}", topic.name);
        }
    }
}

#[test]
fn rejects_ambiguous_and_overly_broad_topics() {
    for (category, name) in [
        (Category::Object, "배"),
        (Category::Concept, "밤"),
        (Category::Food, "견 과 류?"),
        (Category::Food, "스 시"),
        (Category::Organism, "깻잎"),
        (Category::Object, "ＴＶ"),
        (Category::Object, "바코드"),
        (Category::IdiomProverb, "사시사철"),
        (Category::Movie, "해리 포터"),
    ] {
        assert!(!eligible(&Topic {
            name: name.into(),
            category,
            details: serde_json::Map::new()
        }));
    }
}
