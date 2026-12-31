use super::*;

#[test]
fn user_values_are_never_interpreted_as_placeholders() {
    let output = Messages::sample()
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
    let text = Messages::sample().round(&round).surrender().unwrap();
    assert!(text.contains("힌트 #1: 첫째\n  힌트 #2: 둘째"));
}
