use super::*;
use crate::store::{ExportError, ReplayExport};
use std::assert_matches;
use std::os::unix::fs::PermissionsExt;

pub(super) fn check(snapshot: &Path, export: Option<&Path>) {
    let Some(output) = export else {
        let db = Connection::open_with_flags(snapshot, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        assert!(
            !db.prepare("SELECT 1 FROM game_replay_transcripts")
                .unwrap()
                .exists([])
                .unwrap()
        );
        return;
    };
    assert_eq!(
        ReplayExport::Transcripts.write(snapshot, output).unwrap(),
        (1, 0)
    );
    let totals = output.with_extension("totals");
    assert_eq!(
        ReplayExport::Totals.write(snapshot, &totals).unwrap(),
        (1, 0)
    );
    let game = std::fs::read_to_string(totals).unwrap();
    assert!(Game::parse(game.trim()).unwrap().transcript_v1.is_none());
    assert!(!game.contains("question\""));
}

fn observatory() -> Game {
    let observed: Vec<(String, String)> =
        jsonv::from_str(include_str!("../../../../tests/fixtures/observatory.json")).unwrap();
    let steps: Vec<_> = observed
        .into_iter()
        .enumerate()
        .map(|(index, (text, observed))| {
            let selected = match observed.as_str() {
                "예" => "yes",
                "아마도 예" => "usually_yes",
                "아니오" => "no",
                _ => unreachable!(),
            };
            let review = index == 17;
            let primary = property(if review { "yes" } else { selected }, 0.81);
            let answer_min = if review { 0.9 } else { 0.8 };
            let scope_min = if index < 10 { 0.75 } else { 0.8 };
            json!({
                "actor":index % 2, "question":text, "answer":observed, "chain":false,
                "trace":{"model":decisions::MODEL, "scope_min":scope_min,"answer_min":answer_min,
                "answers":primary["answers"], "review_model":review.then_some("gemini-helium")}
            })
        })
        .collect();
    let game = json!({
        "category":"place", "topic_sha256":crate::scope::digest("천문대".as_bytes()),
        "result":"CORRECT", "hints":0,
        "players":[{"questions":10,"wrong":0,"won":false},{"questions":10,"wrong":0,"won":true}],
        "transcript_v1":{"questions":steps,"hint_after":null}
    });
    Game::parse(&game.to_string()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn observatory_history_survives_capture_and_replay_without_identifiers() {
    let game = observatory();
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    let output = dir.path().join("replay.jsonl");
    let calls = timeout(Duration::from_secs(60), play(&game, None, Some(&output)))
        .await
        .unwrap();
    calls.check(&game, false);
    assert_eq!(calls.reviews, 1);
    let file = std::fs::read_to_string(&output).unwrap();
    assert_eq!(
        std::fs::metadata(output).unwrap().permissions().mode() & 0o777,
        0o600
    );
    for key in [
        "player-",
        "guest-",
        "step-",
        "roomthread:",
        "completion:",
        "userId",
        "thought",
        "천문대",
    ] {
        assert!(!file.contains(key));
    }
    let restored = Game::parse(file.trim()).unwrap();
    assert!(
        serde_json::to_value(&game)
            .unwrap()
            .eq(&serde_json::to_value(&restored).unwrap())
    );
    run_game(0, &restored, None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hint_and_surrender_retain_the_actual_topic_and_review_positions() {
    let mut game = observatory();
    game.result = ResultKind::Surrender;
    game.players[1].won = false;
    game.players[0].wrong = 1;
    game.hints = 1;
    let script = game.transcript_v1.as_mut().unwrap();
    script.hint_after = Some(4);
    script.hint_stage = Some(crate::game::round::HintStage::Unnarrowed);
    script.hint_scales = Some(vec![crate::game::Scale::Yes, crate::game::Scale::No]);
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    let output = dir.path().join("replay.jsonl");
    let calls = timeout(Duration::from_secs(60), play(&game, None, Some(&output)))
        .await
        .unwrap();
    calls.check(&game, false);
    let file = std::fs::read_to_string(output).unwrap();
    assert!(!file.contains("띠리링") && !file.contains("연습용 오답"));
    assert!(file.contains("\"hint_stage\":\"unnarrowed\""));
    assert!(file.contains("\"hint_scales\":[\"예\",\"아니오\"]"));
    let restored = Game::parse(file.trim()).unwrap();
    assert!(
        serde_json::to_value(&game)
            .unwrap()
            .eq(&serde_json::to_value(&restored).unwrap())
    );
    run_game(0, &restored, None).await;
}

#[test]
fn legacy_transcript_with_hint_but_without_hint_metadata_still_parses() {
    let mut game = observatory();
    game.hints = 1;
    game.transcript_v1.as_mut().unwrap().hint_after = Some(4);
    let raw = serde_json::to_string(&game).unwrap();
    assert!(!raw.contains("hint_stage") && !raw.contains("hint_scales"));
    let parsed = Game::parse(&raw).unwrap();
    let script = parsed.transcript_v1.unwrap();
    assert_eq!(script.hint_after, Some(4));
    assert_eq!(script.hint_stage, None);
    assert_eq!(script.hint_scales, None);
}

#[test]
fn invalid_hint_metadata_combinations_are_rejected() {
    let mut with_hint = observatory();
    with_hint.hints = 1;
    with_hint.transcript_v1.as_mut().unwrap().hint_after = Some(4);
    let base_hint = serde_json::to_value(&with_hint).unwrap();
    let base_none = serde_json::to_value(observatory()).unwrap();
    for (template, stage, scales) in [
        (&base_none, Some(json!("unnarrowed")), Some(json!(["예"]))),
        (&base_hint, Some(json!("unnarrowed")), None),
        (&base_hint, None, Some(json!(["예"]))),
        (&base_hint, Some(json!("unnarrowed")), Some(json!([]))),
        (
            &base_hint,
            Some(json!("unnarrowed")),
            Some(json!(["예", "아니오", "예"])),
        ),
        (
            &base_hint,
            Some(json!("narrowed")),
            Some(json!(["예", "아니오"])),
        ),
        (
            &base_hint,
            Some(json!("exhausted")),
            Some(json!(["예", "아니오"])),
        ),
    ] {
        let mut bad = template.clone();
        let object = bad["transcript_v1"].as_object_mut().unwrap();
        if let Some(value) = stage {
            object.insert("hint_stage".into(), value);
        }
        if let Some(value) = scales {
            object.insert("hint_scales".into(), value);
        }
        assert!(Game::parse(&bad.to_string()).is_err());
    }
}

#[test]
fn invalid_evidence_and_unplayable_steps_are_rejected_without_running_the_bot() {
    let sample = serde_json::to_value(observatory()).unwrap();
    for (path, wrong) in [
        ("/questions/0/actor", json!(3)),
        ("/questions/0/question", json!("정답 고양이")),
        ("/questions/0/question", json!("아시아에 있는 장소임?")),
        ("/questions/0/answer", json!("아니오")),
        ("/questions/0/trace/answers/answer/confidence", json!(0.1)),
        ("/questions/0/trace/model", json!("unexpected")),
        ("/questions/1/trace/scope_min", json!(0)),
        ("/questions/2/trace/answer_min", json!(1.1)),
        ("/questions/17/trace/answer_min", json!(0.8)),
        ("/questions/17/trace/review_model", Value::Null),
        ("/questions/17/trace/review_model", json!("invalid name")),
        ("/hint_after", json!(50)),
    ] {
        let mut bad = sample.clone();
        *bad["transcript_v1"].pointer_mut(path).unwrap() = wrong;
        assert!(Game::parse(&bad.to_string()).is_err(), "accepted {path}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn previously_free_answers_replay_from_the_archive_for_totals_and_captures() {
    let mut row = json!({
        "category":"place", "topic_sha256":crate::scope::digest("천문대".as_bytes()),
        "generated_topic_v1":{"name":"천문대"}, "result":"CORRECT", "hints":0,
        "players":[{"questions":0,"wrong":0,"won":true}]
    });
    let totals = Game::replay_export(&row.to_string()).await;
    assert!(totals.generated_topic_v1.is_none());
    row["generated_topic_v1"]["place_kind"] = json!("generic");
    assert!(Game::parse(&row.to_string()).is_err());
    row["transcript_v1"] = json!({"questions":[],"hint_after":null});
    let win = Game::replay_export(&row.to_string()).await;
    assert!(win.generated_topic_v1.is_none());
    row["result"] = json!("SURRENDER");
    row["players"][0]["won"] = json!(false);
    row["topic_sha256"] = json!(crate::scope::digest("계단".as_bytes()));
    row["generated_topic_v1"]["name"] = json!("계단");
    let surrender = Game::replay_export(&row.to_string()).await;
    assert!(surrender.generated_topic_v1.is_none());
}

#[test]
fn generated_replay_identity_cannot_override_catalog_or_inject_model_context() {
    let mut game = serde_json::to_value(observatory()).unwrap();
    for bad in [
        json!({"name":"계단","place_kind":"generic"}),
        json!({"name":"천문대"}),
        json!({"name":"천문대","place_kind":"specific"}),
        json!({"name":"천문대","place_kind":"generic","aliases":["가짜 정답"]}),
        json!({"name":"천문대","place_kind":"generic","details":{}}),
    ] {
        game["generated_topic_v1"] = bad;
        assert!(Game::parse(&game.to_string()).is_err());
    }
    game["topic_sha256"] = json!(crate::scope::digest("여행자 쉼터".as_bytes()));
    for bad in [
        json!({"name":"다른 이름","place_kind":"generic"}),
        json!({"name":"여행자 쉼터"}),
        json!({"name":"여행자 쉼터","place_kind":{"generic":null}}),
        json!({"name":"여행자 쉼터","place_kind":"generic","aliases":["가짜 정답"]}),
        json!({"name":"여행자 쉼터","place_kind":"generic","summary":"내부 설명"}),
    ] {
        game["generated_topic_v1"] = bad;
        assert!(Game::parse(&game.to_string()).is_err());
    }
    game["generated_topic_v1"] = json!({"name":"여행자 쉼터","place_kind":"specific"});
    assert!(Game::parse(&game.to_string()).is_ok());
    game["category"] = json!("object");
    assert!(Game::parse(&game.to_string()).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_maximum_length_generated_winner_can_replay_after_a_wrong_guess() {
    let name = "가".repeat(250);
    let row = json!({
        "category":"organism", "topic_sha256":crate::scope::digest(name.as_bytes()),
        "generated_topic_v1":{"name":name}, "result":"CORRECT", "hints":0,
        "players":[{"questions":0,"wrong":1,"won":true}]
    });
    Game::replay_export(&row.to_string()).await;
}

#[test]
fn no_replay_is_created_for_an_invalid_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("out");
    assert_matches!(
        ReplayExport::Transcripts.write(&dir.path().join("missing"), &output),
        Err(ExportError::Snapshot(_)),
    );
    assert!(!output.exists());
}
