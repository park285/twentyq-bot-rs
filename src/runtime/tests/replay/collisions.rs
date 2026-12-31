use super::*;
use crate::scope::digest;

fn generated(category: Category, name: &str, hints: u8) -> Value {
    json!({
        "category":category, "topic_sha256":digest(name.as_bytes()),
        "generated_topic_v1":{"name":name}, "result":"CORRECT", "hints":hints,
        "players":[{"questions":0,"wrong":1,"won":true}]
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn synthetic_turns_avoid_literal_wins_and_compacted_hint_leaks() {
    let names = ["연습용 오답 0-0", "연습용오답０-０", "가·요"];
    for (n, name) in names.into_iter().enumerate() {
        let game = Game::parse(&generated(Category::Place, name, 1).to_string()).unwrap();
        let calls = run_game(n, &game, None).await;
        assert_eq!((calls.rejects, calls.accepts, calls.reviews), (1, 1, 2));
    }
}

fn labels(category: Category, name: &str, length: usize, distractor: &str) -> String {
    let questions = json!({
        "category":category, "target":name,
        "questions":[
            [format!("이 게임의 분류가 {}인가요?", category.label()), "예"],
            [format!("이름이 한글 {length}글자인가요?"), "예"],
            [format!("이름이 한글 {}글자인가요?", length + 1), "아니오"]
        ]
    });
    let wrong = json!({"category":category,"target":name,"guess":distractor,"expected":"REJECT"});
    let right = json!({
        "category":category, "target":name, "guess":format!("「{name}」"), "expected":"ACCEPT"
    });
    format!("{questions}\n{wrong}\n{right}\n")
}

#[test]
fn labeled_lengths_count_only_precomposed_hangul_syllables() {
    for (name, length) in [
        ("토이 스토리 5", 5),
        ("가·요", 2),
        ("TV 힣 2", 1),
        ("A-7", 0),
        ("\u{1100}\u{1161}", 0),
    ] {
        let category = Category::Movie;
        let games = [Game::parse(&generated(category, name, 0).to_string()).unwrap()];
        let valid = labels(category, name, length, "비행기");
        assert!(checks::load(&games, &valid).is_some());
        let invalid = labels(category, name, length + 1, "비행기");
        assert!(checks::load(&games, &invalid).is_none());
    }
}

#[test]
fn labeled_distractors_must_reach_model_verification() {
    for (category, collision, sibling, wrong, other) in [
        (Category::Place, "비 행 기", "비행장", "비행기", "독수리"),
        (Category::Object, "독 수 리", "독수리상", "독수리", "비행기"),
    ] {
        let games = [Game::parse(&generated(category, collision, 0).to_string()).unwrap()];
        assert!(checks::load(&games, &labels(category, collision, 3, wrong)).is_none());
        let games = [Game::parse(&generated(category, sibling, 0).to_string()).unwrap()];
        let length = sibling.chars().count();
        assert!(checks::load(&games, &labels(category, sibling, length, other)).is_none());
        assert!(checks::load(&games, &labels(category, sibling, length, wrong)).is_some());
    }
}

#[test]
fn archived_aliases_are_local_guesses_during_preflight() {
    let hash = digest("초밥".as_bytes());
    let topic = crate::topics::Catalog::replay_topic(Category::Food, &hash, None);
    let round = crate::game::round::Round::for_topic(topic);
    assert!(!driver::requires_verification(&round, "스 시"));
    assert!(driver::requires_verification(&round, "비행기"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn labeled_wins_review_only_names_that_fit_inside_quotes() {
    let mut games = Vec::new();
    let mut lines = String::new();
    for length in 248..=250 {
        let name = "가".repeat(length);
        let row = generated(Category::Place, &name, 0);
        games.push(Game::parse(&row.to_string()).unwrap());
        lines.push_str(&labels(Category::Place, &name, length, "비행기"));
    }
    let scripts = checks::load(&games, &lines).unwrap();
    let mut calls = Calls::default();
    for (n, trial) in scripts.iter().enumerate() {
        calls.add(run_game(n, &trial.game, Some(&trial.checks)).await);
    }
    report_checks(&scripts, &calls);
    assert_eq!(
        (
            calls.properties,
            calls.rejects,
            calls.accepts,
            calls.reviews
        ),
        (9, 3, 1, 13)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn labeled_places_use_captured_scope_and_count_only_hangul_syllables() {
    let name = "여행자 쉼터";
    let mut row = generated(Category::Place, name, 0);
    row["generated_topic_v1"]["place_kind"] = json!("generic");
    row["transcript_v1"] = json!({"questions":[],"hint_after":null});
    let games = [Game::parse(&row.to_string()).unwrap()];
    let lines = labels(Category::Place, name, 5, "비행기");
    let mismatched = lines.replacen('{', r#"{"details":{"place_kind":"specific"},"#, 1);
    assert!(checks::load(&games, &mismatched).is_none());
    assert!(checks::load(&games, &labels(Category::Place, name, 6, "비행기")).is_none());
    let scripts = checks::load(&games, &lines).unwrap();
    let trial = &scripts[0];
    let calls = run_game(0, &trial.game, Some(&trial.checks)).await;
    assert_eq!((calls.accepts, calls.reviews), (1, 5));
}
