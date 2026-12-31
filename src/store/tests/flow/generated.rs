use super::topics::{external_bot, metrics, respond, start};
use super::*;
use crate::category::Category;
use crate::store::ReplayExport;
use crate::store::api::{Registration, Write};
use crate::store::replay::{Game, ResultKind};

fn response(name: &str, category: &str, aliases: &[&str]) -> String {
    let topic = json!({"name": name, "category": category, "details": {
        "summary":"모델이 만든 설명", "attributes":["모델이 만든 속성"], "aliases":aliases,
        "place_kind":(category == "place").then_some("generic")
    }});
    json!({"status":"completed", "output":[{"type":"message","content":[
        {"type":"output_text","text":topic.to_string()}
    ]}], "usage":{"input_tokens":4,"output_tokens":8}})
    .to_string()
}

async fn draw(store: &Arc<Store>, id: &str, name: &str, category: &str, aliases: &[&str]) -> Value {
    let (game, listener) = external_bot(store, "openai").await;
    start(store, id, &format!("/20q 시작 {category}")).await;
    let body = response(name, category, aliases);
    let (headers, request) = respond(&game, &listener, &body).await;
    assert!(headers.starts_with("post /v1/responses "));
    assert_eq!(game.inbox_once(budget()).await.unwrap(), Progress::Idle);
    let stats = metrics(&game);
    assert!(stats.contains("twentyq_openai_requests_total 1\n"));
    assert!(stats.contains("twentyq_openai_output_tokens_total 8\n"));
    assert!(stats.contains("twentyq_gemini_requests_total 0\n"));
    request
}

#[tokio::test]
async fn conflicting_generated_answers_cannot_start_or_settle_a_round() {
    for (name, category, guess, aliases) in [
        ("달걀볶음밥", "food", "볶음밥", &["볶음밥"][..]),
        ("수달", "organism", "해달", &["해달"][..]),
        ("열대", "concept", "열대야", &[][..]),
        ("나고", "place", "나고야", &[][..]),
        ("\u{3000}초성퀴즈", "organism", "초성퀴즈", &[][..]),
    ] {
        let (_dir, store) = setup().await;
        draw(&store, "draw", name, category, aliases).await;
        assert!(
            store
                .round(SCOPE.into(), "user".into())
                .await
                .unwrap()
                .is_none()
        );
        let (game, _) = bot(&store, &[]).await;
        local(&store, &game, "try", &format!("/스자 정답 {guess}"), "user").await;
        let completed = store
            .db
            .read(|db| -> Result<i64, Error> {
                Ok(db.query_one("SELECT count(*) FROM game_sessions", [], |row| row.get(0))?)
            })
            .await
            .unwrap();
        assert_eq!(completed, 0);
    }
}

#[tokio::test]
async fn a_registered_winning_alias_cannot_return_as_a_free_answer_after_reopen() {
    let (dir, store) = setup().await;
    let registration =
        Registration::new("고양이".into(), vec!["야옹이".into(), "냥이".into()]).unwrap();
    store.update(Write::Upsert(registration)).await.unwrap();
    let (mut game, listener) = bot(&store, &[]).await;
    let hash = crate::scope::digest("고양이".as_bytes());
    game.pin_replay_topic(Category::Organism, Some(&hash), None, vec![]);
    local(&store, &game, "first", "/스자 시작 생물", "user").await;
    tokio::select! {
        () = local(&store, &game, "win", "/스자 정답 야 옹 이", "user") => (),
        _ = listener.accept() => panic!("registered synonym sent to the judge"),
    }
    assert!(reply(&store, "win", "reply").await.contains("정답입니다"));
    store.close().await.unwrap();
    let store = Arc::new(
        Store::open(&dir.path().join("state/game.db"))
            .await
            .unwrap(),
    );
    let request = draw(&store, "draw", "야 옹 이", "organism", &[]).await;
    let input: Value = serde_json::from_str(request["input"].as_str().unwrap()).unwrap();
    let recent = input["banned_topics"].as_array().unwrap();
    assert!(!recent.is_empty() && recent.iter().all(|name| name == "고양이"));
    assert!(
        store
            .round(SCOPE.into(), "user".into())
            .await
            .unwrap()
            .is_none()
    );
}

async fn finish_free(store: &Arc<Store>, name: &str) {
    draw(store, "first", name, "organism", &[]).await;
    let (game, listener) = bot(store, &[]).await;
    let command = format!("/스자 정답 {name}");
    tokio::select! {
        () = local(store, &game, "win", &command, "user") => (),
        _ = listener.accept() => panic!("exact answer sent to the judge"),
    }
    assert!(reply(store, "win", "reply").await.contains("정답입니다"));
}

async fn register(store: &Store, owner: &str, alias: &str) {
    let registration = Registration::new(owner.into(), vec![alias.into()]).unwrap();
    store.update(Write::Upsert(registration)).await.unwrap();
}

async fn active(store: &Store) -> Option<String> {
    store
        .round(SCOPE.into(), "user".into())
        .await
        .unwrap()
        .map(|round| round.topic.name)
}

#[tokio::test]
async fn recent_free_answers_exclude_both_directions_of_one_ending_after_reopen() {
    for (previous, candidate, permitted) in [
        ("마야", "마", false),
        ("마", "마야", false),
        ("야옹이", "야 옹 이！？", false),
        ("야옹이!", "야옹이", false),
        ("마", "마야인가요", true),
    ] {
        let (dir, store) = setup().await;
        finish_free(&store, previous).await;
        store.close().await.unwrap();
        let store = Arc::new(
            Store::open(&dir.path().join("state/game.db"))
                .await
                .unwrap(),
        );
        draw(&store, "next", candidate, "organism", &[]).await;
        assert_eq!(
            active(&store).await.as_deref(),
            permitted.then_some(candidate)
        );
    }
}

#[tokio::test]
async fn active_aliases_protect_shorter_and_longer_answers_without_leaving_the_store() {
    for (owner, alias, candidate, permitted) in [
        ("마야 문명", "마야", "마", false),
        ("마야 문명", "마", "마야", false),
        ("고양이", "야옹이", "야옹이!", false),
        ("고양이", "야옹이！?", "야 옹 이", false),
        ("고양이", "야옹이", "야옹이인가요？！", false),
        ("고양이", "야옹이집", "야옹이", true),
        ("고양이", "야옹이", "야옹이야인가요", true),
        ("파리", "야옹이", "야옹이!", true),
    ] {
        let (dir, store) = setup().await;
        register(&store, owner, alias).await;
        store.close().await.unwrap();
        let store = Arc::new(
            Store::open(&dir.path().join("state/game.db"))
                .await
                .unwrap(),
        );
        let request = draw(&store, "next", candidate, "organism", &[]).await;
        let input: Value = jsonv::from_str(request["input"].as_str().unwrap()).unwrap();
        assert_eq!(input["banned_topics"], json!([]));
        assert_eq!(
            active(&store).await.as_deref(),
            permitted.then_some(candidate)
        );
    }
}

#[tokio::test]
async fn aliases_registered_between_rounds_exclude_catalog_and_free_owners_after_reopen() {
    for owner in ["고양이", "노을빛바다새"] {
        let (dir, store) = setup().await;
        finish_free(&store, "야옹이").await;
        register(&store, owner, "야 옹 이").await;
        store.close().await.unwrap();
        let store = Arc::new(
            Store::open(&dir.path().join("state/game.db"))
                .await
                .unwrap(),
        );
        let request = draw(&store, "next", owner, "organism", &[]).await;
        let input: Value = jsonv::from_str(request["input"].as_str().unwrap()).unwrap();
        let recent = input["banned_topics"].as_array().unwrap();
        assert!(!recent.is_empty() && recent.iter().all(|name| name == "야옹이"));
        assert_eq!(active(&store).await, None);
        store
            .update(Write::Delete("야 옹 이".into()))
            .await
            .unwrap();
        draw(&store, "after-delete", owner, "organism", &[]).await;
        assert_eq!(active(&store).await.as_deref(), Some(owner));
    }
}

#[tokio::test]
async fn a_late_alias_also_excludes_the_only_local_subcategory_candidate() {
    let (_dir, store) = setup().await;
    finish_free(&store, "야옹이").await;
    register(&store, "고양이", "야옹이").await;
    let (mut game, _) = bot(&store, &[]).await;
    let hash = crate::scope::digest("고양이".as_bytes());
    game.pin_replay_topic(Category::Organism, Some(&hash), None, vec![]);
    let command = "/스자 시작 생물 동물";
    local(&store, &game, "excluded", command, "user").await;
    assert_eq!(active(&store).await, None);
    store.update(Write::Delete("야옹이".into())).await.unwrap();
    local(&store, &game, "available", command, "user").await;
    assert_eq!(active(&store).await.as_deref(), Some("고양이"));
}

#[tokio::test]
async fn aliases_registered_during_the_paid_request_are_checked_at_selection() {
    let (_dir, store) = setup().await;
    finish_free(&store, "야옹이").await;
    let (game, listener) = external_bot(&store, "openai").await;
    start(&store, "next", "/20q 시작 생물").await;
    let mut work = std::pin::pin!(game.inbox_once(budget()));
    let mut socket = tokio::select! {
        result = &mut work => panic!("start settled before registration: {result:?}"),
        stream = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            crate::test_http::read_request(&mut socket).await;
            socket
        } => stream,
    };
    register(&store, "고양이", "야옹이").await;
    let body = response("고양이", "organism", &[]);
    crate::test_http::write_response(&mut socket, 200, "application/json", &body).await;
    assert_eq!(work.await.unwrap(), Progress::Completed);
    assert_eq!(active(&store).await, None);
    assert!(metrics(&game).contains("twentyq_openai_requests_total 1\n"));
}

#[tokio::test]
async fn a_generated_catalog_answer_keeps_exact_aliases_and_hash_only_receipts_after_reopen() {
    let (dir, store) = setup().await;
    draw(&store, "draw", "초밥", "food", &[]).await;
    store.close().await.unwrap();
    let db = dir.path().join("state/game.db");
    let store = Arc::new(Store::open(&db).await.unwrap());
    let restored = store
        .round(SCOPE.into(), "user".into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(restored.topic.details["aliases"], json!(["스시"]));
    assert!(!restored.topic.details.contains_key("summary"));
    let (game, listener, _) = review_bot_with_capture(&store, true).await;
    tokio::select! {
        () = local(&store, &game, "win", "/스자 정답 스 시", "user") => (),
        _ = listener.accept() => panic!("catalog alias sent to the judge"),
    }
    assert!(reply(&store, "win", "reply").await.contains("정답입니다"));
    store.close().await.unwrap();
    for (kind, file) in [
        (ReplayExport::Totals, "totals"),
        (ReplayExport::Transcripts, "captured"),
    ] {
        let output = dir.path().join(file);
        assert_eq!(kind.write(&db, &output).unwrap(), (1, 0));
        let row: Value = jsonv::from_str(&std::fs::read_to_string(output).unwrap()).unwrap();
        assert_eq!(row["topic_sha256"], crate::scope::digest("초밥".as_bytes()));
        assert!(row.get("generated_topic_v1").is_none());
        assert_eq!(
            row["players"],
            json!([{"questions":0,"wrong":0,"won":true}])
        );
    }
}

pub(super) async fn draw_place(store: &Arc<Store>) {
    draw(store, "draw", "여행자 쉼터", "place", &["쉼터 별칭"]).await;
    let round = store
        .round(SCOPE.into(), "user".into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(round.topic.name, "여행자 쉼터");
    assert_eq!(round.topic.details["place_kind"], "generic");
    assert!(crate::topics::aliases(&round.topic).next().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generated_wins_and_surrenders_replay_through_the_runtime_without_model_details() {
    for (finish, won) in [("/스자 정답 여행자 쉼터", true), ("/스자 포기", false)] {
        let (dir, store) = setup().await;
        draw_place(&store).await;
        let (game, listener, _) = review_bot_with_capture(&store, true).await;
        admit(&store, "ask", "/스자 여행 중 쉴 수 있어?", "user").await;
        let input = evaluate(&game, listener, &property("yes", 0.98)).await;
        assert_eq!(input["place_kind"], "generic");
        assert_eq!(input["details"]["summary"], "모델이 만든 설명");
        local(&store, &game, "finish", finish, "user").await;
        store.close().await.unwrap();
        for (kind, file) in [
            (ReplayExport::Totals, "totals"),
            (ReplayExport::Transcripts, "captured"),
        ] {
            let captured = matches!(kind, ReplayExport::Transcripts);
            let output = dir.path().join(file);
            assert_eq!(
                kind.write(&dir.path().join("state/game.db"), &output)
                    .unwrap(),
                (1, 0)
            );
            let raw = std::fs::read_to_string(output).unwrap();
            assert!(!raw.contains("모델이 만든") && !raw.contains("쉼터 별칭"));
            let restored = Game::replay_export(raw.trim()).await;
            assert_eq!(restored.result == ResultKind::Correct, won);
            assert_eq!(restored.transcript_v1.is_some(), captured);
            let expected = if captured {
                json!({"name":"여행자 쉼터", "place_kind":"generic"})
            } else if won {
                json!({"name":"여행자 쉼터"})
            } else {
                Value::Null
            };
            assert_eq!(json!(restored.generated_topic_v1), expected);
        }
    }
}
