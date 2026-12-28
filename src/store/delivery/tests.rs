mod expiry;

use super::*;
use crate::scope::Scope;
use crate::store::tests::setup;
use crate::turn::{Input, Lane, Reply, Turn};
use iris_client::{self as sdk, HttpError, ReplyAcceptedResponse, ReplyPayload};
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use tempfile::TempDir;

const NOW: i64 = 1_800_000_000_000;
const BASE: &str = "twentyq:v1:msg:reply:0";

fn policy() -> DeliveryPolicy {
    DeliveryPolicy {
        timeout: Duration::from_secs(45),
        lease: Duration::from_secs(60),
        finish_timeout: Duration::from_secs(5),
        horizon: REPLY_AUTOMATIC_REPLAY_HORIZON,
        max_attempts: 8u32.try_into().unwrap(),
        retry_base: Duration::from_secs(30),
        retry_max: Duration::from_mins(15),
    }
}

async fn setup_reply(replies: Vec<Reply>) -> (TempDir, Publisher) {
    let (temp, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let turn = Turn {
        scope: Scope::from_pending("roomthread:v2:4:room:100", "room", Some("100")).unwrap(),
        message_id: "msg".into(),
        user_id: "user".into(),
        sender: None,
        input: Input::Message(String::new()),
        lane: Lane::Direct,
    };
    let records = outbox::prepare(&turn, &replies).unwrap();
    store
        .write(Priority::High, move |tx, _| {
            outbox::stage(tx, &turn, &records, NOW)
        })
        .await
        .unwrap();
    (temp, Publisher::new(store, policy()).unwrap())
}

async fn claim_ready(publisher: &Publisher) -> Attempt {
    let Some(Selected::Ready(attempt)) = publisher.claim(sweep(1)).await.unwrap() else {
        panic!()
    };
    *attempt
}

async fn assert_nothing_due(publisher: &Publisher) {
    assert!(publisher.claim(sweep(1)).await.unwrap().is_none());
}

fn advance(publisher: &Publisher, millis: i64) {
    publisher
        .store
        .clock
        .millis
        .fetch_add(millis, Ordering::Relaxed);
}

fn help() -> Reply {
    Reply::Help {
        image: b"sample",
        text: "도움말입니다.".into(),
    }
}

fn response(room: &str, kind: &str) -> ReplyAcceptedResponse {
    let mut ack = ReplyAcceptedResponse::default();
    ack.room = room.into();
    ack.kind = kind.into();
    ack.success = true;
    ack.request_id = "accepted-id".into();
    ack.delivery = "queued".into();
    ack
}

fn receipt(kind: &str) -> ReplyReceipt {
    ReplyReceipt::from_response(202, response("room", kind), "room", kind).unwrap()
}

fn image_outcome(accepted: bool) -> Result<ReplyReceipt, sdk::Error> {
    if accepted {
        Ok(receipt("image"))
    } else {
        Err(failure(400, ""))
    }
}

fn failure(status: u16, code: &str) -> sdk::Error {
    sdk::Error::http(HttpError::new(status, "https://example.org", "").with_code(Some(code.into())))
}

async fn inspect(publisher: &Publisher) -> (String, String, bool, u32, u32) {
    publisher.store.db.read(|db|->Result<_,Error>{
        Ok(db.query_row("SELECT status,client_request_id,payload IS NOT NULL,coalesce(c.chunks_sent,0),(SELECT count(*) FROM iris_reply_outbox WHERE phase='fallback') FROM iris_reply_outbox o LEFT JOIN game_reply_chunk_cursor c ON c.reply_id=o.id WHERE phase='reply' AND ordinal=0",
        [],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?)
    }).await.unwrap()
}

fn observatory_round() -> crate::game::round::Round {
    use crate::game::round::{QuestionRecord, Round};
    let observed: Vec<(String, crate::game::Scale)> =
        jsonv::from_str(include_str!("../../../tests/fixtures/observatory.json")).unwrap();
    Round {
        topic: crate::game::Topic {
            name: "천문대".into(),
            category: crate::category::Category::Place,
            details: serde_json::Map::new(),
        },
        created_at: 0,
        expires_at: 1,
        questions: observed
            .into_iter()
            .map(|(question, answer)| QuestionRecord {
                question,
                answer,
                trace: None,
                chain: false,
                user: None,
            })
            .collect(),
        hints: Vec::new(),
        wrong: crate::game::round::WrongGuesses::default(),
        players: std::collections::BTreeMap::new(),
        ballot: None,
        guess_wait: 0,
    }
}

async fn delivered_status(round: &crate::game::round::Round) -> Vec<String> {
    let replies = crate::message_templates::sample()
        .round(round)
        .status(None)
        .unwrap();
    assert_eq!(replies.len(), 1);
    let (_temp, publisher) = setup_reply(replies).await;
    let mut parts = Vec::new();
    loop {
        let step = publisher
            .deliver_using(async |request| {
                assert_eq!(request.meta.thread_id.as_deref(), Some("100"));
                let payload::Content::Text(text) = request.content else {
                    panic!()
                };
                assert!(text.chars().count() <= 500);
                parts.push(text);
                Ok(receipt("text"))
            })
            .await
            .unwrap();
        if step == Delivery::Accepted {
            return parts;
        }
        assert_eq!(step, Delivery::Advanced);
    }
}

#[tokio::test]
async fn observatory_twentieth_answer_fits_one_message_with_all_prior_questions() {
    let mut round = observatory_round();
    assert_eq!(
        crate::message_templates::sample()
            .round(&round)
            .status_text()
            .unwrap()
            .chars()
            .count(),
        519
    );
    let last = round.questions.pop().unwrap();
    let [before]: [String; 1] = delivered_status(&round).await.try_into().unwrap();
    assert_eq!(
        crate::message_templates::sample()
            .round(&round)
            .status_text()
            .unwrap()
            .chars()
            .count(),
        491
    );
    assert!(before.ends_with("\n\n▶ Q19 사람을 위한 장소임? → 예"));
    let pending = crate::message_templates::sample()
        .round(&round)
        .status(Some(&last))
        .unwrap();
    round.questions.push(last);
    let [text]: [String; 1] = delivered_status(&round).await.try_into().unwrap();
    assert!(matches!(&pending[..], [Reply::Text(reply)] if *reply == text));
    assert_eq!(text.chars().count(), 489);
    assert!(text.starts_with("[장소] 힌트 1회 남음\n\n이전 문답\n"));
    assert!(text.ends_with("\n\n▶ Q20 동식물을 위한 공간이기도함? → 아니오"));
    for (i, item) in round.questions.iter().take(19).enumerate() {
        let expected = format!("Q{} {} → {}", i + 1, item.question, item.answer.text());
        assert_eq!(text.lines().nth(i + 3), Some(expected.as_str()));
    }
}

#[tokio::test]
async fn food_status_keeps_wrong_guesses_above_history_and_question_27_at_the_bottom() {
    use crate::game::{Scale, round::QuestionRecord};
    let mut round = observatory_round();
    round.topic.category = crate::category::Category::Food;
    round.wrong.recent.push("사과".into());
    round.wrong.total = 1;
    round.questions = (1..=27)
        .map(|i| QuestionRecord {
            question: match i {
                1 => "맵나요".into(),
                27 => "쉽게 녹음".into(),
                _ => format!("항목 {i}번"),
            },
            answer: if i == 26 { Scale::UsuallyNo } else { Scale::No },
            trace: None,
            chain: false,
            user: None,
        })
        .collect();
    let [text]: [String; 1] = delivered_status(&round).await.try_into().unwrap();
    assert_eq!(text.chars().count(), 475);
    assert!(
        text.starts_with(
            "[음식] 힌트 1회 남음\n틀린 정답: 사과\n\n이전 문답\nQ1 맵나요 → 아니오\n"
        )
    );
    assert!(text.ends_with("Q26 항목 26번 → 아마도 아니오\n\n▶ Q27 쉽게 녹음 → 아니오"));
    assert_eq!(
        crate::message_templates::sample()
            .round(&round)
            .resume()
            .unwrap(),
        format!("🔄 게임 재개 · {text}")
    );
    round.questions[0].question.push_str(&"가".repeat(34));
    let [first, last]: [String; 2] = delivered_status(&round).await.try_into().unwrap();
    assert!(first.ends_with("Q26 항목 26번 → 아마도 아니오"));
    assert!(!first.contains("Q27"));
    assert_eq!(last, "▶ Q27 쉽게 녹음 → 아니오");
}

#[tokio::test]
async fn compact_history_splits_only_above_500_characters() {
    let mut round = observatory_round();
    round.questions[0].question.push_str(&"가".repeat(19));
    let [exact]: [String; 1] = delivered_status(&round).await.try_into().unwrap();
    assert_eq!(exact.chars().count(), 500);
    assert!(exact.ends_with("▶ Q20 동식물을 위한 공간이기도함? → 아니오"));
    round.questions[0].question.push('나');
    let parts = delivered_status(&round).await;
    assert_eq!(parts.len(), 2);
    assert!(parts[0].contains("\n이전 문답\nQ1 "));
    assert!(!parts[0].contains("Q20"));
    assert_eq!(parts[1], "▶ Q20 동식물을 위한 공간이기도함? → 아니오");
}

#[tokio::test]
async fn history_heading_never_costs_an_extra_message() {
    let mut round = observatory_round();
    round.questions.truncate(3);
    for (question, (word, count)) in
        round
            .questions
            .iter_mut()
            .zip([("가", 222), ("나", 241), ("다", 250)])
    {
        question.question = word.repeat(count);
        question.answer = crate::game::Scale::No;
    }
    let parts = delivered_status(&round).await;
    assert_eq!(parts.len(), 2);
    assert_eq!(
        parts[0],
        format!(
            "[장소] 힌트 1회 남음\nQ1 {} → 아니오\nQ2 {} → 아니오",
            "가".repeat(222),
            "나".repeat(241)
        )
    );
    assert_eq!(parts[1], format!("▶ Q3 {} → 아니오", "다".repeat(250)));
}

#[tokio::test]
async fn history_heading_never_ends_a_message_without_the_first_entry() {
    let mut round = observatory_round();
    round.questions.truncate(2);
    round.wrong.recent = (0..9).map(|i| format!("{i}{}", "과".repeat(29))).collect();
    round.wrong.total = round.wrong.recent.len();
    round.questions[0].question = "가".repeat(250);
    round.questions[1].question = "나".repeat(250);
    let [header, previous, latest]: [String; 3] =
        delivered_status(&round).await.try_into().unwrap();
    assert!(header.contains("틀린 정답: "));
    assert!(!header.contains("이전 문답"));
    assert!(previous.starts_with("Q1 "));
    assert_eq!(latest, format!("▶ Q2 {} → 아니오", "나".repeat(250)));
}

#[test]
fn repeated_hint_and_skipped_questions_share_the_latest_answer() {
    let mut round = observatory_round();
    round.questions.truncate(18);
    let last = round.questions.pop().unwrap();
    round.hints.push(crate::game::round::Hint {
        text: "밤하늘을 보세요.".into(),
        after: 13,
        meta: None,
    });
    let skipped = crate::message_templates::sample()
        .render(
            "chain.condition_not_met",
            &[("questions", "미국과 같은 대륙에 있는 장소인가요?")],
        )
        .unwrap();
    let Reply::Text(text) = crate::message_templates::sample()
        .round(&round)
        .status_reply(Some(&last), Some(skipped))
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(crate::messages::chunks::split(&text).count(), 1);
    assert!(text.ends_with("▶ Q18 한국에 있는 장소임? → 아니오"));
    assert!(
        text.contains("💡#1 밤하늘을 보세요.\n건너뛴 질문 · 미국과 같은 대륙에 있는 장소인가요?")
    );
}

#[tokio::test]
async fn long_status_keeps_latest_chain_answer_last_and_all_history_and_hints_once() {
    let mut round = observatory_round();
    round.wrong.recent.push("공원".into());
    round.wrong.total = 1;
    round.hints.push(crate::game::round::Hint {
        text: "밤하늘".into(),
        after: 15,
        meta: None,
    });
    let last = round.questions.last_mut().unwrap();
    last.chain = true;
    last.question = "별".repeat(250);
    let parts = delivered_status(&round).await;
    assert_eq!(parts.len(), 2);
    let latest = format!("▶ Q20 {} → 아니오", "별".repeat(250));
    assert!(parts[1].ends_with(&latest));
    let joined = parts.join("\n");
    for text in [
        joined,
        crate::message_templates::sample()
            .round(&round)
            .resume()
            .unwrap(),
    ] {
        assert!(
            text.lines()
                .next()
                .unwrap()
                .contains("[장소] 힌트 0회 남음")
        );
        assert!(text.ends_with(&latest));
        assert!(!text.contains("(체인)"));
        for item in &round.questions {
            assert_eq!(text.matches(&item.question).count(), 1);
        }
        assert_eq!(text.matches("💡#1 밤하늘").count(), 1);
        assert_eq!(text.matches("틀린 정답: 공원").count(), 1);
    }
}

#[tokio::test]
async fn accepted_chunks_resume_with_the_same_thread_and_their_own_ids() {
    let text = format!("{}\n나\n{}", "가".repeat(499), "다".repeat(501));
    let (_temp, publisher) =
        setup_reply(vec![Reply::Text(text), Reply::Text("추가 안내".into())]).await;
    for (part, expected) in ["가".repeat(499), "나".into(), "다".repeat(500), "다".into()]
        .iter()
        .enumerate()
    {
        let id = if part == 0 {
            BASE.to_owned()
        } else {
            format!("{BASE}:c{part}")
        };
        let result = publisher
            .deliver_using(async |message| {
                assert_eq!(message.room, "room");
                assert_eq!(message.meta.client_request_id.as_deref(), Some(id.as_str()));
                assert_eq!(message.meta.thread_id.as_deref(), Some("100"));
                assert_eq!(message.wire(), ReplyPayload::text(expected, &[]));
                Ok(receipt("text"))
            })
            .await
            .unwrap();
        assert_eq!(
            result,
            if part == 3 {
                Delivery::Accepted
            } else {
                Delivery::Advanced
            }
        );
    }
    assert_eq!(
        inspect(&publisher).await,
        ("accepted".into(), format!("{BASE}:c3"), false, 4, 0)
    );
    let last = publisher
        .deliver_using(async |message| {
            assert_eq!(
                message.meta.client_request_id.as_deref(),
                Some("twentyq:v1:msg:reply:1")
            );
            Ok(receipt("text"))
        })
        .await
        .unwrap();
    assert_eq!(last, Delivery::Accepted);
}

#[tokio::test]
async fn old_help_image_survives_reopen_and_reissue_instead_of_using_the_current_asset() {
    use crate::store::{MIGRATIONS, Store, fingerprint};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("store/db.sqlite");
    let old = Store::connect(&path).await.unwrap();
    old.db.migrate(&MIGRATIONS[..12]).await.unwrap();
    old.test_execute("INSERT INTO twentyq_state_origin VALUES (1,'fresh',NULL,1)")
        .await;
    let fallback = r#"{"chatId":"room","type":"final","text":"이전 <도움말>","threadId":"100"}"#;
    let hash = fingerprint::escaped_hash(fallback);
    let body = format!(
        r#"{{"chatId":"room","type":"image","text":"","threadId":"100","image":"/wAB","fallbackText":"이전 <도움말>","fallbackPhase":"fallback","fallbackClientRequestId":"twentyq:v1:msg:fallback:0","fallbackPayload":{fallback},"fallbackPayloadHash":"{hash}"}}"#
    );
    let recorded = fingerprint::escaped_hash(&body);
    old.write(Priority::High, move |tx, _| {
        tx.execute(include_str!("../queries/admit_reply.sql"), params!["msg", "reply", 0, "room", format!("{BASE}:r1"), body, recorded, NOW, NOW+86_400_000, NOW])?;
        tx.execute("UPDATE iris_reply_outbox SET status='retryable_pre_dispatch', first_attempt_at=created_at, attempts=1", [])?;
        Ok(())
    }).await.unwrap();
    old.close().await.unwrap();
    Store::inspect(&path).await.unwrap();
    Store::open(&path).await.unwrap().close().await.unwrap();
    let store = Arc::new(Store::open(&path).await.unwrap());
    store.clock.millis.store(NOW + 1, Ordering::Relaxed);
    store.check().await.unwrap();
    let publisher = Publisher::new(store, policy()).unwrap();
    let outcome = publisher
        .deliver_using(async |request| {
            assert_eq!(
                request.meta.client_request_id.as_deref(),
                Some("twentyq:v1:msg:reply:0:r1")
            );
            assert_eq!(
                request.wire(),
                ReplyPayload::image(bytes::Bytes::from_static(&[255, 0, 1]), None)
            );
            Ok(receipt("image"))
        })
        .await
        .unwrap();
    assert_eq!(outcome, Delivery::Accepted);
    assert_eq!(blob_count(&publisher).await, 0);
}

async fn blob_count(publisher: &Publisher) -> i64 {
    publisher
        .store
        .db
        .read(|db| -> Result<_, Error> {
            Ok(db.query_one("SELECT count(*) FROM game_reply_media", [], |r| r.get(0))?)
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn corrupted_blob_is_not_dispatched_and_manual_review_keeps_the_evidence() {
    let (_dir, publisher) = setup_reply(vec![help()]).await;
    publisher
        .store
        .test_execute("UPDATE game_reply_media SET data=x'ff0102'")
        .await;
    assert!(matches!(
        publisher.store.check().await,
        Err(Error::InvalidData)
    ));
    assert_eq!(
        publisher
            .deliver_using(async |_| panic!("corrupt media"))
            .await
            .unwrap(),
        Delivery::ManualReview
    );
    assert_eq!(blob_count(&publisher).await, 1);
}

#[tokio::test]
async fn unknown_image_followed_by_http_rejection_never_stages_fallback() {
    let (_temp, publisher) = setup_reply(vec![help()]).await;
    for (i, status) in [503, 400, 429].into_iter().enumerate() {
        let result = publisher
            .deliver_using(async |message| {
                assert_eq!(message.meta.client_request_id.as_deref(), Some(BASE));
                assert_eq!(
                    message.wire(),
                    ReplyPayload::image(bytes::Bytes::from_static(b"sample"), None)
                );
                Err(failure(status, ""))
            })
            .await
            .unwrap();
        assert_eq!(result, Delivery::Unknown);
        assert_eq!(
            inspect(&publisher).await,
            ("outcome_unknown".into(), BASE.into(), true, 0, 0)
        );
        assert_nothing_due(&publisher).await;
        advance(&publisher, 30_000 << i);
    }
    advance(&publisher, 518_400_000);
    assert_eq!(
        publisher.deliver_using(async |_| panic!()).await.unwrap(),
        Delivery::ManualReview
    );
    assert_eq!(
        inspect(&publisher).await,
        ("manual_review".into(), BASE.into(), true, 0, 0)
    );
}

#[tokio::test]
async fn known_rejection_enqueues_a_fallback_and_success_does_not() {
    for (accepted, status, expected) in [(true, Delivery::Accepted, 0), (false, Delivery::Dead, 1)]
    {
        let (_temp, publisher) = setup_reply(vec![help()]).await;
        let result = publisher
            .deliver_using(async |_| image_outcome(accepted))
            .await
            .unwrap();
        assert_eq!(result, status);
        let (_, _, payload, _, fallbacks) = inspect(&publisher).await;
        assert!(!payload);
        assert_eq!(fallbacks, expected);
        if accepted {
            assert_nothing_due(&publisher).await;
            continue;
        }
        let next = publisher
            .deliver_using(async |message| {
                assert_eq!(
                    message.meta.client_request_id.as_deref(),
                    Some("twentyq:v1:msg:fallback:0")
                );
                assert_eq!(message.wire(), ReplyPayload::text("도움말입니다.", &[]));
                Ok(receipt("text"))
            })
            .await
            .unwrap();
        assert_eq!(next, Delivery::Accepted);
    }
}

#[tokio::test]
async fn only_confirmed_pre_handoff_conflicts_allow_a_new_generation() {
    let (_temp, publisher) = setup_reply(vec![Reply::Text("결과".into())]).await;
    for id in [BASE, &format!("{BASE}:r1")] {
        let result = publisher
            .deliver_using(async |message| {
                assert_eq!(message.meta.client_request_id.as_deref(), Some(id));
                Err(failure(409, sdk::HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED))
            })
            .await
            .unwrap();
        assert_eq!(result, Delivery::Retry);
    }
    for (code, status) in [
        (
            sdk::HTTP_ERROR_CODE_CLIENT_REQUEST_ID_ALREADY_EXISTS,
            Delivery::Unknown,
        ),
        (
            sdk::HTTP_ERROR_CODE_CLIENT_REQUEST_ID_OUTCOME_UNKNOWN,
            Delivery::Unknown,
        ),
        (
            sdk::HTTP_ERROR_CODE_CLIENT_REQUEST_ID_PAYLOAD_MISMATCH,
            Delivery::ManualReview,
        ),
    ] {
        let result = publisher
            .deliver_using(async |message| {
                assert_eq!(
                    message.meta.client_request_id.as_deref(),
                    Some(format!("{BASE}:r2").as_str())
                );
                Err(failure(409, code))
            })
            .await
            .unwrap();
        assert_eq!(result, status);
        advance(&publisher, 900_000);
    }
}

#[tokio::test]
async fn a_conflicting_fallback_quarantines_the_image_and_does_not_interrupt_delivery() {
    for id in ["twentyq:v1:other:fallback:0", "twentyq:v1:msg:fallback:0"] {
        let (_temp, publisher) = setup_reply(vec![help(), Reply::Text("정상".into())]).await;
        publisher.store.write(Priority::Normal, move |tx,_| {
            tx.execute("INSERT INTO iris_reply_outbox(scope,message_id,phase,ordinal,room_id,
                client_request_id,payload_hash,status,available_at,created_at,updated_at,expires_at)
                VALUES ('twentyq','msg','fallback',0,'',?1,printf('%064x',1),'accepted',1,1,1,9999999999999)", [id])?;
            Ok(())
        }).await.unwrap();
        let delivery = publisher
            .deliver_using(async |_| image_outcome(false))
            .await
            .unwrap();
        assert_eq!(delivery, Delivery::ManualReview);
        assert_eq!(
            publisher
                .deliver_using(async |_| Ok(receipt("text")))
                .await
                .unwrap(),
            Delivery::Accepted
        );
        publisher
            .store
            .db
            .read(move |db| -> Result<(), Error> {
                let intact: bool = db.query_one(
                    "SELECT
                EXISTS (SELECT 1 FROM iris_reply_outbox WHERE phase='reply' AND ordinal=0
                  AND status='manual_review' AND terminal_reason='fallback_conflict'
                  AND claim_token IS NULL AND payload IS NOT NULL)
                AND EXISTS (SELECT 1 FROM iris_reply_outbox WHERE phase='fallback'
                  AND status='accepted' AND payload_divergence_seen=0 AND client_request_id=?1)",
                    [id],
                    |r| r.get(0),
                )?;
                assert!(intact);
                Ok(())
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn delivery_reports_distinguish_submission_from_persisted_results() {
    for (status, level, submission, result, stored) in [
        (202, "info", "queued", "accepted", "accepted"),
        (200, "warn", "unknown", "outcome_unknown", "outcome_unknown"),
        (502, "warn", "unknown", "outcome_unknown", "outcome_unknown"),
        (429, "warn", "retryable", "retry", "retryable_pre_dispatch"),
        (503, "warn", "unknown", "outcome_unknown", "outcome_unknown"),
        (400, "warn", "rejected", "dead", "dead"),
    ] {
        let (_temp, publisher) = setup_reply(vec![help()]).await;
        let selected = publisher.claim(sweep(1)).await.unwrap().unwrap();
        let mut log = String::new();
        let (_, next) = publisher
            .deliver_claimed(
                selected,
                async |_| {
                    if matches!(status, 200 | 202) {
                        ReplyReceipt::from_response(
                            status,
                            response("room", "image"),
                            "room",
                            "image",
                        )
                    } else {
                        Err(failure(status, "private-error-detail"))
                    }
                },
                sweep(0),
                |line| log = line,
            )
            .await
            .unwrap();
        assert!(next.unwrap().is_none());
        assert_eq!(inspect(&publisher).await.0, stored);
        assert_eq!(
            log,
            format!("level={level} event=reply_delivery submission={submission} result={result}\n")
        );
    }
}

#[tokio::test]
async fn rejected_status_write_never_reports_a_persisted_acceptance() {
    let (_temp, publisher) = setup_reply(vec![help()]).await;
    let selected = publisher.claim(sweep(1)).await.unwrap().unwrap();
    publisher
        .store
        .test_execute(
            "CREATE TEMP TRIGGER block_status BEFORE UPDATE OF status ON iris_reply_outbox
             BEGIN SELECT RAISE(ABORT, 'private-sql-detail'); END;",
        )
        .await;
    let mut log = String::new();
    let result = publisher
        .deliver_claimed(
            selected,
            async |_| Ok(receipt("image")),
            sweep(0),
            |line| log = line,
        )
        .await;
    assert!(matches!(result, Err(Error::Sql(_))));
    assert_eq!(
        inspect(&publisher).await,
        ("submitting".into(), BASE.into(), true, 0, 0)
    );
    assert_eq!(
        log,
        "level=error event=reply_delivery submission=queued result=failed\n"
    );
}

#[tokio::test]
async fn stale_settlement_rolls_back_both_cursor_and_fallback() {
    for accepted in [true, false] {
        let (_temp, publisher) = setup_reply(vec![help()]).await;
        let selected = publisher.claim(sweep(1)).await.unwrap().unwrap();
        let mut log = String::new();
        let result = publisher
            .deliver_claimed(
                selected,
                async |_| {
                    advance(&publisher, 60_000);
                    image_outcome(accepted)
                },
                sweep(0),
                |line| log = line,
            )
            .await;
        assert!(matches!(result, Err(Error::Fenced)));
        let submission = if accepted { "queued" } else { "rejected" };
        assert_eq!(
            log,
            format!("level=warn event=reply_delivery submission={submission} result=fenced\n")
        );
        assert_eq!(
            inspect(&publisher).await,
            ("submitting".into(), BASE.into(), true, 0, 0)
        );
        let result = publisher
            .deliver_using(async |message| {
                assert_eq!(message.meta.client_request_id.as_deref(), Some(BASE));
                Err(failure(400, ""))
            })
            .await
            .unwrap();
        assert_eq!(result, Delivery::Unknown);
        assert_eq!(inspect(&publisher).await.4, 0);
    }
}

#[tokio::test]
async fn a_legacy_id_changed_payload_or_wrong_room_is_never_sent() {
    for change in [
        "UPDATE iris_reply_outbox SET client_request_id='valid-legacy-id',status='outcome_unknown',first_attempt_at=created_at",
        "UPDATE iris_reply_outbox SET payload=json_set(payload,'$.text','변조')",
        "UPDATE iris_reply_outbox SET room_id='other-room'",
        "UPDATE iris_reply_outbox SET payload=json_set(payload,'$.unexpected','wrong')",
    ] {
        let (_temp, publisher) = setup_reply(vec![Reply::Text("원본".into())]).await;
        publisher
            .store
            .write(Priority::Normal, move |tx, _| {
                tx.execute(change, [])?;
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(
            publisher.deliver_using(async |_| panic!()).await.unwrap(),
            Delivery::ManualReview
        );
        let (status, _, payload, cursor, failures) = inspect(&publisher).await;
        assert_eq!(
            (status, payload, cursor, failures),
            ("manual_review".to_owned(), true, 0, 0)
        );
    }
}

#[tokio::test]
async fn mismatched_receipts_and_timeouts_preserve_the_pending_id() {
    let (_temp, mut publisher) = setup_reply(vec![help()]).await;
    publisher.policy.timeout = Duration::from_millis(10);
    for i in 0..7 {
        let result = publisher
            .deliver_using(async |request| {
                let mut ack = response("room", "image");
                match i {
                    0 => ack.request_id.clear(),
                    1 => ack.room = "other".into(),
                    2 => ack.kind = "text".into(),
                    3 => ack.success = false,
                    4 => ack.delivery = "handoff_completed".into(),
                    5 => ack.request_id = "../another".into(),
                    _ => std::future::pending::<()>().await,
                }
                ReplyReceipt::from_response(202, ack, &request.room, request.wire().kind_str())
            })
            .await
            .unwrap();
        assert_eq!(result, Delivery::Unknown);
        assert_eq!(
            inspect(&publisher).await,
            ("outcome_unknown".into(), BASE.into(), true, 0, 0)
        );
        advance(&publisher, 900_000);
    }
    let result = publisher
        .deliver_using(async |_| Ok(receipt("image")))
        .await
        .unwrap();
    assert_eq!(result, Delivery::Accepted);
}

#[tokio::test]
async fn minimum_backoff_includes_iris_retry_after_and_budget_exhaustion_is_terminal() {
    let (_temp, mut publisher) = setup_reply(vec![help()]).await;
    publisher.policy.max_attempts = 2u32.try_into().unwrap();
    let rejected = async |_: Request| {
        Err(sdk::Error::http(
            HttpError::new(429, "https://example.org", "")
                .with_retry_after(Some(Duration::from_secs(75))),
        ))
    };
    assert_eq!(
        publisher.deliver_using(rejected).await.unwrap(),
        Delivery::Retry
    );
    advance(&publisher, 74_999);
    assert_nothing_due(&publisher).await;
    advance(&publisher, 1);
    assert_eq!(
        publisher.deliver_using(rejected).await.unwrap(),
        Delivery::Dead
    );
    assert_eq!(inspect(&publisher).await.4, 1);
}

#[tokio::test]
async fn imported_game_only_resends_the_uncertain_chunk_with_the_original_identity() {
    let (_temp, store) = crate::store::tests::imported().await;
    let publisher = Publisher::new(store, policy()).unwrap();
    let outcome = publisher
        .deliver_using(async |msg| {
            assert_eq!(msg.wire(), ReplyPayload::text("남은 답변", &[]));
            assert_eq!(
                msg.meta.client_request_id.as_deref(),
                Some("twentyq:v1:legacy:reply:0:c1")
            );
            Ok(receipt("text"))
        })
        .await
        .unwrap();
    assert_eq!(outcome, Delivery::Accepted);
    assert_eq!(inspect(&publisher).await.3, 2);
    assert_nothing_due(&publisher).await;
}

#[tokio::test]
async fn retry_after_on_unknown_delivery_preserves_both_delay_and_request_identity() {
    let (_temp, publisher) = setup_reply(vec![help()]).await;
    let first = publisher
        .deliver_using(async |_| {
            Err(sdk::Error::http(
                HttpError::new(503, "https://example.org", "")
                    .with_retry_after(Some(Duration::from_secs(120))),
            ))
        })
        .await
        .unwrap();
    assert_eq!(first, Delivery::Unknown);
    advance(&publisher, 119_999);
    assert_nothing_due(&publisher).await;
    advance(&publisher, 1);
    let second = publisher
        .deliver_using(async |_| {
            Err(sdk::Error::http(
                HttpError::new(429, "https://example.org", "")
                    .with_retry_after(Some(Duration::from_secs(120))),
            ))
        })
        .await
        .unwrap();
    assert_eq!(second, Delivery::Unknown);
    advance(&publisher, 119_999);
    assert_nothing_due(&publisher).await;
    advance(&publisher, 1);
    let last = publisher
        .deliver_using(async |msg| {
            assert_eq!(msg.meta.client_request_id.as_deref(), Some(BASE));
            Ok(receipt("image"))
        })
        .await
        .unwrap();
    assert_eq!(last, Delivery::Accepted);
}

#[tokio::test]
async fn a_crash_before_review_cannot_manufacture_an_uncertain_first_attempt_time() {
    let (_temp, publisher) = setup_reply(vec![help()]).await;
    publisher
        .store
        .write(Priority::Normal, |tx, _| {
            tx.execute(
                "UPDATE iris_reply_outbox SET status='outcome_unknown',first_attempt_at=NULL",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(matches!(
        publisher.claim(sweep(1)).await.unwrap(),
        Some(Selected::Reviewed)
    ));
    publisher
        .store
        .db
        .read(|db| -> Result<(), Error> {
            assert!(db.query_one(
                "SELECT status='manual_review' AND first_attempt_at IS NULL
            AND attempts=0 AND terminal_reason='missing_attempt_time' FROM iris_reply_outbox",
                [],
                |r| r.get::<_, bool>(0)
            )?);
            Ok(())
        })
        .await
        .unwrap();
    advance(&publisher, 60_000);
    assert_nothing_due(&publisher).await;
}

#[tokio::test]
async fn a_residual_inline_image_goes_to_review_before_claiming_a_send_attempt() {
    let (_temp, publisher) = setup_reply(vec![help()]).await;
    publisher.store.test_execute(r#"DELETE FROM game_reply_media;
        UPDATE iris_reply_outbox SET payload='{"chatId":"room","type":"imagx","text":"","image":"AQ=="}'"#).await;
    assert!(matches!(
        publisher.store.check().await,
        Err(Error::InvalidData)
    ));
    assert_eq!(
        publisher.deliver_using(async |_| panic!()).await.unwrap(),
        Delivery::ManualReview
    );
    publisher
        .store
        .db
        .read(|db| -> Result<_, Error> {
            assert!(db.query_one(
                "SELECT status='manual_review' AND terminal_reason='invalid_stored_payload'
            AND payload ->> 'image'='AQ==' AND attempts=0 AND first_attempt_at IS NULL
            AND claim_token IS NULL AND lease_until IS NULL FROM iris_reply_outbox",
                [],
                |r| r.get::<_, bool>(0)
            )?);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn uncertain_image_conflict_preserves_payload_without_a_new_dispatch() {
    let (_temp, publisher) = setup_reply(vec![help()]).await;
    let unknown = publisher
        .deliver_using(async |_| Err(failure(503, "")))
        .await
        .unwrap();
    assert_eq!(unknown, Delivery::Unknown);
    advance(&publisher, 30_000);
    let outcome = publisher
        .deliver_using(async |_| {
            Err(failure(
                409,
                sdk::HTTP_ERROR_CODE_CLIENT_REQUEST_ID_PAYLOAD_MISMATCH,
            ))
        })
        .await
        .unwrap();
    assert_eq!(outcome, Delivery::ManualReview);
    assert_eq!(
        inspect(&publisher).await,
        ("manual_review".into(), BASE.into(), true, 0, 0)
    );
    assert_nothing_due(&publisher).await;
}

#[tokio::test]
async fn exhausted_pre_handoff_generations_are_terminal() {
    let (_temp, publisher) = setup_reply(vec![help()]).await;
    for (suffix, expected) in [
        ("", Delivery::Retry),
        (":r1", Delivery::Retry),
        (":r2", Delivery::Dead),
    ] {
        let outcome = publisher
            .deliver_using(async |msg| {
                assert_eq!(
                    msg.meta.client_request_id.as_deref(),
                    Some(format!("{BASE}{suffix}").as_str())
                );
                Err(failure(409, sdk::HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED))
            })
            .await
            .unwrap();
        assert_eq!(outcome, expected);
    }
    advance(&publisher, 240_000);
    assert_nothing_due(&publisher).await;
    assert_eq!(inspect(&publisher).await.4, 0);
}

#[tokio::test]
async fn an_expired_image_cannot_refresh_its_lifetime_using_the_text_fallback() {
    let (_temp, publisher) = setup_reply(vec![help()]).await;
    advance(&publisher, 604_800_000);
    assert_eq!(
        publisher.deliver_using(async |_| panic!()).await.unwrap(),
        Delivery::Dead
    );
    assert_eq!(inspect(&publisher).await.4, 0);
}

#[tokio::test]
async fn fallback_inherits_the_original_deadline() {
    let (_temp, publisher) = setup_reply(vec![help()]).await;
    advance(&publisher, 604_740_000);
    let result = publisher
        .deliver_using(async |_| image_outcome(false))
        .await
        .unwrap();
    assert_eq!(result, Delivery::Dead);
    assert_eq!(inspect(&publisher).await.4, 1);
    advance(&publisher, 15_000);
    assert_eq!(
        publisher.deliver_using(async |_| panic!()).await.unwrap(),
        Delivery::Dead
    );
}

#[tokio::test]
async fn accepted_answer_supersedes_backed_off_waiting_notice() {
    for (status, expected) in [(429, Delivery::Retry), (503, Delivery::Unknown)] {
        check_superseded(status, expected).await;
    }
}

async fn check_superseded(status: u16, expected: Delivery) {
    let (_temp, publisher) = setup_reply(vec![
        Reply::Waiting(crate::turn::WaitingNotice {
            key: "start.waiting",
            text: "대기".into(),
        }),
        Reply::Text("정답".into()),
    ])
    .await;
    let first = publisher
        .deliver_using(async |msg| {
            assert_eq!(msg.wire(), ReplyPayload::text("대기", &[]));
            Err(failure(status, ""))
        })
        .await
        .unwrap();
    assert_eq!(first, expected);
    settle_superseding_answer(&publisher).await;
}

async fn settle_superseding_answer(publisher: &Publisher) {
    let answer = publisher
        .deliver_using(async |msg| {
            assert_eq!(msg.wire(), ReplyPayload::text("정답", &[]));
            Ok(receipt("text"))
        })
        .await
        .unwrap();
    assert_eq!(answer, Delivery::Accepted);
    advance(publisher, 30_000);
    assert_eq!(
        publisher.deliver_using(async |_| panic!()).await.unwrap(),
        Delivery::Dead
    );
    assert_nothing_due(publisher).await;
}

fn sweep(remaining: u32) -> Sweep {
    Sweep {
        remaining,
        end: tokio::time::Instant::now() + Duration::from_secs(10),
        stop: tokio_util::sync::CancellationToken::new(),
    }
}

#[tokio::test]
async fn unavailable_iris_reviews_uncertain_replies_only_after_lease_and_replay_window() {
    let (_dir, mut publisher) = setup_reply(vec![help()]).await;
    publisher.policy.horizon = Duration::from_secs(120);
    publisher.policy.retry_max = Duration::from_secs(60);
    let attempt = claim_ready(&publisher).await;
    advance(&publisher, 74_999);
    publisher.expire_due(sweep(1)).await.unwrap();
    assert_eq!(inspect(&publisher).await.0, "submitting");
    advance(&publisher, 1);
    publisher.expire_due(sweep(1)).await.unwrap();
    assert_eq!(
        inspect(&publisher).await,
        ("manual_review".into(), BASE.into(), true, 0, 0)
    );
    publisher
        .store
        .db
        .read(move |db| -> Result<(), Error> {
            assert!(db.query_one(
                "SELECT attempts=1 AND first_attempt_at=?1 AND claim_token IS NULL
                AND lease_until IS NULL AND terminal_reason='automatic_replay_ended'
             FROM iris_reply_outbox",
                [attempt.began],
                |row| row.get::<_, bool>(0),
            )?);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn stalled_delivery_log_does_not_consume_the_next_lease() {
    use crate::diagnostics::{Diagnostics, Entry};
    let (_dir, publisher) = setup_reply(vec![Reply::Text("가".repeat(501))]).await;
    let (log, receiver) = Diagnostics::channel(1);
    log.send("busy".into());
    let first = publisher.claim(sweep(1)).await.unwrap().unwrap();
    let (result, next) = publisher
        .deliver_claimed(
            first,
            async |_| Ok(receipt("text")),
            sweep(1),
            |line| log.send(line),
        )
        .await
        .unwrap();
    assert_eq!(result, Delivery::Advanced);
    let (result, _) = publisher
        .deliver_claimed(
            next.unwrap().unwrap(),
            async |_| Ok(receipt("text")),
            sweep(0),
            |line| log.send(line),
        )
        .await
        .unwrap();
    assert_eq!(result, Delivery::Accepted);
    assert!(matches!(receiver.try_recv(), Ok(Entry::Line(line)) if line == "busy"));
}

#[tokio::test]
async fn sweep_commits_each_thread_chunk_before_the_next_send_and_honors_its_limit() {
    let (_dir, publisher) = setup_reply(vec![
        Reply::Text("가".repeat(501)),
        Reply::Text("끝".into()),
    ])
    .await;
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let send = async |request: Request| {
        let index = calls.fetch_add(1, Ordering::Relaxed);
        let expected = [BASE, "twentyq:v1:msg:reply:0:c1", "twentyq:v1:msg:reply:1"];
        assert_eq!(
            request.meta.client_request_id.as_deref(),
            Some(expected[index])
        );
        assert_eq!(request.meta.thread_id.as_deref(), Some("100"));
        Ok(receipt("text"))
    };
    assert!(!publisher.sweep_using(sweep(2), send).await.unwrap());
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert_eq!(inspect(&publisher).await.3, 2);
    assert!(publisher.sweep_using(sweep(2), send).await.unwrap());
    assert_eq!(calls.load(Ordering::Relaxed), 3);
}

#[tokio::test]
async fn an_unconfirmed_send_ends_the_ready_batch_before_claiming_another_room() {
    let (_dir, publisher) = setup_reply(vec![Reply::Text("첫째".into())]).await;
    publisher
        .store
        .write(Priority::Normal, |tx, _| {
            let turn = Turn {
                scope: Scope::from_pending("roomthread:v2:4:next:101", "next", Some("101"))
                    .unwrap(),
                message_id: "other".into(),
                user_id: "user".into(),
                sender: None,
                input: Input::Message(String::new()),
                lane: Lane::Direct,
            };
            let records = outbox::prepare(&turn, &[Reply::Text("둘째".into())])?;
            outbox::stage(tx, &turn, &records, NOW)
        })
        .await
        .unwrap();
    assert!(
        !publisher
            .sweep_using(sweep(2), async |request| {
                assert_eq!(request.room, "room");
                Err(failure(503, ""))
            })
            .await
            .unwrap()
    );
    let next = claim_ready(&publisher).await;
    assert_eq!(next.room, "next");
    assert_eq!(next.number, 1);
    assert!(!next.uncertain);
}

#[tokio::test]
async fn cancellation_at_ack_does_not_lease_an_unsent_reply() {
    let (_dir, publisher) =
        setup_reply(vec![Reply::Text("첫째".into()), Reply::Text("둘째".into())]).await;
    let step = sweep(3);
    let cancel = step.stop.clone();
    let sent = publisher
        .sweep_using(step, async |_| {
            cancel.cancel();
            Ok(receipt("text"))
        })
        .await
        .unwrap();
    assert!(!sent);
    let next = claim_ready(&publisher).await;
    assert_eq!(next.ordinal, 1);
    assert_eq!(next.number, 1);
    assert!(!next.uncertain);
}

#[tokio::test]
async fn failure_to_claim_the_next_reply_keeps_the_previous_receipt() {
    let (_dir, publisher) =
        setup_reply(vec![Reply::Text("첫째".into()), Reply::Text("둘째".into())]).await;
    publisher
        .store
        .write(Priority::Normal, |tx, _| {
            tx.execute_batch(
                "CREATE TEMP TRIGGER block_second BEFORE UPDATE ON iris_reply_outbox
            WHEN NEW.ordinal = 1 AND NEW.status = 'submitting'
            BEGIN SELECT RAISE(ABORT, 'fixture'); END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let result = publisher
        .sweep_using(sweep(2), async |_| Ok(receipt("text")))
        .await;
    assert!(matches!(result, Err(Error::Sql(_))));
    let (status, _, _, chunks, _) = inspect(&publisher).await;
    assert_eq!(status, "accepted");
    assert_eq!(chunks, 1);
    publisher
        .store
        .write(Priority::Normal, |tx, _| {
            tx.execute_batch("DROP TRIGGER block_second")?;
            Ok(())
        })
        .await
        .unwrap();
    let next = claim_ready(&publisher).await;
    assert_eq!(next.ordinal, 1);
    assert_eq!(next.number, 1);
    assert!(!next.uncertain);
}

#[tokio::test]
async fn exhausted_retry_without_a_delay_settles_and_only_images_get_fallbacks() {
    for (reply, delay, fallbacks) in [
        (Reply::Text("내용".into()), None, 0),
        (help(), None, 1),
        (help(), Some(Duration::ZERO), 1),
    ] {
        let (_dir, mut publisher) = setup_reply(vec![reply]).await;
        publisher.policy.max_attempts = 1u32.try_into().unwrap();
        let outcome = publisher
            .deliver_using(async |_| {
                Err(sdk::Error::http(
                    HttpError::new(429, "https://example.org", "").with_retry_after(delay),
                ))
            })
            .await
            .unwrap();
        assert_eq!(outcome, Delivery::Dead);
        assert_eq!(inspect(&publisher).await.4, fallbacks);
        if fallbacks == 1 {
            let next = publisher
                .deliver_using(async |_| Ok(receipt("text")))
                .await
                .unwrap();
            assert_eq!(next, Delivery::Accepted);
        } else {
            assert_nothing_due(&publisher).await;
        }
    }
}

#[tokio::test]
async fn a_sweep_cancelled_while_the_writer_is_busy_never_claims_or_sends() {
    let (_dir, publisher) = setup_reply(vec![help()]).await;
    let step = sweep(2);
    let cancel = step.stop.clone();
    let (ready, entered) = tokio::sync::oneshot::channel();
    let (release, resume) = mpsc::channel();
    let blocker = publisher.store.write(Priority::High, move |_, _| {
        ready.send(()).unwrap();
        resume.recv_timeout(Duration::from_secs(3)).unwrap();
        Ok(())
    });
    let test = async {
        entered.await.unwrap();
        let pending = publisher.sweep_using(step, async |_| panic!());
        tokio::pin!(pending);
        assert!(
            std::future::poll_fn(|cx| std::task::Poll::Ready(
                pending.as_mut().poll(cx).is_pending()
            ))
            .await
        );
        cancel.cancel();
        release.send(()).unwrap();
        assert!(!pending.await.unwrap());
    };
    let (result, ()) = tokio::join!(blocker, test);
    result.unwrap();
    let first = claim_ready(&publisher).await;
    assert_eq!(first.number, 1);
    assert!(!first.uncertain);
}

impl Publisher {
    async fn deliver_using(
        &self,
        send: impl AsyncFnOnce(Request) -> Result<ReplyReceipt, sdk::Error>,
    ) -> Result<Delivery, Error> {
        let mut limit = sweep(1);
        let selected = self.claim(limit.clone()).await?.expect("a due reply");
        limit.remaining = 0;
        let (outcome, _) = self.deliver_claimed(selected, send, limit, |_| {}).await?;
        Ok(outcome)
    }

    pub(crate) async fn review_waiting(store: &Arc<Store>) {
        let publisher = Self::new(Arc::clone(store), policy())
            .unwrap()
            .with_prefix("/스자");
        assert_eq!(
            publisher.deliver_using(async |_| panic!()).await.unwrap(),
            Delivery::ManualReview
        );
    }

    pub(crate) async fn reissue_waiting(store: &Arc<Store>, accepted: bool) {
        Self::reissue_waiting_chunk(store, "", accepted).await;
    }

    pub(crate) async fn accept_waiting_chunk(store: &Arc<Store>) -> Delivery {
        let publisher = Self::new(Arc::clone(store), policy())
            .unwrap()
            .with_prefix("/스자");
        publisher
            .deliver_using(async |request| {
                ReplyReceipt::from_response(
                    202,
                    response(&request.room, "text"),
                    &request.room,
                    request.wire().kind_str(),
                )
            })
            .await
            .unwrap()
    }

    pub(crate) async fn reissue_waiting_chunk(store: &Arc<Store>, suffix: &str, accepted: bool) {
        let publisher = Self::new(Arc::clone(store), policy()).unwrap();
        let first = publisher
            .deliver_using(async |request| {
                assert_eq!(
                    request.meta.client_request_id.as_deref(),
                    Some(format!("twentyq:v1:resume:waiting:0{suffix}").as_str())
                );
                Err(failure(409, sdk::HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED))
            })
            .await
            .unwrap();
        assert_eq!(first, Delivery::Retry);
        if accepted {
            let result = publisher
                .deliver_using(async |request| {
                    assert_eq!(
                        request.meta.client_request_id.as_deref(),
                        Some(format!("twentyq:v1:resume:waiting:0{suffix}:r1").as_str())
                    );
                    ReplyReceipt::from_response(
                        202,
                        response(&request.room, "text"),
                        &request.room,
                        request.wire().kind_str(),
                    )
                })
                .await
                .unwrap();
            assert_eq!(result, Delivery::Accepted);
        }
    }
}

#[test]
fn generation_validation_includes_only_the_bounded_sdk_sequence() {
    for base in [
        BASE.to_owned(),
        "a".repeat(157),
        outbox::request_id(&"a".repeat(200), "reply", 0, 0),
    ] {
        assert_eq!(outbox::generation(&base, &base), Some(0));
        for n in 1..=sdk::REPLY_REISSUE_MAX_GENERATIONS {
            let issued = sdk::reissued_client_request_id(&base, n).unwrap();
            assert_eq!(outbox::generation(&base, &issued), Some(n));
        }
        assert_eq!(outbox::generation(&base, &format!("{base}:r0")), None);
        assert_eq!(outbox::generation(&base, "unrelated:r1"), None);
    }
}

#[tokio::test]
async fn a_valid_id_without_room_for_a_suffix_cannot_start_a_new_generation() {
    for length in 158..=160 {
        let (_temp, publisher) = setup_reply(vec![Reply::Text("결과".into())]).await;
        let message = "m".repeat(length - BASE.len() + "msg".len());
        let base = outbox::request_id(&message, "reply", 0, 0);
        assert_eq!(base.len(), length);
        assert_eq!(outbox::generation(&base, &base), Some(0));
        assert_eq!(outbox::generation(&base, &format!("{base}:r1")), None);
        let original = base.clone();
        publisher
            .store
            .write(Priority::Normal, move |tx, _| {
                tx.execute(
                    "UPDATE iris_reply_outbox SET message_id=?1, client_request_id=?2",
                    [&message, &original],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let result = publisher
            .deliver_using(async |request| {
                assert_eq!(
                    request.meta.client_request_id.as_deref(),
                    Some(base.as_str())
                );
                Err(failure(409, sdk::HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED))
            })
            .await
            .unwrap();
        assert_eq!(result, Delivery::Dead);
        assert_eq!(inspect(&publisher).await.1, base);
        assert_nothing_due(&publisher).await;
    }
}

#[tokio::test]
async fn invalid_reissue_history_or_out_of_range_delivery_fields_never_reach_dispatch() {
    let unmatched = [
        "UPDATE iris_reply_outbox SET client_request_id=client_request_id||':r1' WHERE ordinal=0",
        "UPDATE iris_reply_outbox SET client_request_id=client_request_id||':r2',attempts=1,first_attempt_at=created_at WHERE ordinal=0",
        "UPDATE iris_reply_outbox SET client_request_id=client_request_id||':r1',attempts=1,first_attempt_at=created_at,status='outcome_unknown' WHERE ordinal=0",
        "UPDATE iris_reply_outbox SET client_request_id=client_request_id||':r1',attempts=1,first_attempt_at=created_at WHERE ordinal=0",
        "UPDATE iris_reply_outbox SET first_attempt_at=9223372036854775807 WHERE ordinal=0",
    ]
    .map(|update| (update, "unmatched_request_id"));
    let unreadable = [
        "UPDATE iris_reply_outbox SET attempts=9223372036854775807 WHERE ordinal=0",
        "UPDATE iris_reply_outbox SET ordinal=4294967296 WHERE ordinal=0",
        "INSERT INTO game_reply_chunk_cursor SELECT id,4294967296,created_at FROM iris_reply_outbox WHERE ordinal=0",
    ]
    .map(|update| (update, "invalid_stored_payload"));
    for (update, reason) in unmatched.into_iter().chain(unreadable) {
        let (_temp, publisher) =
            setup_reply(vec![Reply::Text("문제".into()), Reply::Text("정상".into())]).await;
        publisher.store.test_execute(update).await;
        assert!(
            matches!(publisher.store.check().await, Err(Error::InvalidData)),
            "{update}"
        );
        let send = async |message: Request| {
            assert_eq!(message.wire(), ReplyPayload::text("정상", &[]), "{update}");
            Ok(receipt("text"))
        };
        let first = publisher.deliver_using(send).await.unwrap();
        let second = publisher.deliver_using(send).await.unwrap();
        assert!(
            matches!(
                (first, second),
                (Delivery::ManualReview, Delivery::Accepted)
                    | (Delivery::Accepted, Delivery::ManualReview)
            ),
            "{update}"
        );
        assert_nothing_due(&publisher).await;
        assert_eq!(review_reason(&publisher).await, reason, "{update}");
    }
}

async fn review_reason(publisher: &Publisher) -> String {
    publisher
        .store
        .db
        .read(|db| -> Result<_, Error> {
            Ok(db.query_one(
                "SELECT terminal_reason FROM iris_reply_outbox WHERE status='manual_review'",
                [],
                |r| r.get(0),
            )?)
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn conditional_replies_cannot_overtake_the_initial_answer_during_backoff() {
    for initial in ["reply", "queued_reply"] {
        let (_temp, publisher) =
            setup_reply(vec![Reply::Text("먼저".into()), Reply::Text("다음".into())]).await;
        publisher.store.write(Priority::Normal, move |tx,_| {
            tx.execute("UPDATE iris_reply_outbox SET phase=?1,client_request_id='twentyq:v1:msg:'||?1||':0' WHERE ordinal=0",[initial])?;
            tx.execute("UPDATE iris_reply_outbox SET ordinal=0,phase='chain_reply',client_request_id='twentyq:v1:msg:chain_reply:0' WHERE ordinal=1",[])?;
            Ok(())
        }).await.unwrap();
        assert_eq!(
            publisher
                .deliver_using(async |_| Err(failure(429, "")))
                .await
                .unwrap(),
            Delivery::Retry
        );
        publisher.store.sample(Duration::from_secs(2)).await;
        assert_eq!(publisher.store.activity.outbox.depth(), Some(0));
        assert_nothing_due(&publisher).await;
        advance(&publisher, 30_000);
        accept_phase(&publisher, initial).await;
        accept_phase(&publisher, "chain_reply").await;
    }
}

async fn accept_phase(publisher: &Publisher, phase: &str) {
    let result = publisher
        .deliver_using(async |msg| {
            assert_eq!(
                msg.meta.client_request_id.unwrap().as_str(),
                format!("twentyq:v1:msg:{phase}:0")
            );
            Ok(receipt("text"))
        })
        .await
        .unwrap();
    assert_eq!(result, Delivery::Accepted);
}
